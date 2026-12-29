//! Tasuke's window, the program: conversations (each with its transcript,
//! its draft, where it was read to and what's open in it, kept while
//! another shows), the Models page, Memory, and first run.
//!
//! Nothing here waits. A turn runs on the agent's thread and wakes the
//! window through its handle's waker ([`crate::live`]); a fixture's turn
//! plays from timers ([`crate::script`]). Hardware is probed, models
//! downloaded and pictures shrunk on other threads, and their results
//! come back as messages.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use aizome_kit::MsgSender;
use aizome_kit::WindowState;
use aizome_kit::prelude::*;
use tasuke_models::{
    ApiKey, Bytes, Catalog, CloudModelInfo, CloudModelRef, CloudProvider, Hardware, McpServerConfig, Measured, ModelId,
    PermissionMode, Preferences, Speeds, ToolsConfig, parse_csv_list,
};

use crate::agent::{Decision, Event, Level};
use crate::attachments::{self, Attachment, PasteOutcome, PreparedClip};
use crate::fixture;
use crate::models::{self, Install, Installs, Progress};
use crate::script::Player;
use crate::thumb::{self, Thumb};
use crate::time::Clock;
use crate::transcript::{Millis, Transcript};
use crate::widgets::follow::Reading;

mod picker;
pub use picker::{
    ComposerPanel, ModelChoice, ModelPicker, PickerAction, PickerProvider, split_effort_suffix, strip_effort_label,
};

pub const APP_ID: &str = "org.aizome.Tasuke";

/// How often the model server is looked at while the window shows, and
/// while the desktop isn't showing it.
#[cfg_attr(not(feature = "live"), allow(dead_code))]
const POLL_SHOWN: Duration = Duration::from_secs(5);
#[cfg_attr(not(feature = "live"), allow(dead_code))]
const POLL_HIDDEN: Duration = Duration::from_secs(30);

/// A conversation's title: its first message's first line, shortened.
pub fn title_of(text: &str) -> String {
    const MOST: usize = 60;
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    if line.chars().count() <= MOST {
        return line.to_owned();
    }
    let cut: String = line.chars().take(MOST - 1).collect();
    format!("{}…", cut.trim_end())
}

pub(crate) fn suggested_title_or_short(text: &str) -> String {
    #[cfg(feature = "live")]
    {
        tasuke_agent::session::suggested_title(text)
    }
    #[cfg(not(feature = "live"))]
    {
        title_of(text)
    }
}

/// Turn a picked folder basename (like `wow-quest-pilot` or `QuestPilot`) into
/// a clean editable project display name.
fn prettify_folder_name(stem: &str) -> String {
    let trimmed = stem.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // Preserve deliberate mixed-case names like `QuestPilotLibrary`.
    if trimmed.chars().any(|c| c.is_uppercase()) && !trimmed.contains(['-', '_']) {
        return trimmed.to_owned();
    }
    trimmed
        .split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut cs = w.chars();
            match cs.next() {
                Some(first) => first.to_uppercase().collect::<String>() + cs.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A conversation's identity in this window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConvId(pub u64);

/// What the window shows beside the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Conversation(ConvId),
    Projects,
    Machines,
    Models,
    /// Token usage history, API-equivalent cost estimates, and provider rate limits.
    Usage,
    /// Every measured model side by side, with the cloud ones for reference.
    Compare,
    Memory,
    /// The system prompt: what Tasuke is told before every conversation.
    Prompt,
    /// What's in one backup of the memory, and what has changed since.
    Backup,
    /// The rows of one of Tasuke's own tables.
    Table,
    /// Hands-free voice assistant, Kokoro TTS, screen sight, and the overlay.
    Voice,
    /// Generic & cloud provider-specific tool exposure + command auto-approval defaults.
    Tools,
    /// GitHub issues pane with master-detail reader and Back return to conversation.
    Issues,
    /// Full-pane Git Activity overview across projects (PRs, commits, changes, branches).
    GitActivity,
}

/// Metadata binding a window conversation to a peer `tasuke-daemon` across the
/// tailnet instead of local disk/in-process execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteConv {
    pub machine: String,
    pub address: String,
    pub session_id: Option<String>,
    pub model_label: Option<String>,
    /// True while the initial `start_turn` RPC is in flight before peer session assignment.
    pub starting: bool,
    /// True while fetching the full remote transcript from the peer daemon.
    pub loading: bool,
    /// True when the peer event subscription dropped.
    pub disconnected: bool,
}

/// Summary of one saved or running session on a peer machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSessionItem {
    pub id: String,
    pub title: String,
    pub project: Option<String>,
    pub created: Millis,
    pub updated: Millis,
    pub running: bool,
}

/// UI-facing discovery and capability view for one peer machine.
#[derive(Clone, Debug, PartialEq)]
pub struct MachineEntry {
    pub name: String,
    pub dns_name: Option<String>,
    pub address: String,
    pub online: bool,
    pub reachable: bool,
    pub configured: bool,
    pub hostname: Option<String>,
    pub model: Option<String>,
    pub provider: Option<CloudProvider>,
    pub has_model: bool,
    pub remote_tools: bool,
    pub hardware: Option<String>,
    pub projects: Vec<String>,
    pub active_turns: usize,
    pub error: Option<String>,
    pub sessions: Vec<RemoteSessionItem>,
    pub subscribed: bool,
    pub shared_models_port: Option<u16>,
    pub shared_models: Vec<tasuke_models::SharedModelInfo>,
    pub telemetry: Option<tasuke_models::MachineTelemetry>,
    /// True when the peer daemon rejected `GetTelemetry` as an unknown op (older build).
    pub telemetry_unsupported: bool,
}

impl MachineEntry {
    pub fn model_display(&self) -> Option<String> {
        let model = self.model.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
        Some(match self.provider {
            Some(p) => format!("{}/{}", p.as_str(), model),
            None => model.to_owned(),
        })
    }

    pub fn can_host_chat(&self) -> bool {
        self.reachable && self.has_model
    }
}

/// Full fleet probe snapshot returned from a background thread.
#[derive(Clone, Debug, PartialEq)]
pub struct MachinesSnapshot {
    pub machines: Vec<MachineEntry>,
    pub local_remote_enabled: bool,
    pub local_port: u16,
    pub local_share_models: bool,
    pub local_models_port: u16,
    pub local_telemetry: Option<tasuke_models::MachineTelemetry>,
}

/// Incremental live telemetry poll for local + reachable peer machines.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MachinesTelemetryUpdate {
    pub local: Option<tasuke_models::MachineTelemetry>,
    /// `(machine_name, telemetry, unsupported_by_peer_daemon)`
    pub peers: Vec<(String, Option<tasuke_models::MachineTelemetry>, bool)>,
}

/// Maximum rolling samples kept per machine while viewing `Page::Machines`
/// (~3 minutes at the 5 s poll interval).
pub const TELEMETRY_HISTORY_CAP: usize = 36;

/// Rolling percentage history (`0..=100`) drawn as inline sparklines on `Page::Machines`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MachineHistory {
    pub cpu: std::collections::VecDeque<u8>,
    pub ram: std::collections::VecDeque<u8>,
    /// Primary GPU utilization (VRAM % when reported, else busy %).
    pub gpu: std::collections::VecDeque<u8>,
}

impl MachineHistory {
    pub fn push_cpu(&mut self, pct: u8) {
        push_capped(&mut self.cpu, pct.min(100));
    }

    pub fn push_ram(&mut self, pct: u8) {
        push_capped(&mut self.ram, pct.min(100));
    }

    pub fn push_gpu(&mut self, pct: u8) {
        push_capped(&mut self.gpu, pct.min(100));
    }

    pub fn record(&mut self, tel: &tasuke_models::MachineTelemetry) {
        if let Some(p) = tel.cpu.usage_percent {
            self.push_cpu(p.clamp(0.0, 100.0).round() as u8);
        }
        if let Some(m) = &tel.memory {
            self.push_ram(m.used_percent().clamp(0.0, 100.0).round() as u8);
        }
        if let Some(p) = tel.gpus.first().and_then(|g| g.vram_used_percent().or(g.busy_percent)) {
            self.push_gpu(p.clamp(0.0, 100.0).round() as u8);
        }
    }
}

fn push_capped(buf: &mut std::collections::VecDeque<u8>, val: u8) {
    if buf.len() >= TELEMETRY_HISTORY_CAP {
        buf.pop_front();
    }
    buf.push_back(val);
}

/// Live fleet panel state rendered on [`Page::Machines`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MachinesPanel {
    pub machines: Vec<MachineEntry>,
    pub loading: bool,
    pub telemetry_loading: bool,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub last_checked: Option<Millis>,
    pub local_name: Option<String>,
    pub local_remote_enabled: bool,
    pub local_port: u16,
    pub local_share_models: bool,
    pub local_models_port: u16,
    pub local_telemetry: Option<tasuke_models::MachineTelemetry>,
    /// Keys (`"__local__"` or lowercased peer name) whose PC-life details are expanded.
    pub expanded_health: std::collections::HashSet<String>,
    /// Rolling sparkline history per machine key (`"__local__"` or lowercased peer name).
    pub history: HashMap<String, MachineHistory>,
    /// Inline add/edit form for `[remote.machines]` entries on [`Page::Machines`].
    pub editor_open: bool,
    pub editor_editing: Option<String>,
    pub editor_name: String,
    pub editor_address: String,
    pub editor_error: Option<String>,
    pub editor_saving: bool,
}

impl MachinesPanel {
    /// Short display label for this computer (its hostname when known, else `"Local"`).
    pub fn local_label(&self) -> &str {
        self.local_name.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Local")
    }

    pub fn reachable_count(&self) -> usize {
        self.machines.iter().filter(|m| m.reachable).count()
    }

    pub fn by_name(&self, name: &str) -> Option<&MachineEntry> {
        self.machines.iter().find(|m| m.name.eq_ignore_ascii_case(name))
    }

    pub fn by_name_mut(&mut self, name: &str) -> Option<&mut MachineEntry> {
        self.machines.iter_mut().find(|m| m.name.eq_ignore_ascii_case(name))
    }

    pub fn history_for(&self, key: &str) -> Option<&MachineHistory> {
        self.history.get(&key.to_ascii_lowercase())
    }

    pub fn record_history(&mut self, key: &str, tel: &tasuke_models::MachineTelemetry) {
        self.history.entry(key.to_ascii_lowercase()).or_default().record(tel);
    }
}

/// A turn under way.
pub enum Turn {
    /// A fixture's script.
    Script(Player),
    #[cfg(feature = "live")]
    Live(crate::live::Live),
}

pub struct Conversation {
    pub id: ConvId,
    pub title: String,
    /// True once the user explicitly saved a custom name for this conversation.
    pub title_manual: bool,
    /// True once an LLM title has been persisted or requested for this conversation.
    pub title_generated: bool,
    /// True while a background title-generation request is currently running.
    pub title_in_flight: bool,
    /// When it last changed: the sidebar's order.
    pub updated: Millis,
    pub transcript: Transcript,
    pub draft: EditorContent,
    /// Photos and files staged to send with the next message.
    pub draft_attachments: Vec<Attachment>,
    /// Inline feedback when a paste/drop/attach skipped a folder or failed.
    pub draft_notice: Option<String>,
    /// Where it was read to, for when it shows again.
    pub reading: Reading,
    /// Bumped by sending: the transcript goes to its end.
    pub sent: u64,
    /// The items and runs opened (by key).
    pub open: HashSet<u64>,
    /// Active category filter per expanded work-log bundle key.
    pub run_filters: HashMap<u64, crate::fold::WorkFilter>,
    pub act: bool,
    /// Legacy flag kept in sync with `permission_mode != PermissionMode::Manual` (requires `act`).
    pub auto_approve: bool,
    /// Per-conversation approval policy (`Manual`, `Auto`, or `Bypass`).
    pub permission_mode: PermissionMode,
    pub screen_vision: bool,
    pub clipboard: bool,
    pub desktop: bool,
    /// Project slug attached to this conversation, if any.
    pub project: Option<String>,
    /// True when the user marked this conversation completed (grouped under Completed).
    pub completed: bool,
    /// True when the user pinned this conversation to the top of the sidebar.
    pub pinned: bool,
    /// Revision of `Tasuke::last_project_rev` when the user explicitly set or
    /// detached this conversation's project (keeps an explicit "No project"
    /// choice on an empty conversation from snapping back until another
    /// project is interacted with).
    project_set_rev: Option<u64>,
    pub turn: Option<Turn>,
    /// A successful background reply not yet opened in this window.
    pub unseen_reply: bool,
    /// Identity captured before dispatch, for filtering late status updates.
    turn_model: Option<ModelChoice>,
    /// When the active turn began: keeps "Working" ordered newest-to-oldest
    /// instead of jumping on every streamed event.
    pub turn_started: Option<Millis>,
    /// True while `tasuke-daemon` (voice / CLI / remote peer) is actively running
    /// a turn on this conversation's session.
    pub daemon_running: bool,
    /// True when this window dispatched the active local `tasuke-daemon` turn
    /// (so chip speed/state, fallback, and auto-title treat it like a GUI turn).
    pub local_daemon_turn: bool,
    /// Peer daemon binding when this conversation runs on another machine.
    pub remote: Option<RemoteConv>,
    /// Pull / merge request linked to or detected for this conversation.
    pub pr: Option<PrInfo>,
    /// Tracker issue linked to this conversation (e.g. from Issues pane or `link_issue`).
    pub issue: Option<IssueInfo>,
    #[cfg(feature = "live")]
    pub session: Option<tasuke_agent::Session>,
}

impl Conversation {
    pub fn latest_model(&self) -> Option<&ModelChoice> {
        self.transcript.model.as_ref().or_else(|| self.turn.as_ref().and(self.turn_model.as_ref()))
    }

    fn apply_event(&mut self, mut event: Event, at: Millis) {
        // Only a window-dispatched turn can inherit its selection. An older
        // daemon may send a new turn on the same session without metadata.
        if (!self.daemon_running || self.local_daemon_turn)
            && let Event::TurnStarted { model: slot @ None, .. } = &mut event
        {
            slot.clone_from(&self.turn_model);
        }
        self.transcript.apply(event, at);
    }

    fn sync_command_mode(&self) {
        #[cfg(feature = "live")]
        if let Some(Turn::Live(live)) = &self.turn {
            live.set_command_mode(self.act, self.permission_mode);
        } else if self.daemon_running {
            if let Some(r) = &self.remote {
                if let Some(sid) = r.session_id.clone() {
                    crate::live::remote_set_turn_mode(r.address.clone(), sid, self.act, self.permission_mode);
                }
            } else if let Some(sid) = self.session.as_ref().map(|s| s.id().clone()) {
                crate::live::daemon_set_turn_mode(sid, self.act, self.permission_mode);
            }
        }
    }

    fn new(
        id: ConvId,
        at: Millis,
        act: bool,
        permission_mode: PermissionMode,
        screen_vision: bool,
        clipboard: bool,
        desktop: bool,
    ) -> Conversation {
        let effective_mode = if act { permission_mode } else { PermissionMode::Manual };
        Conversation {
            id,
            title: String::new(),
            title_manual: false,
            title_generated: false,
            title_in_flight: false,
            updated: at,
            transcript: Transcript::new(),
            draft: EditorContent::new(""),
            draft_attachments: Vec::new(),
            draft_notice: None,
            reading: Reading::default(),
            sent: 0,
            open: HashSet::new(),
            run_filters: HashMap::new(),
            act,
            auto_approve: effective_mode != PermissionMode::Manual,
            permission_mode: effective_mode,
            screen_vision,
            clipboard,
            desktop,
            project: None,
            completed: false,
            pinned: false,
            project_set_rev: None,
            turn: None,
            unseen_reply: false,
            turn_model: None,
            turn_started: None,
            daemon_running: false,
            local_daemon_turn: false,
            remote: None,
            pr: None,
            issue: None,
            #[cfg(feature = "live")]
            session: None,
        }
    }

    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    pub fn remote_machine(&self) -> Option<&str> {
        self.remote.as_ref().map(|r| r.machine.as_str())
    }

    pub fn is_empty(&self) -> bool {
        self.transcript.items.is_empty()
    }

    pub fn is_busy(&self) -> bool {
        self.turn.is_some() || self.daemon_running
    }

    /// Stable timestamp for ordering active threads under "Working" (newest first).
    pub fn working_since(&self) -> Millis {
        self.turn_started.or_else(|| self.transcript.last_user_at()).unwrap_or(self.updated)
    }

    /// A call is waiting for the person.
    pub fn needs_you(&self) -> bool {
        self.transcript.pending_approval().is_some()
    }

    /// Scan this conversation's transcript (newest first) for a forge PR URL
    /// (`.../pull/<n>`, `.../pulls/<n>`, or `.../-/merge_requests/<n>`).
    pub fn detected_pr_link(&self) -> Option<DetectedForgeRef> {
        self.transcript.links.pr(&self.transcript.items)
    }

    /// Scan this conversation's transcript (newest first) for a forge PR `(repo, number)`.
    pub fn detected_pr_ref(&self) -> Option<(Option<String>, u64)> {
        self.detected_pr_link().map(|r| (r.repo, r.number))
    }

    /// Scan this conversation's transcript (newest first) for a forge issue URL
    /// (`.../issues/<n>` or `.../-/issues/<n>`).
    pub fn detected_issue_link(&self) -> Option<DetectedForgeRef> {
        self.transcript.links.issue(&self.transcript.items)
    }

    /// Effective pull request badge for this conversation: explicit/live `pr`,
    /// else a PR URL referenced in its transcript, else the project's branch PR.
    pub fn effective_pr<'a>(&'a self, project: Option<&'a ProjectItem>) -> Option<PrInfo> {
        if let Some(pr) = &self.pr {
            let mut out = pr.clone();
            if out.url.is_none()
                && let Some(link) = self.detected_pr_link()
                && link.number == out.number
            {
                out.url = Some(link.url);
            }
            return Some(out);
        }
        if let Some(link) = self.detected_pr_link() {
            return Some(PrInfo { number: link.number, state: PrState::Open, url: Some(link.url) });
        }
        project.and_then(|p| p.paths.first()).and_then(|root| root.git_pr.clone())
    }
}

/// A forge PR or issue URL extracted from transcript text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedForgeRef {
    pub repo: Option<String>,
    pub number: u64,
    pub url: String,
}

#[cfg(test)]
thread_local! {
    /// Bytes looked through for links on this thread, for tests of what a redraw costs.
    static LINK_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn scan_https_urls<'a>(text: &'a str) -> impl Iterator<Item = &'a str> {
    #[cfg(test)]
    LINK_BYTES.set(LINK_BYTES.get() + text.len());
    let mut rest = text;
    std::iter::from_fn(move || {
        let idx = rest.find("https://")?;
        let candidate = &rest[idx..];
        let end = candidate
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '>' | '"' | '\'' | '`'))
            .unwrap_or(candidate.len());
        let raw = &candidate[..end];
        rest = &candidate[end..];
        Some(raw.trim_end_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '!' | '?')))
    })
}

/// Extract a GitHub / Codeberg / GitLab PR URL from `text` (last match wins).
pub(crate) fn find_pr_link(text: &str) -> Option<DetectedForgeRef> {
    let mut best = None;
    for url in scan_https_urls(text) {
        if let Some((repo, number)) = parse_pr_url_path(&url["https://".len()..]) {
            best = Some(DetectedForgeRef { repo, number, url: url.to_owned() });
        }
    }
    best
}

/// Extract a GitHub / Codeberg / GitLab issue URL from `text` (last match wins).
pub(crate) fn find_issue_link(text: &str) -> Option<DetectedForgeRef> {
    let mut best = None;
    for url in scan_https_urls(text) {
        if let Some((repo, number)) = parse_issue_url_path(&url["https://".len()..]) {
            best = Some(DetectedForgeRef { repo, number, url: url.to_owned() });
        }
    }
    best
}

fn parse_pr_url_path(host_and_path: &str) -> Option<(Option<String>, u64)> {
    let (_, path) = host_and_path.split_once('/')?;
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    // GitHub / Forgejo / Codeberg: owner/repo/pull(s)/<num>
    if segs.len() >= 4 && matches!(segs[2], "pull" | "pulls") {
        let num_str = segs[3].split(['#', '?', '/']).next()?;
        if let Ok(num) = num_str.parse::<u64>()
            && num > 0
        {
            return Some((Some(format!("{}/{}", segs[0], segs[1])), num));
        }
    }
    // GitLab: owner/repo/-/merge_requests/<num>
    if segs.len() >= 5 && segs[2] == "-" && segs[3] == "merge_requests" {
        let num_str = segs[4].split(['#', '?', '/']).next()?;
        if let Ok(num) = num_str.parse::<u64>()
            && num > 0
        {
            return Some((Some(format!("{}/{}", segs[0], segs[1])), num));
        }
    }
    None
}

fn parse_issue_url_path(host_and_path: &str) -> Option<(Option<String>, u64)> {
    let (_, path) = host_and_path.split_once('/')?;
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    // GitHub / Forgejo / Codeberg: owner/repo/issues/<num>
    if segs.len() >= 4 && segs[2] == "issues" {
        let num_str = segs[3].split(['#', '?', '/']).next()?;
        if let Ok(num) = num_str.parse::<u64>()
            && num > 0
        {
            return Some((Some(format!("{}/{}", segs[0], segs[1])), num));
        }
    }
    // GitLab: owner/repo/-/issues/<num>
    if segs.len() >= 5 && segs[2] == "-" && segs[3] == "issues" {
        let num_str = segs[4].split(['#', '?', '/']).next()?;
        if let Ok(num) = num_str.parse::<u64>()
            && num > 0
        {
            return Some((Some(format!("{}/{}", segs[0], segs[1])), num));
        }
    }
    None
}

fn is_owner_repo_slug(slug: &str) -> bool {
    let trimmed = slug.trim();
    let Some((owner, repo)) = trimmed.split_once('/') else { return false };
    !owner.is_empty()
        && !repo.is_empty()
        && !repo.contains('/')
        && !trimmed.contains("://")
        && !trimmed.chars().any(char::is_whitespace)
}

/// The model the assistant uses, as the composer's chip shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    pub name: String,
    pub state: ModelState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelState {
    /// Loaded and answering.
    Ready,
    /// Unloaded after a while unused: it loads when something is sent.
    Asleep,
    Loading,
    /// Nothing downloaded to use.
    Missing,
    /// The model server isn't running (a turn starts it).
    Off,
    /// The router tried to load it and couldn't.
    Failed,
    /// A cloud model, its account connected.
    Cloud(CloudProvider),
    /// A cloud model whose account isn't connected (or was disconnected).
    NoAccount(CloudProvider),
    /// A local model served by a peer GPU across the tailnet.
    Peer,
}

impl ModelState {
    pub fn words(self) -> &'static str {
        match self {
            ModelState::Ready => "ready",
            ModelState::Asleep => "asleep, loads when you send",
            ModelState::Loading => "loading…",
            ModelState::Missing => "not downloaded",
            ModelState::Off => "server stopped",
            ModelState::Failed => "couldn't load",
            ModelState::Cloud(CloudProvider::Anthropic) => "in Anthropic's cloud",
            ModelState::Cloud(CloudProvider::OpenAi) => "in OpenAI's cloud",
            ModelState::Cloud(CloudProvider::Google) => "via Google Antigravity (ACP)",
            ModelState::NoAccount(_) => "account not connected",
            ModelState::Peer => "on peer GPU",
        }
    }

    pub fn is_cloud(self) -> bool {
        matches!(self, ModelState::Cloud(_) | ModelState::NoAccount(_))
    }
}

/// A cloud account, as the window knows it.
#[derive(Clone, Debug, PartialEq)]
pub enum Account {
    /// Not looked up yet: the keyring is read after the window opens.
    Unknown,
    Absent,
    /// Its key's ends ("sk-ant-…7a3f"), and whether it comes from the
    /// environment (`ANTHROPIC_API_KEY`) rather than the keyring.
    Connected {
        hint: String,
        from_env: bool,
    },
    /// OpenAI ChatGPT subscription connected via "Sign in with ChatGPT".
    Subscription {
        label: String,
        plan_usage: bool,
        api_key_hint: Option<String>,
    },
    /// Official ACP agent (Google Antigravity) owning its own sign-in.
    Acp {
        agent_name: String,
        connected: bool,
        binary_missing: bool,
        error: Option<String>,
        /// Live models discovered by the same `acp::probe` that checked auth,
        /// avoiding a second ACP subprocess launch on startup.
        models: Vec<CloudModelInfo>,
    },
    /// Official Claude Code CLI (`claude auth login --claudeai`) owning its
    /// own subscription login.
    ClaudeCli {
        label: String,
        connected: bool,
        binary_missing: bool,
        error: Option<String>,
        api_key_hint: Option<String>,
        /// Live models reported by `claude_cli::probe`.
        models: Vec<CloudModelInfo>,
    },
}

impl Account {
    pub fn connected(&self) -> bool {
        matches!(
            self,
            Account::Connected { .. }
                | Account::Subscription { plan_usage: true, .. }
                | Account::Acp { connected: true, .. }
                | Account::ClaudeCli { connected: true, .. }
        )
    }

    pub fn has_api_key(&self) -> bool {
        matches!(
            self,
            Account::Connected { .. }
                | Account::Subscription { api_key_hint: Some(_), .. }
                | Account::ClaudeCli { api_key_hint: Some(_), .. }
        )
    }

    pub fn limit_auth_kind(&self) -> Option<tasuke_models::LimitAuthKind> {
        match self {
            Account::Connected { .. } => Some(tasuke_models::LimitAuthKind::ApiKey),
            Account::Subscription { plan_usage: true, .. } => Some(tasuke_models::LimitAuthKind::Subscription),
            Account::Subscription { api_key_hint: Some(_), .. } => Some(tasuke_models::LimitAuthKind::ApiKey),
            Account::ClaudeCli { connected: true, .. } => Some(tasuke_models::LimitAuthKind::ClaudeCli),
            Account::ClaudeCli { api_key_hint: Some(_), .. } => Some(tasuke_models::LimitAuthKind::ApiKey),
            Account::Acp { connected: true, .. } => Some(tasuke_models::LimitAuthKind::Acp),
            _ => None,
        }
    }
}

/// Connecting an account, on its sheet.
pub struct Connect {
    pub sheet: WindowKey,
    pub provider: CloudProvider,
    /// The key as pasted (shown as dots).
    pub key: String,
    pub step: ConnectStep,
    /// The model to use once connected: Use pressed on a cloud model, or
    /// first run's way to a cloud account.
    pub then_use: Option<CloudModelRef>,
    /// Cancels an in-flight browser OAuth loopback listener when the sheet closes.
    pub oauth_cancel: Option<Arc<AtomicBool>>,
    /// Authorization URL opened for "Sign in with ChatGPT" so the user can
    /// re-open or copy it if their browser didn't launch automatically.
    pub auth_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ConnectStep {
    Editing {
        error: Option<String>,
    },
    Checking,
    /// Waiting for the person to finish "Sign in with ChatGPT" in their browser.
    WaitingBrowser,
    /// The models the account can use, by name.
    Connected {
        models: Vec<String>,
    },
}

/// A model being timed, and what's happening.
#[derive(Clone, Debug, PartialEq)]
pub struct Timing {
    /// The row's key: a catalog id, or "anthropic/claude-…".
    pub key: String,
    pub step: String,
}

/// A download under way.
pub struct Downloading {
    pub id: ModelId,
    pub progress: Progress,
    /// For a fixture: when it started (the simulation's clock).
    simulated: bool,
    #[cfg(feature = "live")]
    handle: Option<tasuke_models::DownloadHandle>,
}

/// What the Models page knows.
pub struct Models {
    /// `None` while the hardware is being probed.
    pub hardware: Option<Hardware>,
    /// Whether it runs on a battery at times: a laptop.
    pub battery: bool,
    pub catalog: Catalog,
    pub prefs: Preferences,
    pub installs: Installs,
    pub recent_models: Vec<ModelChoice>,
    /// Preferred thinking / reasoning effort (`None` uses model/provider default).
    pub effort: Option<tasuke_models::ThinkingEffort>,
    /// Optional explicit fast/title model (`None` = Auto fastest available).
    pub title_model: Option<ModelChoice>,
    /// Whether the Fast model popover on `Page::Models` is open.
    pub show_title_model_picker: bool,
    /// The local model in use (or peer model id when `peer_host` is `Some`).
    pub in_use: Option<ModelId>,
    /// Peer machine hosting `in_use` across the tailnet, if any.
    pub peer_host: Option<String>,
    /// Local models shared by reachable fleet peers `(host, model)`.
    pub peer_models: Vec<(String, tasuke_models::SharedModelInfo)>,
    /// The cloud model in use, when it's one.
    pub cloud: Option<CloudModelRef>,
    pub accounts: Vec<(CloudProvider, Account)>,
    /// Live Anthropic models exposed by the signed-in official Claude Code CLI.
    pub anthropic_models: Vec<CloudModelInfo>,
    /// Live OpenAI models returned for the connected account (ChatGPT subscription or API key).
    pub openai_models: Vec<CloudModelInfo>,
    /// Live Google models exposed by the signed-in official Antigravity ACP binary.
    pub google_models: Vec<CloudModelInfo>,
    /// Speeds timed on this computer (`speeds.toml`).
    pub speeds: Speeds,
    /// Passively observed provider rate-limit and quota windows (`limits.json`).
    pub rate_limits: tasuke_models::RateLimitStore,
    pub timing: Option<Timing>,
    /// The last timing that failed: its key and why.
    pub timing_failed: Option<(String, String)>,
    pub download: Option<Downloading>,
    /// The model server, in words.
    pub server: String,
    /// How long a model stays loaded unused before it sleeps, in minutes.
    pub idle_minutes: u32,
    /// Something went wrong with the last action (a download, a removal).
    pub problem: Option<String>,
    /// The role being browsed, or None for Cloud. Independent of the model in use.
    pub browse_role: Option<tasuke_models::Role>,
    pub show_hardware: bool,
    pub show_origins: bool,
    pub expanded_model: Option<ModelId>,
    /// Cloud providers whose model list is currently expanded on `Page::Models`.
    pub expanded_cloud_providers: HashSet<CloudProvider>,
    /// How the Compare page is sorted and filtered, and its selection.
    pub compare: crate::compare::View,
}

impl Models {
    pub fn install(&self, id: &ModelId) -> Install {
        match &self.download {
            Some(d) if &d.id == id => Install::Downloading(d.progress.clone()),
            _ => self.installs.get(id).cloned().unwrap_or(Install::Absent),
        }
    }

    /// Installs with the download under way folded in.
    pub fn installs_now(&self) -> Installs {
        let mut i = self.installs.clone();
        if let Some(d) = &self.download {
            i.insert(d.id.clone(), Install::Downloading(d.progress.clone()));
        }
        i
    }

    pub fn account(&self, p: CloudProvider) -> &Account {
        self.accounts.iter().find(|(q, _)| *q == p).map_or(&Account::Unknown, |(_, a)| a)
    }

    pub fn set_account(&mut self, p: CloudProvider, a: Account) {
        self.accounts.retain(|(q, _)| *q != p);
        self.accounts.push((p, a));
        self.accounts.sort_by_key(|(q, _)| *q);
    }

    /// What the Compare page needs of this person's things.
    pub fn mine(&self) -> crate::compare::Mine {
        crate::compare::Mine {
            installs: self.installs_now(),
            in_use: self.in_use.clone(),
            cloud: self.cloud.clone(),
            connected: self.accounts.iter().filter(|(_, a)| a.connected()).map(|(p, _)| *p).collect(),
            speeds: self.speeds.clone(),
        }
    }

    /// Latest passively observed rate-limit snapshot for `provider`'s active auth channel.
    pub fn rate_limit_for(&self, provider: CloudProvider) -> Option<&tasuke_models::RateLimitSnapshot> {
        let auth = self.account(provider).limit_auth_kind();
        self.rate_limits.for_provider(provider, auth)
    }

    /// A cloud model's name, as the catalog (or live OpenAI account list) has it.
    pub fn cloud_name(&self, r: &CloudModelRef) -> String {
        if let Some(c) = self.catalog.cloud.iter().find(|c| c.provider == r.provider && c.id == r.id) {
            return c.name.clone();
        }
        if r.provider == CloudProvider::Anthropic
            && let Some(m) = self.anthropic_models.iter().find(|m| m.id == r.id)
        {
            return m.name.clone();
        }
        if r.provider == CloudProvider::OpenAi
            && let Some(m) = self.openai_models.iter().find(|m| m.id == r.id)
        {
            return m.name.clone();
        }
        if r.provider == CloudProvider::Google {
            if let Some(m) = self.google_models.iter().find(|m| m.id == r.id) {
                return m.name.clone();
            }
            if r.id == tasuke_models::acp::DEFAULT_MODEL_ID {
                return "Antigravity Default".into();
            }
        }
        r.id.clone()
    }

    /// The provider's model that did best in Sekka's evaluations; of equals,
    /// the catalog's first. The catalog has none of Google's, whose models
    /// Antigravity lists once it's signed in: its first, or until then its own
    /// choice.
    pub fn best_cloud(&self, p: CloudProvider) -> Option<CloudModelRef> {
        self.catalog
            .cloud
            .iter()
            .rev()
            .filter(|c| c.provider == p)
            .max_by(|a, b| {
                (a.faults.share(), a.desktop.share())
                    .partial_cmp(&(b.faults.share(), b.desktop.share()))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|c| CloudModelRef { provider: p, id: c.id.clone() })
            .or_else(|| {
                (p == CloudProvider::Google).then(|| CloudModelRef {
                    provider: p,
                    id: self
                        .google_models
                        .first()
                        .map_or_else(|| tasuke_models::acp::DEFAULT_MODEL_ID.to_owned(), |m| m.id.clone()),
                })
            })
    }
}

/// First run: the hardware, a recommendation, its download, hello.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FirstRun {
    Looking,
    Recommend,
    Downloading,
    Ready,
}

/// A note in Memory.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub id: String,
    pub text: String,
    pub created: Millis,
    pub category: String,
    pub tags: Vec<String>,
    pub pinned: bool,
    pub global: bool,
    pub projects: Vec<String>,
    pub sessions: Vec<String>,
}

/// State of a pull / merge request shown on a sidebar session card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrState {
    Open,
    Merged,
    Draft,
    Closed,
}

/// Compact pull / merge request badge metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrInfo {
    pub number: u64,
    pub state: PrState,
    pub url: Option<String>,
}

impl PrInfo {
    pub fn new(number: u64, state: PrState) -> Self {
        Self { number, state, url: None }
    }
}

/// Compact issue badge metadata shown on a sidebar session card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueInfo {
    pub number: u64,
    pub state: crate::issues::IssueState,
    pub url: Option<String>,
    pub repo: Option<String>,
}

/// One workspace/repository path belonging to a Project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectPathItem {
    pub path: String,
    pub exists: bool,
    pub git_branch: Option<String>,
    pub git_repo: Option<String>,
    pub git_pr: Option<PrInfo>,
}

/// A named project grouping code/repository roots and project-scoped memories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectItem {
    pub id: String,
    pub name: String,
    pub paths: Vec<ProjectPathItem>,
    pub description: String,
    /// When this project was last created, edited, attached, or chatted in.
    pub last_used: Millis,
}

/// External coding-agent app or CLI supported by the unified Projects importer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImportSourceChoice {
    #[default]
    T3Code,
    ClaudeCode,
    Codex,
    Antigravity,
}

impl ImportSourceChoice {
    pub fn label(self) -> &'static str {
        match self {
            ImportSourceChoice::T3Code => "T3 Code",
            ImportSourceChoice::ClaudeCode => "Claude Code",
            ImportSourceChoice::Codex => "Codex",
            ImportSourceChoice::Antigravity => "Antigravity",
        }
    }

    /// True for sources whose sessions can overlap with T3 Code's own database.
    pub fn may_overlap_t3code(self) -> bool {
        matches!(
            self,
            ImportSourceChoice::ClaudeCode | ImportSourceChoice::Codex | ImportSourceChoice::Antigravity
        )
    }
}

/// Which conversations to import alongside selected projects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum T3ImportThreads {
    None,
    #[default]
    ActiveOnly,
    All,
}

impl T3ImportThreads {
    pub fn index(self) -> usize {
        match self {
            T3ImportThreads::None => 0,
            T3ImportThreads::ActiveOnly => 1,
            T3ImportThreads::All => 2,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            0 => T3ImportThreads::None,
            2 => T3ImportThreads::All,
            _ => T3ImportThreads::ActiveOnly,
        }
    }
}

/// One discovered or matched project shown inside the Projects page import panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct T3ImportProject {
    pub external_id: String,
    pub slug: String,
    pub name: String,
    pub primary_path: String,
    pub active_threads: usize,
    pub settled_threads: usize,
    pub already_imported_threads: usize,
    pub already_in_tasuke: bool,
    pub selected: bool,
}

/// Preview payload loaded read-only from the selected external source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct T3ImportPreview {
    pub source: ImportSourceChoice,
    pub db_path: String,
    pub projects: Vec<T3ImportProject>,
    pub scratch_active_threads: usize,
    pub scratch_settled_threads: usize,
    pub scratch_already_imported: usize,
    pub skipped_t3code_overlap: usize,
    pub skipped_native_tasuke: usize,
}

/// Inline import panel state on Settings -> Projects.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct T3ImportState {
    pub open: bool,
    pub loading: bool,
    pub running: bool,
    pub source: ImportSourceChoice,
    pub error: Option<String>,
    pub db_path: String,
    pub projects: Vec<T3ImportProject>,
    pub scratch_active_threads: usize,
    pub scratch_settled_threads: usize,
    pub scratch_already_imported: usize,
    pub skipped_t3code_overlap: usize,
    pub skipped_native_tasuke: usize,
    pub include_scratch: bool,
    pub include_t3code_sessions: bool,
    pub threads: T3ImportThreads,
}

/// What's open over the composer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerMenu {
    /// How far it may go on its own.
    Mode,
    /// What it may use besides commands.
    Reach,
}

/// Which slot the floating searchable MRU project picker is updating.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectPickerTarget {
    /// Attach or detach the active project on a conversation.
    Conversation(ConvId),
    /// Choose whether a manual note on Memory is Global or tagged to a project.
    MemoryDraft,
    /// Filter the Memory page to All, Global, or a specific project.
    MemoryFilter,
    /// Where the note being changed belongs.
    MemoryEdit,
}

/// Open state of the searchable project picker overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectPickerState {
    pub target: ProjectPickerTarget,
    pub query: String,
    pub hovered: Option<String>,
    pub highlighted: usize,
}

/// How to undo the last thing done to the memory.
#[derive(Clone, Debug)]
pub enum MemoryUndo {
    /// The note as it was before it was changed or forgotten.
    Note(Note),
    State(StateItem),
    /// The table deleted, and the backup made just before.
    Table { table: TableItem, snapshot: String },
    /// The backup made of what was here, and what was.
    WentBack { snapshot: String, was: Box<crate::memory::Contents> },
    Row { table: String, row: crate::memory::Row, deleted: bool },
}

/// Where folder(s) chosen from Hako's folder picker should go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickFolderTarget {
    /// Add into the active create/edit project form (opening it if closed).
    Draft,
    /// Append directly to an existing saved project by id.
    Project(String),
}

/// A scoped working-state entry in SQLite memory (e.g. `wow:character`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateItem {
    pub scope: String,
    pub key: String,
    pub value: String,
}

/// An agent-created SQLite table, view, or FTS5 table in `memory.db`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableItem {
    pub name: String,
    pub kind: String,
    pub columns: Vec<String>,
    pub row_count: u64,
}

/// A stored backup snapshot of `memory.db` in `memory-backups/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotItem {
    pub filename: String,
    pub tier: String,
    pub created: Millis,
    pub label: Option<String>,
    pub bytes: u64,
}

/// Conflict shown when a recorded shortcut is already bound to another action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutConflict {
    pub action: crate::shortcuts::ShortcutAction,
    pub chord: String,
    pub existing_label: String,
}

/// Live snapshot of `tasuke-daemon` polled for the Voice page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoiceStatus {
    pub daemon_running: bool,
    pub daemon_pid: Option<u32>,
    pub hud_running: bool,
    pub voice_state: String,
    pub wake_active: bool,
    pub active_tts: String,
    pub tts_error: Option<String>,
    pub last_tts_latency_ms: Option<u64>,
    /// `Some(bool)` when the daemon or accounts probe reported OpenAI key readiness;
    /// `None` leaves the GUI's cached value untouched (avoiding per-poll keyring reads).
    pub openai_api_key_ready: Option<bool>,
    pub openai_custom_url: bool,
    pub kokoro_ready: bool,
    pub pocket_ready: bool,
    pub phonon_ready: bool,
    pub qwen3_ready: bool,
    pub chatterbox_ready: bool,
    pub engine_reasons: HashMap<String, String>,
    pub last_vision: Option<String>,
    pub voice_session: Option<String>,
    pub shortcuts: crate::shortcuts::VoiceShortcuts,
}

/// Editable Voice, TTS, Vision, and HUD state shown on `Page::Voice`.
#[derive(Clone, Debug, PartialEq)]
pub struct VoicePanel {
    pub daemon_running: bool,
    pub daemon_pid: Option<u32>,
    pub hud_running: bool,
    pub voice_state: String,
    pub wake_active: bool,
    pub active_tts: String,
    pub tts_error: Option<String>,
    pub dismissed_tts_error: Option<String>,
    pub last_tts_latency_ms: Option<u64>,
    pub last_vision: Option<String>,
    pub voice_session: Option<String>,
    pub shortcuts: crate::shortcuts::VoiceShortcuts,
    pub recording_shortcut: Option<crate::shortcuts::ShortcutAction>,
    pub shortcut_conflict: Option<ShortcutConflict>,
    /// 0 = Push-to-talk, 1 = Wake word, 2 = Both.
    pub trigger: u8,
    pub wake_phrases: String,
    /// Last applied wake phrases written by other Voice toggles so half-typed
    /// edits stay isolated until the user clicks Apply or presses Enter.
    pub wake_phrases_saved: String,
    /// 0 = 0.8 s, 1 = 1.4 s, 2 = 2.2 s.
    pub silence_index: u8,
    pub barge_in: bool,
    /// 0 = Off, 1 = Soft, 2 = Crisp.
    pub chime_style: u8,
    /// 0 = Quiet (0.25), 1 = Medium (0.45), 2 = Loud (0.85).
    pub chime_volume_index: u8,
    /// false = Active window, true = Full screen.
    pub capture_screen: bool,
    /// 0 = Auto, 1 = Kokoro, 2 = Pocket, 3 = Phonon, 4 = Qwen3 (GPU),
    /// 5 = Chatterbox (GPU), 6 = OpenAI Speech, 7 = System, 8 = Muted.
    pub tts_backend: u8,
    pub kokoro_voice: String,
    pub pocket_voice: String,
    pub phonon_voice: String,
    pub qwen3_voice: String,
    pub chatterbox_voice: String,
    pub openai_voice: String,
    pub openai_api_key_ready: bool,
    pub openai_custom_url: bool,
    pub kokoro_ready: bool,
    pub pocket_ready: bool,
    pub phonon_ready: bool,
    pub qwen3_ready: bool,
    pub chatterbox_ready: bool,
    pub engine_reasons: HashMap<String, String>,
    /// 0 = 0.9x, 1 = 1.0x, 2 = 1.15x, 3 = 1.3x.
    pub speed_index: u8,
    pub test_text: String,
    pub notice: Option<String>,
    pub notice_is_error: bool,
    /// When true, `notice` is rendered inline under Voice preview inside the
    /// Spoken replies (TTS) card instead of the top pinned page banner.
    pub notice_in_speech: bool,
    /// True while a `VoiceSpeakTest` request is in flight (including GPU worker startup).
    pub tts_testing: bool,
}

impl Default for VoicePanel {
    fn default() -> VoicePanel {
        VoicePanel {
            daemon_running: false,
            daemon_pid: None,
            hud_running: false,
            voice_state: "Idle".into(),
            wake_active: false,
            active_tts: "Kokoro (CPU)".into(),
            tts_error: None,
            dismissed_tts_error: None,
            last_tts_latency_ms: None,
            last_vision: None,
            voice_session: None,
            shortcuts: crate::shortcuts::VoiceShortcuts::default(),
            recording_shortcut: None,
            shortcut_conflict: None,
            trigger: 0,
            wake_phrases: "hey tasuke, jarvis".into(),
            wake_phrases_saved: "hey tasuke, jarvis".into(),
            silence_index: 1,
            barge_in: true,
            chime_style: 1,
            chime_volume_index: 1,
            capture_screen: false,
            tts_backend: 0,
            kokoro_voice: "af_heart".into(),
            pocket_voice: "bria".into(),
            phonon_voice: "Zoey".into(),
            qwen3_voice: "ryan".into(),
            chatterbox_voice: "bria".into(),
            openai_voice: "nova".into(),
            openai_api_key_ready: false,
            openai_custom_url: false,
            kokoro_ready: true,
            pocket_ready: true,
            phonon_ready: true,
            qwen3_ready: true,
            chatterbox_ready: true,
            engine_reasons: HashMap::new(),
            speed_index: 1,
            test_text: "Ready when you are. Ask me anything while you play.".into(),
            notice: None,
            notice_is_error: false,
            notice_in_speech: false,
            tts_testing: false,
        }
    }
}

impl VoicePanel {
    pub fn silence_seconds(&self) -> f32 {
        match self.silence_index {
            0 => 0.8,
            2 => 2.2,
            _ => 1.4,
        }
    }

    pub fn chime_volume(&self) -> f32 {
        match self.chime_volume_index {
            0 => 0.25,
            2 => 0.85,
            _ => 0.45,
        }
    }

    pub fn speed(&self) -> f32 {
        match self.speed_index {
            0 => 0.9,
            2 => 1.15,
            3 => 1.3,
            _ => 1.0,
        }
    }

    pub fn apply_status(&mut self, s: VoiceStatus) {
        self.daemon_running = s.daemon_running;
        self.daemon_pid = s.daemon_pid;
        self.hud_running = s.hud_running;
        self.voice_state = s.voice_state;
        self.wake_active = s.wake_active;
        if s.daemon_running {
            if !s.active_tts.is_empty() {
                self.active_tts = s.active_tts;
            }
        } else {
            self.active_tts.clear();
        }
        self.last_tts_latency_ms = s.last_tts_latency_ms;
        if let Some(key_ready) = s.openai_api_key_ready {
            self.openai_api_key_ready = key_ready;
        }
        self.openai_custom_url = s.openai_custom_url;
        self.kokoro_ready = s.kokoro_ready;
        self.pocket_ready = s.pocket_ready;
        self.phonon_ready = s.phonon_ready;
        self.qwen3_ready = s.qwen3_ready;
        self.chatterbox_ready = s.chatterbox_ready;
        self.engine_reasons = s.engine_reasons;
        match s.tts_error {
            Some(err) => {
                if self.dismissed_tts_error.as_deref() != Some(err.as_str()) {
                    self.tts_error = Some(err);
                }
            }
            None => {
                self.tts_error = None;
                self.dismissed_tts_error = None;
            }
        }
        self.last_vision = s.last_vision;
        self.voice_session = s.voice_session;
        self.shortcuts = s.shortcuts;
    }
}

/// Which text field on `Page::Tools` is being edited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolsField {
    OpenAiAllowedDomains,
    OpenAiVectorStores,
    AnthropicAllowedDomains,
    AnthropicBlockedDomains,
    AnthropicMaxUses,
    OpenAiMcpLabel,
    OpenAiMcpUrl,
    OpenAiMcpToken,
    OpenAiMcpAllowed,
    AnthropicMcpLabel,
    AnthropicMcpUrl,
    AnthropicMcpToken,
    AnthropicMcpAllowed,
}

/// Window-only defaults, independent of voice and daemon policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChatPermissions {
    pub act: bool,
    pub mode: PermissionMode,
    pub screen: bool,
    pub clipboard: bool,
    pub desktop: bool,
}

impl Conversation {
    pub fn permissions(&self) -> ChatPermissions {
        ChatPermissions {
            act: self.act,
            mode: self.permission_mode,
            screen: self.screen_vision,
            clipboard: self.clipboard,
            desktop: self.desktop,
        }
    }

    pub(crate) fn set_permissions(&mut self, p: ChatPermissions) {
        self.act = p.act;
        self.permission_mode = if p.act { p.mode } else { PermissionMode::Manual };
        self.auto_approve = self.act && self.permission_mode != PermissionMode::Manual;
        self.screen_vision = p.screen;
        self.clipboard = p.clipboard;
        self.desktop = p.desktop;
    }
}

#[derive(Clone, Copy, Debug)]
enum PermissionChange {
    Mode { act: bool, mode: PermissionMode },
    Screen(bool),
    Clipboard(bool),
    Desktop(bool),
}

/// Active tab on [`Page::Usage`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UsageTab {
    #[default]
    Limits,
    Tokens,
    Cost,
}

impl UsageTab {
    pub const ALL: [UsageTab; 3] = [UsageTab::Limits, UsageTab::Tokens, UsageTab::Cost];

    pub fn index(self) -> usize {
        match self {
            UsageTab::Limits => 0,
            UsageTab::Tokens => 1,
            UsageTab::Cost => 2,
        }
    }

    pub fn from_index(i: usize) -> UsageTab {
        match i {
            1 => UsageTab::Tokens,
            2 => UsageTab::Cost,
            _ => UsageTab::Limits,
        }
    }
}

/// Background load result delivered by [`Msg::UsageLoaded`].
#[derive(Clone, Debug)]
pub struct UsageLoadResult {
    /// `None` = this machine; `Some(name)` = queried peer machine over `tasuke-daemon`.
    pub machine: Option<String>,
    pub report: tasuke_models::UsageReport,
    pub limits: tasuke_models::RateLimitStore,
    pub outcomes: Vec<tasuke_models::ProviderProbeOutcome>,
    /// True when the user explicitly clicked Refresh (controls inline probe status summary).
    pub explicit_refresh: bool,
}

/// How stacked bars in the `Usage & Limits` activity/spend charts are grouped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UsageChartMode {
    /// Stack each bar by model so you immediately see which model drove each spike.
    #[default]
    ByModel,
    /// Stack each bar by token composition (Cached / Fresh / Output) or total spend.
    ByType,
}

impl UsageChartMode {
    pub fn index(self) -> usize {
        match self {
            UsageChartMode::ByModel => 0,
            UsageChartMode::ByType => 1,
        }
    }

    pub fn from_index(i: usize) -> UsageChartMode {
        match i {
            1 => UsageChartMode::ByType,
            _ => UsageChartMode::ByModel,
        }
    }
}

/// State rendered on [`Page::Usage`].
#[derive(Clone, Debug, Default)]
pub struct UsagePanel {
    pub tab: UsageTab,
    pub range: tasuke_models::UsageRange,
    /// `None` = this machine; `Some(name)` = selected peer machine from `app.machines`.
    pub machine: Option<String>,
    pub report: Option<tasuke_models::UsageReport>,
    /// Stored limits for the selected remote machine (kept separate from local `models.rate_limits`).
    pub remote_limits: Option<tasuke_models::RateLimitStore>,
    pub probe_outcomes: Vec<tasuke_models::ProviderProbeOutcome>,
    pub probe_notice: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub last_refreshed: Option<Millis>,
    /// Whether the activity/spend chart stacks by model (default) or by token type / total.
    pub chart_mode: UsageChartMode,
    /// Active `(provider, model)` filter when the user clicks a model row to focus it.
    pub selected_model: Option<(Option<CloudProvider>, String)>,
    /// Pinned bucket index in `report.buckets` when the user clicks a chart bar to inspect it.
    pub selected_bucket: Option<usize>,
    /// Whether the Top conversations table is expanded beyond the initial preview count.
    pub show_all_sessions: bool,
}

/// Editable generic & cloud-provider tool configuration shown on `Page::Tools`.
#[derive(Clone, Debug, Default)]
pub struct ToolsPanel {
    pub chat_defaults: Option<ChatPermissions>,
    /// Report save failures in the permissions panel independently of draft and paste notices.
    pub chat_default_error: Option<String>,
    pub act_default: bool,
    pub desktop_default: bool,
    pub auto_approve_default: bool,
    pub permission_mode_default: PermissionMode,
    pub clipboard_default: bool,
    pub confirm_reset: bool,
    pub config: ToolsConfig,
    pub openai_allowed_domains: String,
    pub openai_vector_stores: String,
    pub anthropic_allowed_domains: String,
    pub anthropic_blocked_domains: String,
    pub anthropic_max_uses: String,
    pub openai_mcp_label: String,
    pub openai_mcp_url: String,
    pub openai_mcp_token: String,
    pub openai_mcp_allowed: String,
    pub openai_mcp_auto_approve: bool,
    pub anthropic_mcp_label: String,
    pub anthropic_mcp_url: String,
    pub anthropic_mcp_token: String,
    pub anthropic_mcp_allowed: String,
    pub notice: Option<String>,
}

impl ToolsPanel {
    pub fn from_config(permission_mode: PermissionMode, clipboard: bool, config: ToolsConfig) -> ToolsPanel {
        let mut p = ToolsPanel {
            act_default: true,
            auto_approve_default: permission_mode != PermissionMode::Manual,
            permission_mode_default: permission_mode,
            clipboard_default: clipboard,
            config,
            ..ToolsPanel::default()
        };
        p.sync_text_fields();
        p
    }

    pub fn sync_text_fields(&mut self) {
        self.openai_allowed_domains = self.config.openai.web_search_allowed_domains.join(", ");
        self.openai_vector_stores = self.config.openai.file_search_vector_store_ids.join(", ");
        self.anthropic_allowed_domains = self.config.anthropic.web_allowed_domains.join(", ");
        self.anthropic_blocked_domains = self.config.anthropic.web_blocked_domains.join(", ");
        self.anthropic_max_uses = self.config.anthropic.web_max_uses.map(|n| n.to_string()).unwrap_or_default();
    }
}

#[derive(Clone, Debug)]
pub enum Msg {
    Show(Page),
    NewConversation,
    Rename(ConvId),
    RenameDraft(String),
    RenameSave,
    RenameCancel,
    RegenerateTitle(ConvId),
    TitleGenerated(ConvId, String, bool),
    TitleFailed(ConvId),
    /// Mark a conversation completed (moves it to the Completed sidebar section) or reopen it.
    SetCompleted(ConvId, bool),
    /// Pin a conversation to the top of the sidebar, or unpin it back into its group.
    SetPinned(ConvId, bool),
    /// Expand or collapse the sidebar's Completed section.
    ToggleCompletedSection,
    Edit(ConvId, EditorAction),
    /// Paste from the system clipboard into `ConvId` (plain_text_only when true).
    Paste(ConvId, bool),
    /// Worker-thread result of reading the clipboard for `ConvId`.
    PasteReady(ConvId, PasteOutcome),
    /// Files or text dropped onto `ConvId`.
    Drop(ConvId, aizome_kit::widgets::interact::Dropped),
    /// Open Hako's file picker to attach photos or files to `ConvId`.
    AttachPick(ConvId),
    /// Paths returned by Hako's file picker.
    AttachPicked(ConvId, Result<Vec<PathBuf>, String>),
    /// Remove staged attachment at `usize` from `ConvId`'s composer.
    AttachRemove(ConvId, usize),
    /// Dismiss the composer's inline attachment/paste notice.
    DismissDraftNotice(ConvId),
    Send(ConvId),
    /// A suggestion pressed: sent as written.
    Suggest(ConvId, String),
    Stop(ConvId),
    Retry(ConvId),
    Decide(ConvId, String, Decision),
    /// Open or close an item or run of the transcript.
    Toggle(ConvId, u64),
    /// Filter steps inside an expanded work-log bundle.
    SetRunFilter(ConvId, u64, crate::fold::WorkFilter),
    /// Expand a work-log bundle directly to a specific category filter.
    OpenRunFiltered(ConvId, u64, crate::fold::WorkFilter),
    Read(ConvId, Reading),
    Act(ConvId, bool),
    AutoApprove(ConvId, bool),
    /// Unified command mode switch: 0 = Look only, 1 = Manual approve, 2 = Auto, 3 = Bypass permissions.
    CommandMode(ConvId, u8),
    /// Open the switcher for the shared model used for upcoming turns.
    ModelPickerOpen,
    ModelPickerProvider(PickerProvider),
    ModelPickerQuery(String),
    ModelPickerMove(i32),
    ModelPickerHover(Option<usize>),
    ModelPickerSubmit,
    ModelPickerSelect(PickerAction),
    SetThinkingEffort(tasuke_models::ThinkingEffort),
    PermissionsOpen(ConvId),
    ContextOpen(ConvId),
    ComposerPanelClose,
    ScreenVision(ConvId, bool),
    Clipboard(ConvId, bool),
    Desktop(ConvId, bool),
    /// Open one of the composer's menus, or close the one that's open.
    ComposerMenu(Option<ComposerMenu>),
    /// Narrow the sidebar's conversations to those with these words.
    ConversationSearch(String),
    /// A fixture's turn: its next event is due (for the player of this
    /// generation).
    Step(ConvId, u64),
    /// The agent woke the window: its turn has events.
    Woke(ConvId),
    Thumb(PathBuf, Thumb),
    OpenLink(String),
    Copy(String),
    /// Copy an image file to the system clipboard (prepared on a worker thread).
    CopyImage(PathBuf),
    CopyFile(PathBuf),
    /// Worker-prepared multi-MIME clipboard payload ready to publish.
    ClipboardPrepared(Result<PreparedClip, String>),
    /// The pointer came onto a suggestion, or left them.
    Hover(Option<&'static str>),
    /// Time to look at the model server again.
    Poll,
    /// What the look found.
    Polled(Box<crate::server::Polled>),
    /// The conversations and notes, read from disk after the window opened.
    #[cfg(feature = "live")]
    Loaded(Box<crate::live::Loaded>),
    /// Live push event from `tasuke-daemon` (voice turns, errors, streaming output).
    #[cfg(feature = "live")]
    DaemonEvent(Box<tasuke_daemon::DaemonEvent>),
    /// Local `tasuke-daemon` subscription established.
    DaemonConnected {
        thin_client: bool,
    },
    /// Subscription to `tasuke-daemon` closed (stopped, restarted, or crashed).
    DaemonDisconnected,
    /// Result of dispatching a window-initiated turn to the local `tasuke-daemon`.
    #[cfg(feature = "live")]
    LocalDaemonTurnStarted {
        conv_id: ConvId,
        text: String,
        attachments: Vec<crate::attachments::Attachment>,
        result: Result<(), crate::live::LocalDaemonStartErr>,
    },
    /// The clock moved on: relative times say so.
    Tick,
    // Models.
    Hardware(Box<Hardware>),
    BrowseModels(Option<tasuke_models::Role>),
    ShowHardware(bool),
    ShowOrigins(bool),
    ShowTitleModelPicker(bool),
    SetTitleModel(Option<ModelChoice>),
    ToggleModel(ModelId),
    ToggleCloudProvider(CloudProvider),
    HideOrigin(String, bool),
    Download(ModelId),
    Pause,
    Resume,
    CancelDownload,
    /// A fixture's download moved on.
    DownloadTick,
    /// A real download's event.
    Downloaded(ModelId, DownloadNews),
    Use(ModelId),
    Remove(ModelId),
    Removed(ModelId, Result<(), String>),
    /// Expand or collapse a model card's "More about this model" notes.
    ToggleModelNotes(String),
    /// Opens or closes a settings page's fold, by its name.
    Fold(&'static str),
    /// Which company's own tools the Permissions page shows.
    ToolsCloud(CloudProvider),
    // Compare.
    /// Sort by the table's column, ascending or not.
    CompareSort(usize, bool),
    /// The row whose details show, by key.
    CompareSelect(Option<String>),
    CompareFitsOnly(bool),
    CompareCloud(bool),
    /// Time a model here, by its row's key.
    Measure(String),
    /// What the timing is doing.
    Measuring(String, String),
    Measured(String, Result<Measured, String>),
    // Accounts.
    /// Open the sheet that connects an account, and what to use once it is.
    Connect(CloudProvider, Option<CloudModelRef>),
    ConnectProvider(CloudProvider),
    ConnectKey(String),
    ConnectCheck,
    /// Start OpenAI's official "Sign in with ChatGPT" OAuth flow (`force_consent`).
    ConnectChatGpt(bool),
    /// Authorization URL generated for the active ChatGPT browser sign-in flow.
    ConnectAuthUrl(String),
    /// Result of "Sign in with ChatGPT": account label + available models, or error.
    ConnectChatGptDone(Result<(String, Vec<CloudModelInfo>), String>),
    /// Start official Google Antigravity ACP sign-in (`authenticate` over ACP stdio).
    ConnectGoogleAcp,
    /// Result of official Google Antigravity ACP sign-in: agent name + models, or error.
    ConnectGoogleAcpDone(Result<(String, Vec<CloudModelInfo>), String>),
    /// Start official Claude Code CLI sign-in (`claude auth login --claudeai`).
    ConnectClaudeCli,
    /// Result of official Claude Code CLI sign-in: account label + models, or error.
    ConnectClaudeCliDone(Result<(String, Vec<CloudModelInfo>), String>),
    /// The provider's answer: the models the key can use, or why not.
    ConnectChecked(CloudProvider, Result<Vec<String>, String>),
    ConnectClose,
    Disconnect(CloudProvider),
    RemoveApiKey(CloudProvider),
    /// The accounts, as the keyring and ChatGPT OAuth store have them.
    Accounts(Vec<(CloudProvider, Account)>),
    /// Live model list fetched for a connected OpenAI account.
    OpenAiModels(Vec<CloudModelInfo>),
    /// Use a cloud model (connecting its account first if it isn't).
    UseCloud(CloudModelRef),
    // Memory.
    Forget(String),
    MemoryUndo,
    MemorySearch(String),
    MemoryScopeFilter(Option<String>),
    MemoryDraft(String),
    MemoryDraftProject(Option<String>),
    MemoryAdd,
    MemoryDropTable(String),
    /// Reading and changing what's remembered, its tables and its backups.
    Memory(crate::memory::Act),
    /// Writing the system prompt, and going back to the built-in one.
    Prompt(crate::prompt::Act),
    // Projects.
    ProjectOpenNew,
    ProjectEdit(String),
    ProjectCancelEdit,
    ProjectDraftName(String),
    ProjectDraftDesc(String),
    ProjectPickFolders(PickFolderTarget),
    ProjectFoldersPicked(PickFolderTarget, Result<Vec<ProjectPathItem>, String>),
    ProjectDraftRemoveFolder(usize),
    ProjectDraftMakePrimary(usize),
    ProjectCreate,
    ProjectRemoveFolder(String, String),
    ProjectOpenInHako(String),
    ProjectDelete(String),
    ProjectDeleteConfirm(String),
    ProjectDeleteCancel,
    ToggleProjectGroup(String),
    NewUnassignedConversation,
    NewProjectConversation(String),
    SetConversationProject(ConvId, Option<String>),
    ProjectPickerOpen(ProjectPickerTarget),
    ProjectPickerQuery(String),
    ProjectPickerHover(Option<String>),
    ProjectPickerMove(i32),
    ProjectPickerSelect(Option<String>),
    ProjectPickerSubmit,
    ProjectPickerClose,
    ProjectListFilter(String),
    GitPrsUpdated {
        project_prs: Vec<(String, PrInfo)>,
        conv_prs: Vec<(ConvId, PrInfo)>,
    },
    GitRailToggle,
    GitRailClose,
    GitRailWidth(f64),
    GitRailScope(crate::git::GitRailScope),
    GitRailSelectProject(String),
    GitRailToggleBranch(String, String),
    GitRailToggleStale(String),
    GitRailRefresh,
    GitRailFixCi(crate::git::GitFixCiRequest),
    GitRailFixCiReady {
        req: crate::git::GitFixCiRequest,
        logs: Result<String, String>,
    },
    GitReposUpdated {
        repos: Vec<(String, crate::git::GitRepoSnapshot)>,
        fingerprints: HashMap<String, u64>,
    },
    GitRepoPrsUpdated {
        repo_prs: Vec<(String, Vec<crate::git::GitPrDetail>)>,
        project_prs: Vec<(String, PrInfo)>,
        conv_prs: Vec<(ConvId, PrInfo)>,
    },
    IssuesOpen {
        project: Option<String>,
        number: Option<u64>,
    },
    IssuesBack,
    PageBack,
    SettingsMenuToggle,
    SettingsMenuClose,
    GitActivityOpen {
        project: Option<String>,
    },
    GitActivitySelectProject(Option<String>),
    GitActivityFilter(crate::git::GitActivityFilter),
    GitActivityQuery(String),
    GitActivityStartConversation {
        project_id: String,
        draft: Option<String>,
    },
    IssuesSelectProject(String),
    IssuesFilter(crate::issues::IssueFilter),
    IssuesQuery(String),
    IssuesSelect(u64),
    IssuesRefresh,
    IssuesStartConversation(u64),
    GitIssuesUpdated {
        repos: Vec<crate::issues::RepoIssues>,
        notice: Option<String>,
    },
    T3ImportOpen,
    T3ImportSetSource(ImportSourceChoice),
    T3ImportLoaded(Result<T3ImportPreview, String>),
    T3ImportToggleProject(String),
    T3ImportSelectAll(bool),
    T3ImportSetThreads(T3ImportThreads),
    T3ImportToggleScratch(bool),
    T3ImportToggleIncludeT3Code(bool),
    T3ImportRun,
    T3ImportDone(Result<String, String>),
    T3ImportCancel,
    // Voice.
    VoiceTrigger(u8),
    VoiceWakePhrases(String),
    VoiceSilence(u8),
    VoiceBargeIn(bool),
    VoiceChimeStyle(u8),
    VoiceChimeVolume(u8),
    VoiceTestChime(bool),
    VoiceCaptureScreen(bool),
    VoiceTtsBackend(u8),
    VoiceKokoroSpeaker(String),
    VoicePocketSpeaker(String),
    VoicePhononSpeaker(String),
    VoiceQwen3Speaker(String),
    VoiceChatterboxSpeaker(String),
    VoiceOpenAiSpeaker(String),
    VoiceConnectOpenAiKey,
    VoiceSpeed(u8),
    VoiceTestText(String),
    VoiceSaveConfig,
    VoiceSpeakTest,
    VoiceStartDaemon,
    VoiceStopDaemon,
    VoiceLaunchHud,
    VoiceCloseHud,
    VoicePollNow,
    VoicePushToTalk,
    /// Speak in this conversation: voice turns continue it (or start a new
    /// one, when there's nothing in it yet) and listening starts or stops.
    VoiceTalk(ConvId),
    VoiceInterrupt,
    VoiceTestVision,
    /// Pin voice turns to continue an existing conversation.
    VoicePinConversation(ConvId),
    /// Clear the pinned voice target so the next voice turn starts a new conversation.
    VoiceNewSession,
    VoiceStatusPolled(Box<VoiceStatus>),
    VoiceActionDone(Result<String, String>),
    VoiceSpeakDone(Result<String, String>),
    VoiceDismissNotice,
    VoiceDismissTtsError,
    VoiceRecordShortcut(crate::shortcuts::ShortcutAction),
    VoiceShortcutRecorded(crate::shortcuts::Chord),
    VoiceShortcutRecordCancel,
    VoiceShortcutClear(crate::shortcuts::ShortcutAction),
    VoiceShortcutConfirmReplace,
    VoiceShortcutUseDefault(crate::shortcuts::ShortcutAction),
    VoiceOpenKeyboardSettings,
    // Tools & Settings page.
    ToolsSetDefaultAutoApprove(bool),
    ToolsSetDefaultPermissionMode(PermissionMode),
    ToolsSetDefaultClipboard(bool),
    ToolsToggleGeneric(&'static str, bool),
    ToolsToggleOpenAi(&'static str, bool),
    ToolsToggleAnthropic(&'static str, bool),
    ToolsOpenAiSearchSize(&'static str),
    ToolsOpenAiMemory(&'static str),
    ToolsOpenAiImageQuality(&'static str),
    ToolsOpenAiImageSize(&'static str),
    ToolsAnthropicToolSearchMode(&'static str),
    ToolsField(ToolsField, String),
    ToolsOpenAiMcpAutoApprove(bool),
    ToolsApplyOptions,
    ToolsAddMcp(CloudProvider),
    ToolsMcpSaved {
        provider: CloudProvider,
        label: String,
        url: String,
        approval: String,
        allowed: Vec<String>,
        result: Result<bool, String>,
    },
    ToolsRemoveMcp(CloudProvider, String),
    ToolsRequestReset,
    ToolsCancelReset,
    ToolsConfirmReset,
    ToolsResetChatDefaults,
    // Machines / multi-machine fleet.
    MachinesRefresh,
    MachinesLoaded(Result<MachinesSnapshot, String>),
    MachinesTelemetryLoaded(MachinesTelemetryUpdate),
    MachinesToggleHealth(String),
    MachinesOpenAdd,
    MachinesOpenEdit(String),
    MachinesEditorCancel,
    MachinesEditorName(String),
    MachinesEditorAddress(String),
    MachinesEditorSave,
    MachinesSaved(Result<(String, MachinesSnapshot), String>),
    MachinesRemove(String),
    MachinesRemoved(Result<(String, MachinesSnapshot), String>),
    MachinesSetRemoteEnabled(bool),
    MachinesRemoteEnabledUpdated(Result<(bool, u16, String), String>),
    MachinesSetShareModels(bool),
    MachinesShareModelsUpdated(Result<(bool, u16, String), String>),
    UsePeerModel(String, ModelId),
    UsageTab(UsageTab),
    UsageRange(tasuke_models::UsageRange),
    UsageMachine(Option<String>),
    UsageChartMode(UsageChartMode),
    UsageSelectModel(Option<(Option<CloudProvider>, String)>),
    UsageSelectBucket(Option<usize>),
    UsageToggleSessions,
    UsageOpenSession(String),
    UsageRefresh,
    UsageLoaded(Result<UsageLoadResult, String>),
    NewRemoteConversation(String),
    OpenRemoteSession {
        machine: String,
        session_id: String,
    },
    AskLocalAboutMachine(String),
    SetConversationMachine(ConvId, Option<String>),
    MachinePickerOpen(ConvId),
    RemoteTurnStarted {
        conv_id: ConvId,
        result: Result<String, String>,
    },
    RemoteTranscriptLoaded {
        conv_id: ConvId,
        result: Result<(Transcript, Option<String>, Option<String>, Millis, bool), String>,
    },
    RemoteActionError(ConvId, String),
    #[cfg(feature = "live")]
    RemoteDaemonEvent {
        machine: String,
        address: String,
        event: Box<tasuke_daemon::DaemonEvent>,
    },
    RemotePeerConnected(String),
    RemotePeerDisconnected(String),
    // First run.
    FirstRunDownload,
    /// Sign in with ChatGPT, and use its best model.
    FirstRunChatGpt,
    /// Use an account that's connected already.
    FirstRunUse(CloudProvider),
    FirstRunDone,
    FirstRunSkip,
}

/// What a download said, as the window needs it.
#[derive(Clone, Debug)]
pub enum DownloadNews {
    Progress { done: Bytes, total: Bytes, rate: f64 },
    Checking,
    Paused,
    Resumed,
    Finished,
    Failed(String),
    Cancelled,
}

/// Where the window's data comes from.
pub enum Backend {
    /// Made-up data (`--fixture`): nothing is read or changed.
    Fixture,
    #[cfg(feature = "live")]
    Live(crate::live::Env),
}

impl Backend {
    pub fn is_fixture(&self) -> bool {
        matches!(self, Backend::Fixture)
    }
}

pub struct Tasuke {
    pub backend: Backend,
    clock: Clock,
    /// Fixtures keep their clock, moved on by the time since launch.
    fixed_clock: bool,
    launched: Instant,
    pub page: Page,
    pub conversations: Vec<Conversation>,
    next_id: u64,
    pub models: Models,
    /// Model card ids whose "More about this model" notes are expanded.
    pub expanded_model_notes: HashSet<String>,
    /// The settings pages' open folds.
    pub folds: HashSet<&'static str>,
    pub tools_cloud: CloudProvider,
    pub notes: Vec<Note>,
    pub states: Vec<StateItem>,
    pub tables: Vec<TableItem>,
    pub snapshots: Vec<SnapshotItem>,
    pub projects: Vec<ProjectItem>,
    /// Project slugs, with the empty string reserved for unassigned threads.
    pub collapsed_projects: BTreeSet<String>,
    /// Whether the sidebar's Completed section is expanded (collapsed by default).
    pub completed_open: bool,
    pub sidebar_error: Option<String>,
    /// Slug of the last project started or interacted with, used as the
    /// default when starting a new conversation and persisted in `config.toml`.
    pub last_project: Option<String>,
    /// Monotonically incremented each time `last_project` is recorded or cleared.
    last_project_rev: u64,
    pub project_picker: Option<ProjectPickerState>,
    pub composer_panel: Option<ComposerPanel>,
    pub project_filter: String,
    pub project_editor_open: bool,
    pub project_editing_id: Option<String>,
    pub project_draft_name: String,
    pub project_draft_folders: Vec<ProjectPathItem>,
    pub project_draft_desc: String,
    pub project_picking: bool,
    pub project_pending_delete: Option<String>,
    pub project_notice: Option<String>,
    pub git_rail: crate::git::GitRailState,
    pub git_activity: crate::git::GitActivityState,
    pub issues: crate::issues::IssuesState,
    pub settings_menu_open: bool,
    pub return_page: Option<Page>,
    prev_rail_open: bool,
    /// True when T3 Code's local SQLite database is detected on this machine.
    pub t3code_available: bool,
    /// Detected external session sources (T3 Code, Claude Code, Codex, Antigravity).
    pub available_import_sources: Vec<ImportSourceChoice>,
    /// Inline unified import panel state on the Projects page.
    pub t3_import: T3ImportState,
    /// What was just done to the memory, or what went wrong.
    pub memory_notice: Option<Result<String, String>>,
    pub memory_undo: Option<MemoryUndo>,
    pub looking: crate::memory::Looking,
    pub prompt: crate::prompt::Prompt,
    pub memory_search: String,
    pub memory_scope_filter: Option<String>,
    pub renaming: Option<ConvId>,
    pub rename_draft: String,
    pub rename_error: Option<String>,
    pub memory_draft: String,
    pub memory_draft_project: Option<String>,
    pub voice: VoicePanel,
    pub tools_panel: ToolsPanel,
    pub machines: MachinesPanel,
    pub usage_panel: UsagePanel,
    #[cfg(feature = "live")]
    pub(crate) peer_subs: HashMap<String, crate::live::PeerSub>,
    pub chip: Chip,
    /// The last finished turn's speed, in tokens a second.
    pub speed: Option<f32>,
    pub first_run: Option<FirstRun>,
    pub thumbs: HashMap<PathBuf, Thumb>,
    window: Option<WindowKey>,
    stream: Option<MsgSender<Msg>>,
    /// Pictures asked for before there was a stream to answer on.
    wanted: Vec<PathBuf>,
    /// The fixture launched, for its title in tests.
    pub fixture: Option<String>,
    /// What's open over the composer.
    pub composer_menu: Option<ComposerMenu>,
    /// What suggestion card the pointer is over.
    pub hovered: Option<&'static str>,
    /// What the sidebar's conversations are narrowed to.
    pub conversation_search: String,
    /// The model server, polled: a look under way, when the last ended,
    /// and whether the desktop is showing the window (it looks less often
    /// when it isn't).
    polling: bool,
    last_poll: Option<Instant>,
    suspended: bool,
    pub(crate) build: Option<crate::build_info::BuildInfo>,
    /// The window's title as last set.
    title: String,
    /// Conversations still being read from disk.
    pub loading: bool,
    /// Whether the local `tasuke-daemon` subscription is connected, and whether
    /// it advertises full thin-client turn override parity (`thin_client_turns`).
    pub daemon_connected: bool,
    pub daemon_thin_client: bool,
    /// The account being connected, on its sheet.
    pub connect: Option<Connect>,
}

/// The fixtures `--fixture` takes.
pub const FIXTURES: &[&str] = &[
    "home",
    "diagnose",
    "root-approval",
    "day-theme",
    "checkup",
    "server-down",
    "models-8gb",
    "models-32gb",
    "models-unified",
    "compare",
    "compare-8gb",
    "compare-cloud",
    "connect",
    "connected",
    "cloud-home",
    "downloading",
    "first-run",
    "first-run-laptop",
    "models-laptop",
    "memory",
    "memory-backup",
    "memory-table",
    "prompt",
    "voice",
    "machines",
];

impl Tasuke {
    pub(crate) fn empty(backend: Backend, clock: Clock, fixed_clock: bool) -> Tasuke {
        Tasuke {
            backend,
            clock,
            fixed_clock,
            launched: Instant::now(),
            page: Page::Conversation(ConvId(0)),
            conversations: Vec::new(),
            next_id: 0,
            models: Models {
                hardware: None,
                battery: false,
                catalog: Catalog::load_default(),
                prefs: Preferences::default(),
                installs: Installs::new(),
                recent_models: Vec::new(),
                effort: None,
                title_model: None,
                show_title_model_picker: false,
                in_use: None,
                peer_host: None,
                peer_models: Vec::new(),
                cloud: None,
                accounts: Vec::new(),
                anthropic_models: Vec::new(),
                openai_models: Vec::new(),
                google_models: Vec::new(),
                speeds: Speeds::default(),
                rate_limits: tasuke_models::RateLimitStore::default(),
                timing: None,
                timing_failed: None,
                download: None,
                server: String::new(),
                idle_minutes: 10,
                problem: None,
                browse_role: Some(tasuke_models::Role::Assistant),
                show_hardware: false,
                show_origins: false,
                expanded_model: None,
                expanded_cloud_providers: HashSet::new(),
                compare: crate::compare::View::default(),
            },
            expanded_model_notes: HashSet::new(),
            folds: HashSet::new(),
            tools_cloud: CloudProvider::OpenAi,
            notes: Vec::new(),
            states: Vec::new(),
            tables: Vec::new(),
            snapshots: Vec::new(),
            projects: Vec::new(),
            collapsed_projects: BTreeSet::new(),
            completed_open: false,
            sidebar_error: None,
            last_project: None,
            last_project_rev: 0,
            project_picker: None,
            composer_panel: None,
            project_filter: String::new(),
            project_editor_open: false,
            project_editing_id: None,
            project_draft_name: String::new(),
            project_draft_folders: Vec::new(),
            project_draft_desc: String::new(),
            project_picking: false,
            project_pending_delete: None,
            project_notice: None,
            git_rail: crate::git::GitRailState::default(),
            git_activity: crate::git::GitActivityState::default(),
            issues: crate::issues::IssuesState::default(),
            settings_menu_open: false,
            return_page: None,
            prev_rail_open: false,
            t3code_available: false,
            available_import_sources: Vec::new(),
            t3_import: T3ImportState::default(),
            memory_notice: None,
            memory_undo: None,
            looking: crate::memory::Looking::default(),
            prompt: crate::prompt::Prompt::default(),
            memory_search: String::new(),
            memory_scope_filter: None,
            renaming: None,
            rename_draft: String::new(),
            rename_error: None,
            memory_draft: String::new(),
            memory_draft_project: None,
            voice: VoicePanel::default(),
            tools_panel: ToolsPanel::from_config(PermissionMode::Manual, false, ToolsConfig::default()),
            machines: MachinesPanel { local_port: 8739, ..MachinesPanel::default() },
            usage_panel: UsagePanel::default(),
            #[cfg(feature = "live")]
            peer_subs: HashMap::new(),
            chip: Chip { name: String::new(), state: ModelState::Missing },
            speed: None,
            first_run: None,
            thumbs: HashMap::new(),
            window: None,
            stream: None,
            wanted: Vec::new(),
            fixture: None,
            composer_menu: None,
            hovered: None,
            conversation_search: String::new(),
            polling: false,
            last_poll: None,
            suspended: false,
            build: None,
            title: String::new(),
            loading: false,
            daemon_connected: false,
            daemon_thin_client: false,
            connect: None,
        }
    }

    /// The window on a fixture: made-up machines, conversations and notes,
    /// the real catalog.
    pub fn fixture(name: &str) -> Option<Tasuke> {
        if !FIXTURES.contains(&name) {
            return None;
        }
        let mut t = Tasuke::empty(Backend::Fixture, fixture::CLOCK, true);
        t.fixture = Some(name.to_owned());
        let hw = match name {
            "models-8gb" | "compare-8gb" | "first-run" | "downloading" | "connect" | "connected" | "cloud-home" => {
                fixture::laptop_8gb()
            }
            "first-run-laptop" | "models-laptop" => fixture::laptop_integrated(),
            "models-unified" => fixture::apu_128gb(),
            _ => fixture::desktop_32gb(),
        };
        let anthropic = if matches!(name, "compare-cloud" | "connected" | "cloud-home") {
            Account::Connected { hint: "sk-ant-…7a3f".into(), from_env: false }
        } else {
            Account::Absent
        };
        t.models.set_account(CloudProvider::Anthropic, anthropic);
        t.models.set_account(CloudProvider::OpenAi, Account::Absent);
        t.models.set_account(
            CloudProvider::Google,
            Account::Acp {
                agent_name: "Antigravity".into(),
                connected: false,
                binary_missing: false,
                error: None,
                models: Vec::new(),
            },
        );
        if matches!(name, "compare" | "compare-cloud") {
            for key in
                ["gemma-4-31b", "anthropic/claude-sonnet-5-5"].into_iter().take(if name == "compare" { 1 } else { 2 })
            {
                if let Some(m) = fixture::timing(key, &t.models.catalog, &hw) {
                    t.models.speeds.record(key, m);
                }
            }
        }
        t.models.server = format!("Running · a model unloads after {} minutes unused", t.models.idle_minutes);
        t.notes = fixture::notes()
            .into_iter()
            .map(|(id, text, created)| Note {
                id,
                text: text.into(),
                created,
                category: "general".into(),
                tags: Vec::new(),
                pinned: false,
                global: true,
                projects: Vec::new(),
                sessions: Vec::new(),
            })
            .collect();
        // What's downloaded on each machine.
        let installed: &[&str] = match name {
            "models-8gb" | "compare-8gb" | "cloud-home" | "connected" => &["gemma-4-12b"],
            "models-unified" => &["gemma-4-31b"],
            "first-run" | "first-run-laptop" | "models-laptop" | "downloading" | "connect" => &[],
            _ => &["gemma-4-31b", "gpt-oss-20b"],
        };
        for id in installed {
            t.models.installs.insert(ModelId::new(*id), Install::Installed);
        }
        if name == "models-unified" {
            let total =
                t.models.catalog.get(&ModelId::new("nemotron-3.5-bolt")).map(|e| e.download_size()).unwrap_or_default();
            t.models
                .installs
                .insert(ModelId::new("nemotron-3.5-bolt"), Install::Partial { have: total.scale(0.38), total });
        }
        t.models.in_use = installed.first().map(|id| ModelId::new(*id));
        t.models.battery = !matches!(hw.gpus.first(), Some(g) if g.name.contains("RTX 5090") || g.name.contains("8060S"));
        t.models.hardware = Some(hw);
        t.chip = Chip {
            name: t
                .models
                .in_use
                .as_ref()
                .and_then(|id| t.models.catalog.get(id))
                .map(|e| e.name.clone())
                .unwrap_or_default(),
            state: if t.models.in_use.is_some() { ModelState::Asleep } else { ModelState::Missing },
        };
        // The earlier conversations, played to where they stopped, and the
        // one the check-up and server-down fixtures add.
        let n = fixture::CLOCK.now;
        let mut all = fixture::conversations();
        match name {
            "checkup" => all.push(fixture::Conversation {
                title: "Give my computer a check-up",
                at: n - 40_000,
                text: "Give my computer a check-up",
                script: fixture::checkup(),
                act: true,
                desktop: false,
            }),
            "server-down" => all.push(fixture::Conversation {
                title: "Is my graphics card running hot?",
                at: n - 30_000,
                text: "Is my graphics card running hot?",
                script: fixture::server_down(),
                act: true,
                desktop: false,
            }),
            _ => {}
        }
        for c in all {
            let id = t.add_conversation(c.at, c.act, PermissionMode::Manual, false, false, c.desktop);
            let choice = t.models.current_choice();
            let conv = t.conversation_mut(id).expect("just added");
            conv.turn_model = choice;
            conv.title = c.title.to_owned();
            conv.transcript.user(c.text, c.at);
            let mut player = Player::new(c.script);
            let mut at = c.at;
            loop {
                while let Some(d) = player.next_in() {
                    at += d.as_millis() as Millis;
                    if let Some(e) = player.advance() {
                        conv.apply_event(e, at);
                    }
                }
                // Earlier conversations were answered Run; the latest two
                // wait for the person.
                let pending = conv.transcript.pending_approval().map(|p| p.call_id.clone());
                match pending {
                    Some(call) if c.at < fixture::CLOCK.now - 10 * 60_000 => {
                        conv.transcript.decide(&call, Decision::Allow);
                        player.decide(&call, &Decision::Allow);
                        at += 1_500;
                    }
                    _ => break,
                }
            }
            conv.updated = at.min(fixture::CLOCK.now);
            if !player.is_done() {
                conv.turn = Some(Turn::Script(player));
            }
            if let Some(tps) = conv.transcript.decode_tps {
                t.speed = Some(tps);
            }
        }
        let by_title = |t: &Tasuke, title: &str| t.conversations.iter().find(|c| c.title == title).map(|c| c.id);
        t.page = match name {
            "diagnose" => {
                t.chip.state = ModelState::Ready;
                Page::Conversation(by_title(&t, "Why is my disk filling up?").expect("in the fixture"))
            }
            "root-approval" => {
                t.chip.state = ModelState::Ready;
                Page::Conversation(by_title(&t, "Clean up old system versions").expect("in the fixture"))
            }
            "day-theme" => Page::Conversation(by_title(&t, "Switch to the Day theme").expect("in the fixture")),
            "checkup" => {
                t.chip.state = ModelState::Ready;
                Page::Conversation(by_title(&t, "Give my computer a check-up").expect("in the fixture"))
            }
            "server-down" => {
                t.chip.state = ModelState::Off;
                t.models.server = "Stopped · it starts when you send something".into();
                Page::Conversation(by_title(&t, "Is my graphics card running hot?").expect("in the fixture"))
            }
            "models-8gb" | "models-32gb" | "models-unified" | "models-laptop" => Page::Models,
            "compare" => {
                t.models.compare.selected = Some("gemma-4-31b".into());
                Page::Compare
            }
            "compare-8gb" => {
                t.models.compare.fits_only = true;
                t.models.compare.selected = Some("gemma-4-26b-a4b".into());
                Page::Compare
            }
            "compare-cloud" => {
                t.models.compare.selected = Some("anthropic/claude-sonnet-5-5".into());
                Page::Compare
            }
            "prompt" => {
                t.prompt.added = fixture::added_to_prompt();
                Page::Prompt
            }
            "memory" | "memory-backup" | "memory-table" => {
                fixture::remember(&mut t);
                match name {
                    "memory-backup" => {
                        t.looking.backup = Some(fixture::BACKUP.into());
                        Page::Backup
                    }
                    "memory-table" => {
                        t.looking.table = Some(fixture::table());
                        Page::Table
                    }
                    _ => Page::Memory,
                }
            }
            "voice" => {
                t.voice.daemon_running = true;
                t.voice.daemon_pid = Some(4821);
                t.voice.voice_state = "Idle".into();
                t.voice.active_tts = "Kokoro (CPU)".into();
                t.voice.last_vision = Some("World of Warcraft · 1024×576 · 24 ms".into());
                t.voice.shortcuts = crate::shortcuts::VoiceShortcuts {
                    push_to_talk: Some("Alt+Super+T".into()),
                    interrupt: Some("Alt+Super+S".into()),
                };
                Page::Voice
            }
            "machines" => {
                t.machines = MachinesPanel {
                    machines: fixture::remote_machines(),
                    last_checked: Some(n),
                    local_name: Some("sekka-laptop".into()),
                    local_remote_enabled: false,
                    local_port: 8739,
                    local_telemetry: Some(fixture::local_telemetry()),
                    history: fixture::machines_history(),
                    ..MachinesPanel::default()
                };
                // Settled remote conversation on `sekka-5090`.
                let settled_id = t.add_conversation(n - 2 * 3_600_000, true, PermissionMode::Manual, false, false, false);
                let (settled_transcript, _) = fixture::remote_session_replay("rem-s1", n);
                if let Some(conv) = t.conversation_mut(settled_id) {
                    conv.title = "Is my graphics card running hot?".into();
                    conv.project = Some("sekka".into());
                    conv.transcript = settled_transcript;
                    conv.remote = Some(RemoteConv {
                        machine: "sekka-5090".into(),
                        address: "100.85.67.110:8739".into(),
                        session_id: Some("rem-s1".into()),
                        model_label: Some("Gemma 4 31B".into()),
                        starting: false,
                        loading: false,
                        disconnected: false,
                    });
                }
                // Active remote conversation on `sekka-5090` waiting on an approval card.
                let waiting_id = t.add_conversation(n - 45_000, true, PermissionMode::Manual, false, false, false);
                if let Some(conv) = t.conversation_mut(waiting_id) {
                    conv.title = "Clean up journal logs on 5090".into();
                    conv.project = Some("infra".into());
                    conv.transcript.user("Clean up journal logs on 5090", n - 45_000);
                }
                let mut waiting_player = Player::new(fixture::remote_cleanup());
                let mut at = n - 45_000;
                while let Some(d) = waiting_player.next_in() {
                    at += d.as_millis() as Millis;
                    if let Some(e) = waiting_player.advance()
                        && let Some(conv) = t.conversation_mut(waiting_id)
                    {
                        conv.apply_event(e, at);
                    }
                }
                if let Some(conv) = t.conversation_mut(waiting_id) {
                    conv.updated = at.min(n);
                    conv.turn = Some(Turn::Script(waiting_player));
                    conv.remote = Some(RemoteConv {
                        machine: "sekka-5090".into(),
                        address: "100.85.67.110:8739".into(),
                        session_id: Some("rem-s2".into()),
                        model_label: Some("Gemma 4 31B".into()),
                        starting: false,
                        loading: false,
                        disconnected: false,
                    });
                }
                Page::Machines
            }
            _ => Page::Conversation(t.new_conversation_id()),
        };
        // Pending fixtures stay busy (their turns wait on a card): the
        // others' players are done.
        if matches!(name, "first-run" | "first-run-laptop" | "downloading") {
            t.conversations.clear();
            t.notes.clear();
            t.speed = None;
            let id = t.new_conversation_id();
            t.page = Page::Conversation(id);
            t.first_run = Some(FirstRun::Recommend);
            if name == "downloading" {
                t.first_run = Some(FirstRun::Downloading);
                if let Some(rec) = t.first_choice() {
                    let total = t.models.catalog.get(&rec).map(|e| e.download_size()).unwrap_or_default();
                    t.models.download = Some(Downloading {
                        id: rec,
                        progress: Progress {
                            done: total.scale(0.42),
                            total,
                            rate: Some(38.6 * 1024.0 * 1024.0),
                            paused: false,
                            checking: false,
                        },
                        simulated: true,
                        #[cfg(feature = "live")]
                        handle: None,
                    });
                }
            }
        }
        if name == "home" {
            t.chip.state = ModelState::Asleep;
        }
        // Someone whose laptop runs only a small model well, connecting their
        // Claude account from first run; then using it.
        if matches!(name, "connect" | "connected") {
            t.conversations.clear();
            t.notes.clear();
            t.speed = None;
            let id = t.new_conversation_id();
            t.page = Page::Conversation(id);
            if name == "connect" {
                t.first_run = Some(FirstRun::Recommend);
            }
        }
        if matches!(name, "connected" | "cloud-home") {
            if let Some(r) = t.models.best_cloud(CloudProvider::Anthropic) {
                t.use_cloud(r);
            }
            t.speed = None;
        }
        if matches!(name, "connect" | "connected") {
            let then_use = t.models.best_cloud(CloudProvider::Anthropic);
            let step = if name == "connect" {
                ConnectStep::Editing { error: None }
            } else {
                ConnectStep::Connected { models: fixture::account_models(CloudProvider::Anthropic) }
            };
            let key = if name == "connect" { "sk-ant-api03-fixture-key-7a3f".to_owned() } else { String::new() };
            t.connect = Some(Connect {
                sheet: WindowKey::NONE,
                provider: CloudProvider::Anthropic,
                key,
                step,
                then_use,
                oauth_cancel: None,
                auth_url: None,
            });
        }
        Some(t)
    }

    /// The window on this computer.
    #[cfg(feature = "live")]
    pub fn live() -> Tasuke {
        let env = crate::live::Env::new();
        let mut t = Tasuke::empty(Backend::Live(env), Clock::system(), false);
        t.build = Some(crate::build_info::BuildInfo::running());
        crate::live::load(&mut t);
        t
    }

    pub fn clock(&self) -> Clock {
        if self.fixed_clock {
            Clock { now: self.clock.now + self.launched.elapsed().as_millis() as Millis, ..self.clock }
        } else {
            self.clock
        }
    }

    pub fn now(&self) -> Millis {
        if self.fixed_clock { self.clock().now } else { Clock::system().now }
    }

    pub fn is_voice_target(&self, c: &Conversation) -> bool {
        if c.is_remote() {
            return false;
        }
        let Some(pinned) = self.voice.voice_session.as_deref() else {
            return false;
        };
        match &self.backend {
            Backend::Fixture => pinned == format!("conv-{}", c.id.0),
            #[cfg(feature = "live")]
            Backend::Live(_) => c.session.as_ref().is_some_and(|s| s.id().as_str() == pinned),
        }
    }

    pub fn can_pin_for_voice(&self, c: &Conversation) -> bool {
        if c.is_remote() {
            return false;
        }
        match &self.backend {
            Backend::Fixture => !c.is_empty(),
            #[cfg(feature = "live")]
            Backend::Live(_) => c.session.is_some(),
        }
    }

    pub fn voice_target_conversation(&self) -> Option<&Conversation> {
        self.conversations.iter().find(|c| self.is_voice_target(c))
    }

    pub(crate) fn add_conversation(
        &mut self,
        at: Millis,
        act: bool,
        permission_mode: PermissionMode,
        screen_vision: bool,
        clipboard: bool,
        desktop: bool,
    ) -> ConvId {
        self.next_id += 1;
        let id = ConvId(self.next_id);
        self.conversations.push(Conversation::new(id, at, act, permission_mode, screen_vision, clipboard, desktop));
        id
    }

    /// A turn is running, not waiting for the person: the model is busy, and
    /// timing it now would measure neither well.
    pub fn generating(&self) -> bool {
        self.conversations.iter().any(|c| c.turn.is_some() && !c.needs_you())
    }

    pub(crate) fn chat_defaults(&self) -> ChatPermissions {
        self.tools_panel.chat_defaults.unwrap_or(ChatPermissions {
            act: self.tools_panel.act_default,
            mode: self.tools_panel.permission_mode_default,
            screen: !self.backend.is_fixture(),
            clipboard: self.tools_panel.clipboard_default,
            desktop: self.tools_panel.desktop_default,
        })
    }

    fn apply_chat_permission(&mut self, id: ConvId, change: PermissionChange) {
        let mut touched = false;
        let mut is_remote = false;
        if let Some(c) = self.conversation_mut(id) {
            touched = true;
            is_remote = c.is_remote();
            let mut mode_changed = false;
            match change {
                PermissionChange::Mode { act, mode } => {
                    c.act = act;
                    let clamped = if is_remote && mode == PermissionMode::Bypass {
                        PermissionMode::Auto
                    } else {
                        mode
                    };
                    c.permission_mode = if act { clamped } else { PermissionMode::Manual };
                    c.auto_approve = c.act && c.permission_mode != PermissionMode::Manual;
                    mode_changed = true;
                }
                PermissionChange::Screen(on) if !is_remote => c.screen_vision = on,
                PermissionChange::Clipboard(on) if !is_remote => c.clipboard = on,
                PermissionChange::Desktop(on) if !is_remote => c.desktop = on,
                PermissionChange::Screen(_) | PermissionChange::Clipboard(_) | PermissionChange::Desktop(_) => {}
            }
            if mode_changed {
                c.sync_command_mode();
            }
        }
        // Remote chats clamp Bypass->Auto, keep desktop/screen/clipboard off, and
        // never overwrite the user's local chat defaults.
        if !touched || is_remote {
            return;
        }
        let mut next = self.chat_defaults();
        match change {
            PermissionChange::Mode { act, mode } => {
                next.act = act;
                next.mode = if act { mode } else { PermissionMode::Manual };
            }
            PermissionChange::Screen(on) => next.screen = on,
            PermissionChange::Clipboard(on) => next.clipboard = on,
            PermissionChange::Desktop(on) => next.desktop = on,
        }
        self.tools_panel.chat_default_error = None;
        if self.tools_panel.chat_defaults == Some(next) {
            return;
        }
        let result = match &self.backend {
            Backend::Fixture => Ok(()),
            #[cfg(feature = "live")]
            Backend::Live(env) => crate::live::save_chat_permissions(env, Some(next)),
        };
        match result {
            Ok(()) => self.tools_panel.chat_defaults = Some(next),
            Err(e) => self.tools_panel.chat_default_error = Some(e),
        }
    }

    fn add_new_chat(&mut self) -> ConvId {
        let p = self.chat_defaults();
        self.add_conversation(self.now(), p.act, p.mode, p.screen, p.clipboard, p.desktop)
    }

    /// The empty conversation New shows: the one there is, or a new one.
    pub(crate) fn new_conversation_id(&mut self) -> ConvId {
        let default_project = self.default_new_conversation_project();
        let defaults = self.chat_defaults();
        if let Some(existing_id) = self
            .conversations
            .iter()
            .rev()
            .find(|c| c.is_empty() && c.turn.is_none() && !c.daemon_running && c.remote.is_none())
            .map(|c| c.id)
        {
            let last_rev = self.last_project_rev;
            if let Some(c) = self.conversation_mut(existing_id)
                && c.draft.text().trim().is_empty()
                && c.draft_attachments.is_empty()
            {
                c.set_permissions(defaults);
                if c.project_set_rev.is_none_or(|rev| rev < last_rev) {
                    c.project = default_project;
                    c.project_set_rev = None;
                }
            }
            return existing_id;
        }
        let id = self.add_new_chat();
        if let Some(c) = self.conversation_mut(id) {
            c.project = default_project;
        }
        id
    }

    pub fn conversation(&self, id: ConvId) -> Option<&Conversation> {
        self.conversations.iter().find(|c| c.id == id)
    }

    pub fn conversation_mut(&mut self, id: ConvId) -> Option<&mut Conversation> {
        self.conversations.iter_mut().find(|c| c.id == id)
    }

    fn start_group_chat(&mut self, project: Option<String>, cx: &mut Cx<Msg>) {
        self.project_picker = None;
        self.set_group_collapsed(project.clone().unwrap_or_default(), false);
        if let Some(pid) = &project {
            self.record_last_project(pid);
        }
        let set_rev = self.last_project_rev;
        let id = self.add_new_chat();
        if let Some(c) = self.conversation_mut(id) {
            c.project = project;
            c.project_set_rev = Some(set_rev);
        }
        self.page = Page::Conversation(id);
        cx.focus("composer");
    }

    fn set_group_collapsed(&mut self, key: String, collapsed: bool) {
        let changed =
            if collapsed { self.collapsed_projects.insert(key) } else { self.collapsed_projects.remove(&key) };
        if !changed {
            return;
        }
        #[cfg(feature = "live")]
        if let Backend::Live(env) = &self.backend {
            self.sidebar_error = crate::live::save_collapsed_projects(env, &self.collapsed_projects).err();
        }
    }

    fn set_completed_open(&mut self, open: bool) {
        if self.completed_open == open {
            return;
        }
        self.completed_open = open;
        #[cfg(feature = "live")]
        if let Backend::Live(env) = &self.backend {
            self.sidebar_error = crate::live::save_completed_open(env, self.completed_open).err();
        }
    }

    fn set_conversation_completed(&mut self, id: ConvId, completed: bool) {
        let Some(c) = self.conversation_mut(id) else { return };
        if c.is_remote() || c.is_empty() {
            return;
        }
        if completed && (c.is_busy() || c.needs_you()) {
            return;
        }
        if c.completed == completed {
            return;
        }
        #[cfg(feature = "live")]
        if let Some(session) = c.session.as_mut() {
            if completed && c.pinned && let Err(e) = session.set_pinned(false) {
                self.sidebar_error = Some(format!("Couldn't save: {e}"));
                return;
            }
            if let Err(e) = session.set_completed(completed) {
                self.sidebar_error = Some(format!("Couldn't save: {e}"));
                return;
            }
        }
        c.completed = completed;
        if completed {
            c.pinned = false;
            c.unseen_reply = false;
        }
        self.sidebar_error = None;
        if !completed {
            self.reveal_group(id);
        }
    }

    fn set_conversation_pinned(&mut self, id: ConvId, pinned: bool) {
        let Some(c) = self.conversation_mut(id) else { return };
        if c.is_remote() || c.is_empty() {
            return;
        }
        if c.pinned == pinned && !(pinned && c.completed) {
            return;
        }
        #[cfg(feature = "live")]
        if let Some(session) = c.session.as_mut() {
            if pinned && c.completed && let Err(e) = session.set_completed(false) {
                self.sidebar_error = Some(format!("Couldn't save: {e}"));
                return;
            }
            if let Err(e) = session.set_pinned(pinned) {
                self.sidebar_error = Some(format!("Couldn't save: {e}"));
                return;
            }
        }
        c.pinned = pinned;
        if pinned {
            c.completed = false;
        }
        self.sidebar_error = None;
        if !pinned {
            self.reveal_group(id);
        }
    }

    fn reveal_group(&mut self, id: ConvId) {
        let Some(c) = self.conversation(id) else { return };
        if c.pinned {
            return;
        }
        if c.completed {
            self.set_completed_open(true);
            return;
        }
        if !self.collapsed_projects.is_empty() {
            let key = match &c.remote {
                Some(r) => format!("machine:{}", r.machine),
                None => c.project.clone().unwrap_or_default(),
            };
            self.set_group_collapsed(key, false);
        }
    }

    /// The conversations with something in them, the most recent first.
    pub fn recent(&self) -> Vec<&Conversation> {
        let mut v: Vec<&Conversation> = self.conversations.iter().filter(|c| !c.is_empty()).collect();
        v.sort_by(|a, b| b.updated.cmp(&a.updated).then(b.id.cmp(&a.id)));
        v
    }

    /// Effective last-used timestamp for a project, combining its stored MRU
    /// timestamp with the newest conversation attached to it.
    pub fn project_recency(&self, p: &ProjectItem) -> Millis {
        let conv_recent = self
            .conversations
            .iter()
            .filter(|c| c.project.as_deref() == Some(p.id.as_str()))
            .map(|c| c.updated)
            .max()
            .unwrap_or(0);
        p.last_used.max(conv_recent)
    }

    /// Folder roots configured on `project_id`, used for shortening tool log paths.
    pub fn project_roots(&self, project_id: Option<&str>) -> Vec<String> {
        let Some(pid) = project_id else { return Vec::new() };
        self.projects
            .iter()
            .find(|p| p.id == pid)
            .map(|p| p.paths.iter().map(|pp| pp.path.clone()).collect())
            .unwrap_or_default()
    }

    fn max_project_recency(&self) -> Millis {
        self.projects.iter().map(|p| self.project_recency(p)).max().unwrap_or(0)
    }

    /// Detected external session sources available on this machine.
    pub fn import_sources(&self) -> Vec<ImportSourceChoice> {
        if !self.available_import_sources.is_empty() {
            return self.available_import_sources.clone();
        }
        if self.t3code_available {
            return vec![ImportSourceChoice::T3Code];
        }
        Vec::new()
    }

    fn load_import_preview(&mut self, source: ImportSourceChoice, include_t3code: bool, cx: &mut Cx<Msg>) {
        match &self.backend {
            Backend::Fixture => {
                let preview = match source {
                    ImportSourceChoice::T3Code => T3ImportPreview {
                        source,
                        db_path: "/home/alice/.t3/userdata/statev2.sqlite".into(),
                        projects: vec![
                            T3ImportProject {
                                external_id: "proj-sekka".into(),
                                slug: "sekka".into(),
                                name: "sekka".into(),
                                primary_path: "/home/alice/sekka".into(),
                                active_threads: 4,
                                settled_threads: 9,
                                already_imported_threads: 0,
                                already_in_tasuke: self.projects.iter().any(|p| p.id == "sekka"),
                                selected: true,
                            },
                            T3ImportProject {
                                external_id: "proj-tasuke".into(),
                                slug: "tasuke".into(),
                                name: "tasuke".into(),
                                primary_path: "/home/alice/workspace/tasuke".into(),
                                active_threads: 2,
                                settled_threads: 3,
                                already_imported_threads: 0,
                                already_in_tasuke: self.projects.iter().any(|p| p.id == "tasuke"),
                                selected: true,
                            },
                        ],
                        scratch_active_threads: 0,
                        scratch_settled_threads: 2,
                        scratch_already_imported: 0,
                        skipped_t3code_overlap: 0,
                        skipped_native_tasuke: 0,
                    },
                    ImportSourceChoice::ClaudeCode => T3ImportPreview {
                        source,
                        db_path: "/home/alice/.claude/projects".into(),
                        projects: vec![T3ImportProject {
                            external_id: "/home/alice/sekka".into(),
                            slug: "sekka".into(),
                            name: "sekka".into(),
                            primary_path: "/home/alice/sekka".into(),
                            active_threads: 3,
                            settled_threads: 0,
                            already_imported_threads: 0,
                            already_in_tasuke: self.projects.iter().any(|p| p.id == "sekka"),
                            selected: true,
                        }],
                        scratch_active_threads: 1,
                        scratch_settled_threads: 0,
                        scratch_already_imported: 0,
                        skipped_t3code_overlap: 0,
                        skipped_native_tasuke: 2,
                    },
                    ImportSourceChoice::Codex => T3ImportPreview {
                        source,
                        db_path: "/home/alice/.codex".into(),
                        projects: vec![T3ImportProject {
                            external_id: "/home/alice/space_game".into(),
                            slug: "space_game".into(),
                            name: "space_game".into(),
                            primary_path: "/home/alice/space_game".into(),
                            active_threads: if include_t3code { 5 } else { 2 },
                            settled_threads: 1,
                            already_imported_threads: 0,
                            already_in_tasuke: self.projects.iter().any(|p| p.id == "space_game"),
                            selected: true,
                        }],
                        scratch_active_threads: 0,
                        scratch_settled_threads: 0,
                        scratch_already_imported: 0,
                        skipped_t3code_overlap: if include_t3code { 0 } else { 3 },
                        skipped_native_tasuke: 0,
                    },
                    ImportSourceChoice::Antigravity => T3ImportPreview {
                        source,
                        db_path: "/home/alice/.gemini/antigravity".into(),
                        projects: vec![T3ImportProject {
                            external_id: "/home/alice/docs-site".into(),
                            slug: "docs-site".into(),
                            name: "docs-site".into(),
                            primary_path: "/home/alice/docs-site".into(),
                            active_threads: 2,
                            settled_threads: 1,
                            already_imported_threads: 0,
                            already_in_tasuke: self.projects.iter().any(|p| p.id == "docs-site"),
                            selected: true,
                        }],
                        scratch_active_threads: 0,
                        scratch_settled_threads: 0,
                        scratch_already_imported: 0,
                        skipped_t3code_overlap: 0,
                        skipped_native_tasuke: 1,
                    },
                };
                self.handle(Msg::T3ImportLoaded(Ok(preview)), cx);
            }
            #[cfg(feature = "live")]
            Backend::Live(env) => {
                let data = env.data.clone();
                cx.spawn(move || Msg::T3ImportLoaded(crate::live::inspect_import(source, &data, include_t3code)));
            }
        }
    }

    /// Projects filtered by `query` (matching name, `@slug`, description,
    /// folder paths, or git branch), ordered by match quality then most
    /// recently used first. With an empty query, returns strict MRU order.
    pub fn projects_mru(&self, query: &str) -> Vec<&ProjectItem> {
        let trimmed = query.trim().to_ascii_lowercase();
        let needle = trimmed.strip_prefix('@').unwrap_or(&trimmed);
        let tokens: Vec<&str> = trimmed
            .split_whitespace()
            .map(|t| t.strip_prefix('@').unwrap_or(t))
            .filter(|t| !t.is_empty())
            .collect();

        let mut scored: Vec<(u8, Millis, String, &ProjectItem)> = self
            .projects
            .iter()
            .filter_map(|p| {
                let recency = self.project_recency(p);
                let name_lo = p.name.to_ascii_lowercase();
                let id_lo = p.id.to_ascii_lowercase();
                if tokens.is_empty() {
                    return Some((0, recency, name_lo, p));
                }
                let desc_lo = p.description.to_ascii_lowercase();
                let path_blobs: Vec<String> = p
                    .paths
                    .iter()
                    .map(|pp| {
                        let mut s = pp.path.to_ascii_lowercase();
                        if let Some(br) = &pp.git_branch {
                            s.push(' ');
                            s.push_str(&br.to_ascii_lowercase());
                        }
                        s
                    })
                    .collect();

                let all_in_name_or_id =
                    tokens.iter().all(|t| name_lo.contains(t) || id_lo.contains(t));
                let all_anywhere = all_in_name_or_id
                    || tokens.iter().all(|t| {
                        name_lo.contains(t)
                            || id_lo.contains(t)
                            || desc_lo.contains(t)
                            || path_blobs.iter().any(|b| b.contains(t))
                    });
                if !all_anywhere {
                    return None;
                }
                let tier = if name_lo == needle || id_lo == needle {
                    0
                } else if name_lo.starts_with(needle) || id_lo.starts_with(needle) {
                    1
                } else if name_lo
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .chain(id_lo.split(['-', '_']))
                    .any(|w| !w.is_empty() && w.starts_with(needle))
                {
                    2
                } else if all_in_name_or_id {
                    3
                } else {
                    4
                };
                Some((tier, recency, name_lo, p))
            })
            .collect();

        scored.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.3.id.cmp(&b.3.id))
        });
        scored.into_iter().map(|(_, _, _, p)| p).collect()
    }

    /// Look up a project's human display name by slug.
    pub fn project_name<'a>(&'a self, id: &'a str) -> &'a str {
        self.projects.iter().find(|p| p.id == id).map(|p| p.name.as_str()).unwrap_or(id)
    }

    /// Resolve a browser URL for a conversation's pull request badge: explicit
    /// `pr.url`, else matching `GitPrDetail.url` from the project's Git rail
    /// snapshot, else `https://github.com/{slug}/pull/{number}` when the project
    /// has an `owner/repo` slug.
    pub fn resolve_pr_url(&self, pr: &PrInfo, project: Option<&ProjectItem>) -> Option<String> {
        if let Some(url) = pr.url.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
            return Some(url.to_owned());
        }
        if let Some(p) = project {
            if let Some(url) = self
                .git_rail
                .repo_for_project(p)
                .and_then(|snap| snap.prs.values().find(|d| d.number == pr.number))
                .and_then(|d| d.url.as_deref())
                .map(str::trim)
                .filter(|u| !u.is_empty())
            {
                return Some(url.to_owned());
            }
            if let Some(slug) = p
                .paths
                .iter()
                .find_map(|r| r.git_repo.as_deref())
                .filter(|s| is_owner_repo_slug(s))
            {
                return Some(format!("https://github.com/{slug}/pull/{}", pr.number));
            }
        }
        None
    }

    /// Action triggered when clicking a sidebar PR badge: open the PR URL in
    /// the browser, or fall back to Git Activity for the thread's project.
    pub fn pr_click_action(&self, c: &Conversation, project: Option<&ProjectItem>, pr: &PrInfo) -> Option<Msg> {
        if let Some(url) = self.resolve_pr_url(pr, project) {
            return Some(Msg::OpenLink(url));
        }
        project.map(|p| Msg::GitActivityOpen { project: Some(p.id.clone()) }).or_else(|| {
            c.project
                .as_deref()
                .filter(|pid| self.has_project(pid))
                .map(|pid| Msg::GitActivityOpen { project: Some(pid.to_owned()) })
        })
    }

    /// Effective issue badge for a sidebar conversation:
    /// 1. Explicit `c.issue` (started from Issues pane or linked via `link_issue`),
    /// 2. An issue URL referenced in its transcript,
    /// 3. An issue linked to the conversation's PR (`closingIssuesReferences` / head branch),
    /// 4. An explicit `#N` / `issue-N` / `gh-N` marker in the conversation title.
    pub fn effective_issue(
        &self,
        c: &Conversation,
        project: Option<&ProjectItem>,
        pr: Option<&PrInfo>,
    ) -> Option<IssueInfo> {
        use crate::issues::{IssueState, extract_issue_numbers};

        let repo_issues = project.and_then(|p| self.issues.repo_for_project(p));
        let repo_snap = project.and_then(|p| self.git_rail.repo_for_project(p));
        let project_slug = repo_issues
            .and_then(|r| r.repo_slug.as_deref())
            .or_else(|| repo_snap.and_then(|s| s.repo_slug.as_deref()))
            .or_else(|| project.and_then(|p| p.paths.first()).and_then(|r| r.git_repo.as_deref()));
        let pr_num = pr.map(|p| p.number);

        let mut candidate = if let Some(issue) = &c.issue {
            Some(issue.clone())
        } else if let Some(link) = c.detected_issue_link() {
            Some(IssueInfo {
                number: link.number,
                state: IssueState::Open,
                url: Some(link.url),
                repo: link.repo,
            })
        } else if let (Some(pr_info), Some(snap)) = (pr, repo_snap) {
            snap.prs
                .values()
                .find(|d| d.number == pr_info.number)
                .and_then(|d| d.linked_issues.iter().copied().find(|&n| n != pr_info.number))
                .map(|number| IssueInfo {
                    number,
                    state: IssueState::Open,
                    url: None,
                    repo: snap.repo_slug.clone().or_else(|| project_slug.map(str::to_owned)),
                })
        } else {
            None
        };

        if candidate.is_none() {
            let from_title = extract_issue_numbers(&c.title);
            if !from_title.is_empty() {
                let chosen = if let Some(ri) = repo_issues
                    && !ri.items.is_empty()
                {
                    from_title
                        .into_iter()
                        .find(|&n| Some(n) != pr_num && ri.items.iter().any(|item| item.number == n))
                } else if project.is_some() {
                    from_title.into_iter().find(|&n| Some(n) != pr_num)
                } else {
                    None
                };
                if let Some(number) = chosen {
                    candidate = Some(IssueInfo {
                        number,
                        state: IssueState::Open,
                        url: None,
                        repo: project_slug.map(str::to_owned),
                    });
                }
            }
        }

        let mut info = candidate?;
        let same_repo = match (info.repo.as_deref(), project_slug) {
            (None, _) | (_, None) => true,
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        };
        if same_repo
            && let Some(ri) = repo_issues
            && let Some(item) = ri.items.iter().find(|i| i.number == info.number)
        {
            info.state = item.state;
            if info.url.is_none() {
                info.url = item.url.clone();
            }
            if info.repo.is_none() {
                info.repo = ri.repo_slug.clone().or_else(|| project_slug.map(str::to_owned));
            }
        }
        if info.url.is_none()
            && let Some(slug) = info.repo.as_deref().filter(|s| is_owner_repo_slug(s))
        {
            info.url = Some(format!("https://github.com/{slug}/issues/{}", info.number));
        }
        Some(info)
    }

    /// Action triggered when clicking a sidebar issue badge: open Tasuke's
    /// Issues pane on that project & issue when it matches a registered project,
    /// otherwise open the issue URL in the browser.
    pub fn issue_click_action(
        &self,
        _c: &Conversation,
        project: Option<&ProjectItem>,
        issue: &IssueInfo,
    ) -> Option<Msg> {
        let project_matches = |p: &ProjectItem, repo: &str| {
            p.paths.iter().any(|r| r.git_repo.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(repo)))
                || self
                    .issues
                    .repo_for_project(p)
                    .and_then(|ri| ri.repo_slug.as_deref())
                    .is_some_and(|s| s.eq_ignore_ascii_case(repo))
                || self
                    .git_rail
                    .repo_for_project(p)
                    .and_then(|snap| snap.repo_slug.as_deref())
                    .is_some_and(|s| s.eq_ignore_ascii_case(repo))
        };

        if let Some(p) = project {
            let repo_ok = match issue.repo.as_deref() {
                None => true,
                Some(repo) => {
                    let has_any_slug = p.paths.iter().any(|r| r.git_repo.is_some())
                        || self.issues.repo_for_project(p).and_then(|ri| ri.repo_slug.as_ref()).is_some()
                        || self.git_rail.repo_for_project(p).and_then(|s| s.repo_slug.as_ref()).is_some();
                    !has_any_slug || project_matches(p, repo)
                }
            };
            if repo_ok {
                return Some(Msg::IssuesOpen { project: Some(p.id.clone()), number: Some(issue.number) });
            }
        }
        if let Some(repo) = issue.repo.as_deref()
            && let Some(matched) = self.projects.iter().find(|p| project_matches(p, repo))
        {
            return Some(Msg::IssuesOpen { project: Some(matched.id.clone()), number: Some(issue.number) });
        }
        issue.url.clone().map(Msg::OpenLink)
    }

    pub fn has_project(&self, id: &str) -> bool {
        self.projects.iter().any(|p| p.id == id)
    }

    /// Default project slug to attach when starting a new conversation.
    pub fn default_new_conversation_project(&self) -> Option<String> {
        self.last_project.as_ref().filter(|pid| self.loading || self.has_project(pid)).cloned()
    }

    /// Bump a project's recency timestamp locally and persist to `memory.db`.
    pub fn touch_project(&mut self, id: &str) {
        let bumped = self.now().max(self.max_project_recency() + 1);
        if let Some(p) = self.projects.iter_mut().find(|p| p.id == id) {
            p.last_used = bumped;
        }
        #[cfg(feature = "live")]
        if let Backend::Live(env) = &self.backend {
            crate::live::touch_project(env, id);
        }
    }

    /// Remember `id` as the last project started or interacted with, bumping
    /// its MRU recency and persisting `[window].last_project` across restarts.
    pub(crate) fn record_last_project(&mut self, id: &str) {
        let id = id.trim();
        if id.is_empty() {
            return;
        }
        self.touch_project(id);
        if !self.loading && !self.has_project(id) {
            return;
        }
        let changed = self.last_project.as_deref() != Some(id);
        if changed {
            self.last_project = Some(id.to_owned());
        }
        self.last_project_rev += 1;
        #[cfg(feature = "live")]
        if changed && let Backend::Live(env) = &self.backend {
            crate::live::save_last_project(env, Some(id));
        }
    }

    /// Sync project recency and remembered default project from a live daemon
    /// event without redundantly writing back to `memory.db`.
    #[cfg(feature = "live")]
    pub(crate) fn record_last_project_from_daemon(&mut self, id: &str) {
        let id = id.trim();
        if id.is_empty() {
            return;
        }
        let bumped = self.now().max(self.max_project_recency() + 1);
        if let Some(p) = self.projects.iter_mut().find(|p| p.id == id) {
            p.last_used = bumped;
        }
        if !self.loading && !self.has_project(id) {
            return;
        }
        let changed = self.last_project.as_deref() != Some(id);
        if changed {
            self.last_project = Some(id.to_owned());
        }
        self.last_project_rev += 1;
        if changed && let Backend::Live(env) = &self.backend {
            crate::live::save_last_project(env, Some(id));
        }
    }

    /// Reconcile `last_project` once disk projects and saved conversations
    /// finish loading: drop deleted slugs, infer from the newest project
    /// conversation on first run if unset, and sync untouched blank chats.
    #[cfg(feature = "live")]
    pub(crate) fn reconcile_last_project_after_load(&mut self) {
        let mut persist_update = false;
        if let Some(pid) = self.last_project.as_deref()
            && !self.has_project(pid)
        {
            self.last_project = None;
            self.last_project_rev += 1;
            persist_update = true;
        }
        if self.last_project.is_none()
            && let Some(pid) = self
                .recent()
                .into_iter()
                .find_map(|c| c.project.as_ref().filter(|pid| self.has_project(pid)).cloned())
        {
            self.last_project = Some(pid);
            self.last_project_rev += 1;
        }
        let default_project = self.default_new_conversation_project();
        for c in &mut self.conversations {
            if c.is_empty()
                && c.turn.is_none()
                && c.remote.is_none()
                && c.draft.text().trim().is_empty()
                && c.project_set_rev.is_none()
            {
                c.project = default_project.clone();
            }
        }
        if persist_update && let Backend::Live(env) = &self.backend {
            crate::live::save_last_project(env, self.last_project.as_deref());
        }
    }

    /// The model first run suggests.
    pub fn first_choice(&self) -> Option<ModelId> {
        let hw = self.models.hardware.as_ref()?;
        models::first_choice(hw, &self.models.catalog, &self.models.prefs).map(|r| r.id)
    }

    /// The picture at `path`, shrunk: asked for once, then kept.
    pub fn thumb(&self, path: &std::path::Path) -> Option<&Thumb> {
        self.thumbs.get(path)
    }

    #[cfg(feature = "live")]
    fn spawn_git_repo_refresh(&mut self, force: bool, cx: &mut Cx<Msg>) {
        if !matches!(self.backend, Backend::Live(_)) || self.git_rail.refreshing {
            return;
        }
        let mut seen = HashSet::new();
        let mut targets: Vec<(String, HashMap<String, String>)> = Vec::new();
        for p in &self.projects {
            for root in &p.paths {
                if !root.exists || !seen.insert(root.path.clone()) {
                    continue;
                }
                let pr_bases = self
                    .git_rail
                    .repos
                    .get(&root.path)
                    .map(|snap| {
                        snap.prs
                            .iter()
                            .filter_map(|(head, pr)| pr.base_branch.as_ref().map(|b| (head.clone(), b.clone())))
                            .collect::<HashMap<_, _>>()
                    })
                    .unwrap_or_default();
                targets.push((root.path.clone(), pr_bases));
            }
        }
        if targets.is_empty() {
            return;
        }
        self.git_rail.refreshing = true;
        if force {
            self.git_rail.last_forced_refresh = Some(Instant::now());
        }
        let prev_fps = self.git_rail.fingerprints.clone();
        cx.spawn(move || {
            let (repos, fingerprints) = crate::live::inspect_git_repos(&targets, &prev_fps, force);
            Msg::GitReposUpdated { repos, fingerprints }
        });
    }

    #[cfg(feature = "live")]
    fn spawn_git_pr_refresh(&mut self, force: bool, cx: &mut Cx<Msg>) {
        if !matches!(self.backend, Backend::Live(_)) || self.git_rail.pr_refreshing {
            return;
        }
        if !force && self.git_rail.last_pr_refresh.is_some_and(|t| t.elapsed() < Duration::from_secs(90)) {
            return;
        }
        let mut seen_roots = HashSet::new();
        let repo_queries: Vec<(String, String)> = self
            .projects
            .iter()
            .flat_map(|p| p.paths.iter())
            .filter(|root| root.exists && root.git_repo.is_some() && seen_roots.insert(root.path.clone()))
            .take(12)
            .map(|root| (root.path.clone(), root.git_repo.clone().unwrap_or_default()))
            .collect();
        let branch_queries: Vec<(String, String, String)> = self
            .projects
            .iter()
            .filter_map(|p| {
                let first = p.paths.first()?;
                if !first.exists {
                    return None;
                }
                let branch = first.git_branch.as_deref()?;
                if matches!(branch, "main" | "master" | "HEAD") || branch.starts_with("detached@") {
                    return None;
                }
                Some((p.id.clone(), first.path.clone(), branch.to_owned()))
            })
            .take(12)
            .collect();
        let conv_queries: Vec<(ConvId, String, u64)> = self
            .conversations
            .iter()
            .filter_map(|c| {
                let (repo, num) = c.detected_pr_ref()?;
                let repo = repo.or_else(|| {
                    c.project
                        .as_deref()
                        .and_then(|pid| self.projects.iter().find(|p| p.id == pid))
                        .and_then(|p| p.paths.first())
                        .and_then(|root| root.git_repo.clone())
                })?;
                Some((c.id, repo, num))
            })
            .take(16)
            .collect();
        if repo_queries.is_empty() && branch_queries.is_empty() && conv_queries.is_empty() {
            return;
        }
        self.git_rail.pr_refreshing = true;
        cx.spawn(move || {
            let (repo_prs, project_prs, conv_prs) =
                crate::live::refresh_git_prs_batched(&repo_queries, &branch_queries, &conv_queries);
            Msg::GitRepoPrsUpdated { repo_prs, project_prs, conv_prs }
        });
    }

    #[cfg(feature = "live")]
    fn spawn_git_issues_refresh(&mut self, force: bool, cx: &mut Cx<Msg>) {
        if !matches!(self.backend, Backend::Live(_)) || self.issues.loading {
            return;
        }
        if !force && self.issues.last_refresh.is_some_and(|t| t.elapsed() < Duration::from_secs(90)) {
            return;
        }
        let mut seen_roots = HashSet::new();
        let repo_queries: Vec<(String, String)> = self
            .projects
            .iter()
            .flat_map(|p| p.paths.iter())
            .filter(|root| root.exists && root.git_repo.is_some() && seen_roots.insert(root.path.clone()))
            .take(12)
            .map(|root| (root.path.clone(), root.git_repo.clone().unwrap_or_default()))
            .collect();
        if repo_queries.is_empty() {
            return;
        }
        self.issues.loading = true;
        cx.spawn(move || {
            let (repos, notice) = crate::live::refresh_git_issues(&repo_queries);
            Msg::GitIssuesUpdated { repos, notice }
        });
    }

    fn resolve_issues_project(&self, explicit: Option<String>) -> Option<String> {
        let is_git_proj = |p: &ProjectItem| {
            self.issues.repo_for_project(p).is_some()
                || self.git_rail.repo_for_project(p).is_some()
                || p.paths.iter().any(|r| r.git_repo.is_some() || r.git_branch.is_some())
        };
        if let Some(pid) = explicit
            && self.projects.iter().any(|p| p.id == pid)
        {
            return Some(pid);
        }
        if let Some(pid) = self.issues.project.as_deref()
            && self.projects.iter().any(|p| p.id == pid && is_git_proj(p))
        {
            return Some(pid.to_owned());
        }
        if let Page::Conversation(id) = self.page
            && let Some(pid) = self.conversation(id).and_then(|c| c.project.as_deref())
            && self.projects.iter().any(|p| p.id == pid && is_git_proj(p))
        {
            return Some(pid.to_owned());
        }
        if let Some(pid) = self.git_rail.selected_project.as_deref()
            && self.projects.iter().any(|p| p.id == pid && is_git_proj(p))
        {
            return Some(pid.to_owned());
        }
        self.projects.iter().find(|p| is_git_proj(p)).map(|p| p.id.clone())
    }

    fn enter_issues(&mut self, project: Option<String>, number: Option<u64>, cx: &mut Cx<Msg>) {
        self.composer_panel = None;
        self.models.show_origins = false;
        self.project_picker = None;
        self.composer_menu = None;
        self.settings_menu_open = false;
        if matches!(self.page, Page::Conversation(_)) {
            self.return_page = Some(self.page);
            self.prev_rail_open = self.git_rail.open;
            self.git_rail.open = false;
        } else if self.page != Page::Issues && self.git_rail.open {
            self.prev_rail_open = true;
            self.git_rail.open = false;
        }
        self.issues.project = self.resolve_issues_project(project);
        if let Some(num) = number {
            self.issues.selected = Some(num);
            self.issues.query.clear();
            let is_closed = self
                .issues
                .project
                .as_deref()
                .and_then(|pid| self.projects.iter().find(|p| p.id == pid))
                .and_then(|p| self.issues.repo_for_project(p))
                .and_then(|r| r.items.iter().find(|i| i.number == num))
                .is_some_and(|i| i.state == crate::issues::IssueState::Closed);
            self.issues.filter = if is_closed {
                crate::issues::IssueFilter::Closed
            } else {
                crate::issues::IssueFilter::Open
            };
        }
        self.page = Page::Issues;
        #[cfg(feature = "live")]
        self.spawn_git_issues_refresh(false, cx);
    }

    fn enter_git_activity(&mut self, project: Option<String>, cx: &mut Cx<Msg>) {
        self.composer_panel = None;
        self.models.show_origins = false;
        self.project_picker = None;
        self.composer_menu = None;
        self.settings_menu_open = false;
        if matches!(self.page, Page::Conversation(_)) {
            self.return_page = Some(self.page);
            self.prev_rail_open = self.git_rail.open;
            self.git_rail.open = false;
        } else if self.page != Page::GitActivity && self.git_rail.open {
            self.prev_rail_open = true;
            self.git_rail.open = false;
        }
        if let Some(pid) = project {
            self.git_activity.project = Some(pid);
        }
        self.page = Page::GitActivity;
        #[cfg(feature = "live")]
        {
            let force = self.git_rail.repos.is_empty()
                || self.git_rail.last_local_refresh.is_none_or(|t| t.elapsed() >= Duration::from_secs(5));
            self.spawn_git_repo_refresh(force, cx);
            self.spawn_git_pr_refresh(false, cx);
        }
        let _ = cx;
    }

    fn leave_page(&mut self, cx: &mut Cx<Msg>) {
        self.settings_menu_open = false;
        self.composer_panel = None;
        self.project_picker = None;
        self.composer_menu = None;
        self.voice.recording_shortcut = None;
        self.voice.shortcut_conflict = None;
        let target = self
            .return_page
            .take()
            .filter(|p| matches!(p, Page::Conversation(_)))
            .or_else(|| self.recent().first().map(|c| Page::Conversation(c.id)))
            .unwrap_or_else(|| Page::Conversation(self.new_conversation_id()));
        if self.prev_rail_open {
            self.git_rail.open = true;
            self.prev_rail_open = false;
        }
        self.page = target;
        if matches!(target, Page::Conversation(_)) {
            cx.focus("composer");
        }
    }

    /// True when the sidebar `‹ Back` button should answer Escape without
    /// shadowing a higher-priority inline modal/editor Cancel button.
    pub fn sidebar_back_answers_escape(&self) -> bool {
        if matches!(self.page, Page::Conversation(_))
            || self.project_picker.is_some()
            || self.composer_panel.is_some()
            || self.connect.is_some()
            || self.voice.recording_shortcut.is_some()
        {
            return false;
        }
        if self.page == Page::Projects
            && (self.project_editor_open || self.project_editing_id.is_some() || self.t3_import.open)
        {
            return false;
        }
        if self.page == Page::Memory && self.looking.edit.is_some() {
            return false;
        }
        true
    }

    fn want_thumbs(&mut self, cx: &mut Cx<Msg>) {
        let mut paths: Vec<PathBuf> = std::mem::take(&mut self.wanted);
        let mut push_path = |p: PathBuf| {
            if !self.thumbs.contains_key(&p) && !paths.contains(&p) {
                paths.push(p);
            }
        };
        for c in &self.conversations {
            for att in &c.draft_attachments {
                if att.is_image() {
                    push_path(att.path.clone());
                }
            }
            for i in &c.transcript.items {
                match &i.body {
                    crate::transcript::Body::Tool(t) => {
                        if let Some(p) = t.output.as_ref().and_then(|o| o.image.clone()) {
                            push_path(p);
                        }
                    }
                    crate::transcript::Body::User { attachments, .. } => {
                        for att in attachments {
                            if att.is_image() {
                                push_path(att.path.clone());
                            }
                        }
                    }
                    crate::transcript::Body::Answer(a) => {
                        for p in a.doc.image_paths() {
                            push_path(p);
                        }
                    }
                    _ => {}
                }
            }
        }
        for p in paths {
            self.thumbs.insert(p.clone(), Thumb::Loading);
            let path = p.clone();
            cx.spawn(move || Msg::Thumb(path.clone(), thumb::make(&path)));
        }
    }

    fn schedule(&mut self, id: ConvId, cx: &mut Cx<Msg>) {
        let Some(c) = self.conversation_mut(id) else { return };
        if let Some(Turn::Script(p)) = &c.turn
            && let Some(d) = p.next_in()
        {
            cx.after(d, Msg::Step(id, p.generation));
        }
    }

    pub(crate) fn apply(&mut self, id: ConvId, events: Vec<Event>, cx: &mut Cx<Msg>) {
        let now = self.now();
        let Some(c) = self.conversation_mut(id) else { return };
        let mut finished = false;
        let mut finished_done = false;
        // The model answering (thinking, writing, asking for a tool) means
        // it's loaded.
        let mut answering = false;
        let mut starting = false;
        let mut tps = None;
        let mut rate_limit_updates = Vec::new();
        for e in events {
            if let Event::RateLimitUpdated { snapshot } = &e {
                rate_limit_updates.push(snapshot.clone());
            }
            if let Event::TurnFinished { decode_tps, reason, .. } = &e {
                tps = *decode_tps;
                if *reason == crate::agent::FinishReason::Done {
                    finished_done = true;
                }
            }
            if let Event::Notice { text, .. } = &e
                && text.starts_with("Starting the model server")
            {
                starting = true;
            }
            if matches!(e, Event::TurnFinished { .. } | Event::Error { .. }) {
                finished = true;
                c.unseen_reply = matches!(e, Event::TurnFinished { reason: crate::agent::FinishReason::Done, .. });
            }
            if matches!(
                e,
                Event::ReasoningDelta { .. }
                    | Event::TextDelta { .. }
                    | Event::ToolCall { .. }
                    | Event::UsageUpdate { .. }
            ) {
                answering = true;
            }
            c.apply_event(e, now);
        }
        c.updated = now;
        let memory_changed = std::mem::take(&mut c.transcript.memory_changed);
        let turn_model = c.turn_model.clone();
        let gui_turn = c.turn.is_some() || c.local_daemon_turn;
        let want_auto_title = finished_done
            && gui_turn
            && c.remote.is_none()
            && !c.title_manual
            && !c.title_generated
            && !c.title_in_flight;
        let finish_git_refresh = finished && c.remote.is_none() && c.project.is_some();
        if finished {
            c.turn = None;
            c.local_daemon_turn = false;
            c.turn_started = None;
        }
        for snap in rate_limit_updates {
            self.models.rate_limits.upsert(snap);
        }
        if gui_turn && turn_model == self.models.current_choice() {
            if let Some(tps) = tps {
                self.speed = Some(tps);
            }
            if (finished || answering) && self.chip.state == ModelState::Loading {
                self.chip.state = ModelState::Ready;
            } else if starting && !matches!(self.chip.state, ModelState::Missing) {
                self.chip.state = ModelState::Loading;
            }
        }
        if want_auto_title {
            #[cfg(feature = "live")]
            if crate::live::generate_title(self, id, false, cx)
                && let Some(c) = self.conversation_mut(id)
            {
                c.title_in_flight = true;
            }
            let _ = cx;
        }
        if memory_changed {
            self.reload_notes(cx);
        }
        if finish_git_refresh {
            #[cfg(feature = "live")]
            self.spawn_git_repo_refresh(true, cx);
        }
        if finished {
            #[cfg(feature = "live")]
            crate::live::sync_session_links(self, id);
        }
        self.want_thumbs(cx);
    }

    pub(crate) fn reload_notes(&mut self, cx: &mut Cx<Msg>) {
        #[cfg(feature = "live")]
        if let Backend::Live(env) = &self.backend {
            let snap = crate::live::memory_snapshot(env);
            self.notes = snap.notes;
            self.states = snap.states;
            self.tables = snap.tables;
            self.snapshots = snap.snapshots;
            self.projects = snap.projects;
            if let Some(pid) = self.last_project.as_deref()
                && !self.has_project(pid)
            {
                self.last_project = None;
                self.last_project_rev += 1;
                crate::live::save_last_project(env, None);
            }
        }
        if matches!(self.page, Page::Memory | Page::Backup | Page::Table) {
            self.look_at_backups(cx);
        }
    }

    fn save_voice(&mut self) {
        #[cfg(feature = "live")]
        if let Backend::Live(env) = &self.backend
            && let Err(e) = crate::live::save_voice(env, &self.voice)
        {
            self.set_voice_notice(e, true, false);
        }
    }

    fn save_tools(&mut self) {
        #[cfg(feature = "live")]
        if let Backend::Live(env) = &self.backend
            && let Err(e) = crate::live::save_tools(
                env,
                self.tools_panel.permission_mode_default,
                self.tools_panel.clipboard_default,
                &self.tools_panel.config,
            )
        {
            self.tools_panel.notice = Some(e);
        }
    }

    fn clear_daemon_turns(&mut self, cx: &mut Cx<Msg>) {
        let stuck: Vec<(ConvId, bool)> = self
            .conversations
            .iter()
            .filter(|c| c.daemon_running && c.remote.is_none())
            .map(|c| (c.id, c.turn.is_none() && c.transcript.busy))
            .collect();
        for (id, was_busy) in stuck {
            if let Some(c) = self.conversation_mut(id) {
                c.daemon_running = false;
                c.local_daemon_turn = false;
                if c.turn.is_none() {
                    c.turn_started = None;
                }
            }
            if was_busy {
                self.apply(
                    id,
                    vec![
                        Event::Notice {
                            level: Level::Warning,
                            text: "Background service stopped before this reply finished.".into(),
                        },
                        Event::TurnFinished {
                            resolved_model: None,
                            reason: crate::agent::FinishReason::Cancelled,
                            usage: crate::agent::Usage::default(),
                            decode_tps: None,
                        },
                    ],
                    cx,
                );
            }
        }
    }

    fn finish_add_mcp(
        &mut self,
        provider: CloudProvider,
        label: String,
        url: String,
        approval: String,
        allowed: Vec<String>,
        token_in_keyring: bool,
    ) {
        match provider {
            CloudProvider::OpenAi => {
                self.tools_panel.config.openai.mcp_servers.retain(|s| s.label != label);
                self.tools_panel.config.openai.mcp_servers.push(McpServerConfig {
                    label: label.clone(),
                    url,
                    authorization_token: None,
                    token_in_keyring,
                    require_approval: approval,
                    allowed_tools: allowed,
                });
                self.tools_panel.config.openai.mcp = true;
                self.tools_panel.openai_mcp_label.clear();
                self.tools_panel.openai_mcp_url.clear();
                self.tools_panel.openai_mcp_token.clear();
                self.tools_panel.openai_mcp_allowed.clear();
                self.tools_panel.notice = Some(if token_in_keyring {
                    format!("Added OpenAI MCP server {label:?} (token kept in keyring).")
                } else {
                    format!("Added OpenAI MCP server {label:?}.")
                });
            }
            CloudProvider::Anthropic => {
                self.tools_panel.config.anthropic.mcp_servers.retain(|s| s.label != label);
                self.tools_panel.config.anthropic.mcp_servers.push(McpServerConfig {
                    label: label.clone(),
                    url,
                    authorization_token: None,
                    token_in_keyring,
                    require_approval: "always".to_owned(),
                    allowed_tools: allowed,
                });
                self.tools_panel.config.anthropic.mcp = true;
                self.tools_panel.anthropic_mcp_label.clear();
                self.tools_panel.anthropic_mcp_url.clear();
                self.tools_panel.anthropic_mcp_token.clear();
                self.tools_panel.anthropic_mcp_allowed.clear();
                self.tools_panel.notice = Some(if token_in_keyring {
                    format!("Added Anthropic MCP server {label:?} (token kept in keyring).")
                } else {
                    format!("Added Anthropic MCP server {label:?}.")
                });
            }
            CloudProvider::Google => {}
        }
        self.save_tools();
    }

    fn set_voice_notice(&mut self, msg: impl Into<String>, is_error: bool, in_speech: bool) {
        self.voice.notice = Some(msg.into());
        self.voice.notice_is_error = is_error;
        self.voice.notice_in_speech = in_speech;
    }

    /// Ordered selectable choices shown in the open project picker: `(row_key, selection)`.
    pub fn picker_choices(&self, picker: &ProjectPickerState) -> Vec<(String, Option<String>)> {
        let q_lo = picker.query.trim().to_ascii_lowercase();
        let matches_kw = |kws: &[&str]| q_lo.is_empty() || kws.iter().any(|k| k.contains(&q_lo));
        let mut out = Vec::new();
        match picker.target {
            ProjectPickerTarget::Conversation(_) => {
                if matches_kw(&["none", "no project", "clear", "detach", "general"]) {
                    out.push(("__none__".to_owned(), None));
                }
            }
            ProjectPickerTarget::MemoryDraft | ProjectPickerTarget::MemoryEdit => {
                if matches_kw(&["global", "all sessions", "shared", "none"]) {
                    out.push(("__global__".to_owned(), None));
                }
            }
            ProjectPickerTarget::MemoryFilter => {
                if matches_kw(&["all", "all memories", "everything"]) {
                    out.push(("__all__".to_owned(), None));
                }
                if matches_kw(&["global", "global only", "shared"]) {
                    out.push(("__global__".to_owned(), Some("global".to_owned())));
                }
            }
        }
        for p in self.projects_mru(&picker.query) {
            out.push((p.id.clone(), Some(p.id.clone())));
        }
        out
    }

    fn assign_voice_shortcut(
        &mut self,
        action: crate::shortcuts::ShortcutAction,
        chord: crate::shortcuts::Chord,
        force: bool,
    ) {
        if !chord.has_modifier() && !chord.stands_alone() {
            self.voice.recording_shortcut = Some(action);
            self.set_voice_notice(
                "Use ⌃, ⌥, or ❖ with a key (Shift alone isn't allowed), or a standalone key like F13–F24, Pause, Scroll Lock, or Print.",
                true,
                false,
            );
            return;
        }
        let glyphs = chord.glyphs().concat();
        let config_str = chord.to_config();
        match &self.backend {
            Backend::Fixture => {
                let other_action = match action {
                    crate::shortcuts::ShortcutAction::PushToTalk => crate::shortcuts::ShortcutAction::Interrupt,
                    crate::shortcuts::ShortcutAction::Interrupt => crate::shortcuts::ShortcutAction::PushToTalk,
                };
                let collides = self
                    .voice
                    .shortcuts
                    .for_action(other_action)
                    .and_then(crate::shortcuts::Chord::parse)
                    .is_some_and(|c| c == chord);
                if collides && !force {
                    self.voice.shortcut_conflict = Some(ShortcutConflict {
                        action,
                        chord: config_str,
                        existing_label: other_action.label().to_owned(),
                    });
                    return;
                }
                if collides {
                    self.voice.shortcuts.set_for_action(other_action, None);
                }
                self.voice.shortcut_conflict = None;
                self.voice.shortcuts.set_for_action(action, Some(config_str));
                self.set_voice_notice(
                    format!(
                        "Bound {} to {glyphs} (synced with Settings ▸ Keyboard ▸ Shortcuts).",
                        action.label()
                    ),
                    false,
                    false,
                );
            }
            #[cfg(feature = "live")]
            Backend::Live(_) => {
                if !force
                    && let Some(existing_label) = crate::shortcuts::conflict(action, &chord)
                {
                    self.voice.shortcut_conflict = Some(ShortcutConflict {
                        action,
                        chord: config_str,
                        existing_label,
                    });
                    return;
                }
                match crate::shortcuts::save(action, Some(&chord)) {
                    Ok(shortcuts) => {
                        self.voice.shortcut_conflict = None;
                        self.voice.shortcuts = shortcuts;
                        self.set_voice_notice(
                            format!(
                                "Bound {} to {glyphs} (synced with Settings ▸ Keyboard ▸ Shortcuts).",
                                action.label()
                            ),
                            false,
                            false,
                        );
                    }
                    Err(e) => self.set_voice_notice(e, true, false),
                }
            }
        }
    }

    fn send(&mut self, id: ConvId, text: String, attachments: Vec<Attachment>, cx: &mut Cx<Msg>) {
        let text = text.trim().to_owned();
        if text.is_empty() && attachments.is_empty() {
            return;
        }
        let now = self.now();
        let remote = self.conversation(id).and_then(|c| c.remote.clone());
        if let Some(r) = remote {
            let tools_only = self.machines.by_name(&r.machine).is_some_and(|m| m.reachable && !m.has_model);
            let mut drop_notice = None;
            if !attachments.is_empty() {
                if text.is_empty() {
                    if let Some(c) = self.conversation_mut(id) {
                        c.draft_notice = Some("File attachments aren't sent to remote machines yet.".into());
                    }
                    return;
                }
                drop_notice =
                    Some("File attachments aren't sent to remote machines yet; sent your message without them.".into());
            }
            {
                let Some(c) = self.conversation_mut(id) else { return };
                if c.turn.is_some() || c.daemon_running || c.transcript.busy {
                    return;
                }
                if c.title.is_empty() {
                    c.title = suggested_title_or_short(&text);
                }
                c.transcript.user(&text, now);
                c.turn_model = None;
                c.draft = EditorContent::new("");
                c.draft_attachments.clear();
                c.draft_notice = drop_notice;
                c.sent += 1;
                c.updated = now;
            }
            if tools_only {
                if let Some(c) = self.conversation_mut(id) {
                    c.transcript.apply(
                        Event::Notice {
                            level: Level::Warning,
                            text: format!(
                                "{} has no model configured. Use a local conversation to run fleet tools on {} instead.",
                                r.machine, r.machine
                            ),
                        },
                        now,
                    );
                }
                return;
            }
            if let Some(c) = self.conversation_mut(id) {
                c.turn_started = Some(now);
            }
            match &self.backend {
                Backend::Fixture => {
                    let p = Player::new(fixture::script_for(&text));
                    if let Some(c) = self.conversation_mut(id) {
                        c.turn = Some(Turn::Script(p));
                    }
                    self.schedule(id, cx);
                }
                #[cfg(feature = "live")]
                Backend::Live(_) => crate::live::start_remote(self, id, &text, cx),
            }
            return;
        }

        let fixture = self.backend.is_fixture();
        let missing = self.chip.state == ModelState::Missing && !fixture;
        let no_account = match self.chip.state {
            ModelState::NoAccount(p) => Some(p.company()),
            _ => None,
        };
        let (active_project, reopened) = {
            let choice = self.models.current_choice();
            let Some(c) = self.conversation_mut(id) else { return };
            if c.turn.is_some() || c.daemon_running || c.transcript.busy {
                return;
            }
            let reopened = if c.completed {
                #[cfg(feature = "live")]
                if let Some(session) = c.session.as_mut()
                    && let Err(e) = session.set_completed(false)
                {
                    log::warn!("reopening completed session on send: {e}");
                }
                c.completed = false;
                true
            } else {
                false
            };
            if c.title.is_empty() {
                c.title = if !text.is_empty() {
                    suggested_title_or_short(&text)
                } else if let Some(first) = attachments.first() {
                    let prefix = if first.is_image() { "Photo" } else { "Attached" };
                    if attachments.len() == 1 {
                        title_of(&format!("{prefix}: {}", first.name))
                    } else {
                        title_of(&format!("{prefix}: {} (+{} more)", first.name, attachments.len() - 1))
                    }
                } else {
                    String::new()
                };
            }
            // The composer moves from the middle of the first page to the
            // window's foot: the next words still go to it.
            if c.is_empty() {
                cx.focus("composer");
            }
            c.transcript.user_with_attachments(&text, attachments.clone(), now);
            c.turn_model = choice;
            c.draft = EditorContent::new("");
            c.draft_attachments.clear();
            c.draft_notice = None;
            c.sent += 1;
            c.updated = now;
            (c.project.clone(), reopened)
        };
        if reopened {
            self.reveal_group(id);
        }
        self.want_thumbs(cx);
        if let Some(pid) = active_project {
            self.record_last_project(&pid);
        }
        if missing {
            if let Some(c) = self.conversation_mut(id) {
                c.transcript.apply(
                    Event::Notice {
                        level: Level::Warning,
                        text: "No model is downloaded yet. Choose one in Settings, and it will answer.".into(),
                    },
                    now,
                );
            }
            return;
        }
        if let Some(company) = no_account {
            if let Some(c) = self.conversation_mut(id) {
                c.transcript.apply(
                    Event::Notice {
                        level: Level::Warning,
                        text: format!(
                            "Tasuke uses a {company} model, but no {company} account is connected.                              Models, or choose a model on this computer."
                        ),
                    },
                    now,
                );
            }
            return;
        }
        if let Some(c) = self.conversation_mut(id) {
            c.turn_started = Some(now);
        }
        match &self.backend {
            Backend::Fixture => {
                let p = Player::new(fixture::script_for(&text));
                if let Some(c) = self.conversation_mut(id) {
                    c.turn = Some(Turn::Script(p));
                }
                if self.chip.state == ModelState::Asleep {
                    self.chip.state = ModelState::Loading;
                }
                self.schedule(id, cx);
            }
            #[cfg(feature = "live")]
            Backend::Live(_) => {
                crate::live::start(self, id, &text, &attachments, cx);
                let want_early_title = !text.trim().is_empty()
                    && self.models.can_title_in_parallel()
                    && self.conversation(id).is_some_and(|c| {
                        !c.is_remote()
                            && c.session.is_some()
                            && !c.title_manual
                            && !c.title_generated
                            && !c.title_in_flight
                    });
                if want_early_title
                    && crate::live::generate_title(self, id, false, cx)
                    && let Some(c) = self.conversation_mut(id)
                {
                    c.title_in_flight = true;
                }
            }
        }
    }

    /// Look at the model server, unless a look is under way or one was
    /// made lately: every 5 seconds while the window shows, every 30 while
    /// the desktop isn't showing it. Fixtures have no server.
    fn poll(&mut self, cx: &mut Cx<Msg>) {
        #[cfg(feature = "live")]
        if let Backend::Live(env) = &self.backend {
            let every = if self.suspended { POLL_HIDDEN } else { POLL_SHOWN };
            if self.polling || self.last_poll.is_some_and(|t| t.elapsed() + Duration::from_millis(500) < every) {
                return;
            }
            self.polling = true;
            let server = env.server();
            cx.spawn(move || Msg::Polled(Box::new(crate::server::poll(&server))));
            cx.spawn(|| Msg::VoiceStatusPolled(Box::new(crate::live::poll_voice())));
            if !self.suspended {
                if self.git_rail.open {
                    let force = self
                        .git_rail
                        .last_forced_refresh
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(30));
                    self.spawn_git_repo_refresh(force, cx);
                    self.spawn_git_pr_refresh(false, cx);
                } else if self
                    .git_rail
                    .last_local_refresh
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(20))
                {
                    self.spawn_git_repo_refresh(false, cx);
                }
                if self.page == Page::Machines {
                    self.refresh_machines_telemetry_if_live(false, cx);
                }
            }
        }
        let _ = cx;
    }

    pub fn set_stream(&mut self, s: MsgSender<Msg>) {
        self.stream = Some(s);
    }

    pub fn stream(&self) -> Option<&MsgSender<Msg>> {
        self.stream.as_ref()
    }

    fn start_download(&mut self, id: ModelId, cx: &mut Cx<Msg>) {
        if self.models.download.is_some() {
            return;
        }
        let Some(entry) = self.models.catalog.get(&id).cloned() else { return };
        let total = entry.download_size();
        let have = match self.models.installs.get(&id) {
            Some(Install::Partial { have, .. }) => *have,
            _ => Bytes::ZERO,
        };
        self.models.problem = None;
        let progress = Progress { done: have, total, rate: None, paused: false, checking: have > Bytes::ZERO };
        match &self.backend {
            Backend::Fixture => {
                self.models.download = Some(Downloading {
                    id,
                    progress,
                    simulated: true,
                    #[cfg(feature = "live")]
                    handle: None,
                });
                cx.after(Duration::from_millis(250), Msg::DownloadTick);
            }
            #[cfg(feature = "live")]
            Backend::Live(env) => {
                let handle = crate::live::download(env, &entry, self.stream.clone(), id.clone());
                self.models.download = Some(Downloading { id, progress, simulated: false, handle: Some(handle) });
            }
        }
    }

    fn download_finished(&mut self, id: &ModelId) {
        self.models.download = None;
        self.models.installs.insert(id.clone(), Install::Installed);
        if self.models.in_use.is_none() && self.models.cloud.is_none() {
            self.use_model(id.clone());
        }
        if self.first_run == Some(FirstRun::Downloading) {
            self.first_run = Some(FirstRun::Ready);
        }
    }

    fn use_model(&mut self, id: ModelId) {
        self.select_model(ModelChoice::Local(id));
    }

    pub(crate) fn use_cloud(&mut self, r: CloudModelRef) {
        self.select_model(ModelChoice::Cloud(r));
    }

    pub(crate) fn sync_peer_models(&mut self) {
        let mut next: Vec<(String, tasuke_models::SharedModelInfo)> = Vec::new();
        for m in &self.machines.machines {
            if !m.reachable || m.shared_models_port.is_none() {
                continue;
            }
            for sm in &m.shared_models {
                next.push((m.name.clone(), sm.clone()));
            }
        }
        self.models.peer_models = next;
    }

    /// The chip, after an account came or went.
    fn account_changed(&mut self) {
        let accounts = &self.models.accounts;
        self.models
            .expanded_cloud_providers
            .retain(|p| accounts.iter().any(|(q, a)| q == p && a.connected()));
        if let Some(r) = &self.models.cloud {
            let p = r.provider;
            self.chip.state =
                if self.models.account(p).connected() { ModelState::Cloud(p) } else { ModelState::NoAccount(p) };
        }
    }

    fn open_connect(&mut self, provider: CloudProvider, then_use: Option<CloudModelRef>, cx: &mut Cx<Msg>) {
        if self.connect.is_some() {
            return;
        }
        let Some(w) = self.window else { return };
        let sheet = cx.show_sheet(w);
        self.connect = Some(Connect {
            sheet,
            provider,
            key: String::new(),
            step: ConnectStep::Editing { error: None },
            then_use,
            oauth_cancel: None,
            auth_url: None,
        });
        cx.focus("connect-key");
    }

    /// Time the model whose row's key is `key`, on another thread (or, for
    /// a fixture, made up on timers).
    fn measure(&mut self, key: String, cx: &mut Cx<Msg>) {
        if self.models.timing.is_some() || self.generating() {
            return;
        }
        let cloud = CloudModelRef::parse(&key);
        // A local model's timing says which GPU it ran on.
        let hw = self.models.hardware.clone();
        if cloud.is_none() && hw.is_none() {
            return;
        }
        let first = if cloud.is_some() { "Measuring…" } else { "Loading the model…" };
        self.models.timing = Some(Timing { key: key.clone(), step: "Starting…".into() });
        self.models.timing_failed = None;
        match &self.backend {
            Backend::Fixture => {
                let made_up = hw
                    .as_ref()
                    .and_then(|hw| fixture::timing(&key, &self.models.catalog, hw))
                    .ok_or_else(|| "it isn't a model Tasuke can run".to_owned());
                cx.after(Duration::from_millis(400), Msg::Measuring(key.clone(), first.into()));
                if cloud.is_none() {
                    cx.after(Duration::from_millis(1400), Msg::Measuring(key.clone(), "Measuring…".into()));
                }
                cx.after(Duration::from_millis(2600), Msg::Measured(key, made_up));
            }
            #[cfg(feature = "live")]
            Backend::Live(env) => {
                crate::live::measure(env, key, cloud, &self.models.catalog, hw, self.stream.clone());
            }
        }
    }
}

/// Why a key didn't check out, in the window's words.
pub fn check_words(p: CloudProvider, e: &tasuke_models::CheckError) -> String {
    use tasuke_models::CheckError;
    let company = p.company();
    match e {
        CheckError::Rejected => format!("{company} didn't accept that key. Check that it was copied whole."),
        CheckError::Billing(m) => format!("The key works, but the account can't pay for requests yet: {m}"),
        CheckError::Unreachable(_) => format!("{company} couldn't be reached. Is this computer online?"),
        CheckError::Other { status, message } => format!("{company} answered {status}: {message}"),
    }
}

impl Program for Tasuke {
    type Msg = Msg;

    fn info(&self) -> AppInfo {
        // Aizome focuses a running window by ID before spawning a launcher.
        // Keep the development shortcut independent of the installed app.
        let (id, name) = if self.build.as_ref().is_some_and(|b| b.development()) {
            ("org.aizome.TasukeDev", "Tasuke Dev")
        } else {
            (APP_ID, "Tasuke")
        };
        let info = AppInfo::new(id, name, "Assistant").icon(Icon::MessageSquare);
        match &self.build {
            Some(build) => info.version(build.version.clone()),
            None => info,
        }
    }

    fn launched(&mut self, cx: &mut Cx<Msg>) {
        let w = cx.open_window(WindowSpec::new("Tasuke").size(1180.0, 780.0).min_size(760.0, 520.0));
        self.window = Some(w);
        self.stream = Some(cx.stream());
        self.want_thumbs(cx);
        // Relative times in the sidebar and the notes.
        cx.every(Duration::from_secs(30), Msg::Tick);
        if self.models.download.as_ref().is_some_and(|d| d.simulated) {
            cx.after(Duration::from_millis(250), Msg::DownloadTick);
        }
        // A fixture's sheet, open from the start.
        if let Some(c) = self.connect.as_mut() {
            c.sheet = cx.show_sheet(w);
        } else {
            // Opened to ask something: the words go straight in.
            cx.focus("composer");
        }
        #[cfg(feature = "live")]
        if let Backend::Live(_) = &self.backend {
            crate::live::launched(self, cx);
            cx.every(POLL_SHOWN, Msg::Poll);
            cx.send(Msg::Poll);
        }
    }

    fn menus(&self) -> MenuBar<Msg> {
        let current = match self.page {
            Page::Conversation(id) => Some(id),
            _ => None,
        };
        let conv = current.and_then(|id| self.conversation(id));
        let busy = conv.is_some_and(|c| c.turn.is_some() || c.daemon_running);
        let is_remote = conv.is_some_and(Conversation::is_remote);
        let mut file = Menu::new("File")
            .item(MenuItem::new("New conversation", Msg::NewConversation).shortcut(Shortcut::cmd('N')));
        if let Some(id) = current {
            file = file.item(MenuItem::new("Switch Machine…", Msg::MachinePickerOpen(id)).shortcut(Shortcut::cmd('E').shift()));
            if !is_remote {
                file = file.item(MenuItem::new("Switch Model…", Msg::ModelPickerOpen).shortcut(Shortcut::cmd('M').shift()));
                file =
                    file.item(MenuItem::new("Attach Photos or Files…", Msg::AttachPick(id)).shortcut(Shortcut::cmd('O')));
                if !self.projects.is_empty() {
                    file = file.item(
                        MenuItem::new("Switch Project…", Msg::ProjectPickerOpen(ProjectPickerTarget::Conversation(id)))
                            .shortcut(Shortcut::cmd('K')),
                    );
                }
            }
            file =
                file.separator().item(MenuItem::new("Stop", Msg::Stop(id)).shortcut(Shortcut::cmd('.')).enabled(busy));
        }
        // Whatever is being written on the page, the note or the row or the prompt.
        let save = match self.page {
            Page::Prompt => Some((Msg::Prompt(crate::prompt::Act::Save), self.prompt.unsaved().is_some())),
            Page::Memory => {
                let fits = self.looking.edit.as_ref().is_some_and(crate::memory::Edit::fits);
                Some((Msg::Memory(crate::memory::Act::Save), fits))
            }
            Page::Table => {
                let written = self.looking.table.as_ref().is_some_and(|t| t.rewritten().is_some());
                Some((Msg::Memory(crate::memory::Act::SaveRow), written))
            }
            _ => None,
        };
        if let Some((msg, ready)) = save {
            file = file.separator().item(MenuItem::new("Save", msg).shortcut(Shortcut::cmd('S')).enabled(ready));
        }
        // ❖⇧3 to ❖⇧5 are the desktop's, for screenshots.
        let go = Menu::new("Go")
            .item(MenuItem::new("Projects", Msg::Show(Page::Projects)).shortcut(Shortcut::cmd('0').shift()))
            .item(MenuItem::new("Machines", Msg::Show(Page::Machines)).shortcut(Shortcut::cmd('6').shift()))
            .item(MenuItem::new("Models", Msg::Show(Page::Models)).shortcut(Shortcut::cmd('1').shift()))
            .item(MenuItem::new("Usage & Limits", Msg::Show(Page::Usage)).shortcut(Shortcut::cmd('U')))
            .item(MenuItem::new("Voice & HUD", Msg::Show(Page::Voice)).shortcut(Shortcut::cmd('2').shift()))
            .item(MenuItem::new("Memory", Msg::Show(Page::Memory)).shortcut(Shortcut::cmd('3').shift()))
            .item(MenuItem::new("Compare Models", Msg::Show(Page::Compare)).shortcut(Shortcut::cmd('4').shift()))
            .item(MenuItem::new("Tools", Msg::Show(Page::Tools)).shortcut(Shortcut::cmd('5').shift()))
            .item(MenuItem::new("Prompt", Msg::Show(Page::Prompt)).shortcut(Shortcut::cmd('7').shift()))
            .item(MenuItem::new("Git Activity", Msg::GitActivityOpen { project: None }).shortcut(Shortcut::cmd('G').shift()))
            .item(MenuItem::new("Issues", Msg::IssuesOpen { project: None, number: None }).shortcut(Shortcut::cmd('I').shift()));
        let rail_label = if self.git_rail.open { "Hide Git Rail" } else { "Show Git Rail" };
        let mut view_menu = Menu::new("View")
            .item(MenuItem::new(rail_label, Msg::GitRailToggle).shortcut(Shortcut::cmd(']')));
        if !self.projects.is_empty() {
            view_menu = view_menu.item(MenuItem::new("Refresh Git Status", Msg::GitRailRefresh));
        }
        MenuBar::standard(&self.info()).with_file_menu(file).with_menu(view_menu).with_menu(go)
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<Msg>) {
        let page = self.page;
        self.handle(msg, cx);
        if page != self.page || self.project_picker.is_some() || self.connect.is_some() {
            self.composer_panel = None;
            self.settings_menu_open = false;
        }
        if self.composer_panel.is_some() {
            self.settings_menu_open = false;
        }
        if let Page::Conversation(id) = self.page
            && let Some(c) = self.conversation_mut(id)
        {
            c.unseen_reply = false;
        }
        let title = self.window_title();
        if title != self.title
            && let Some(w) = self.window
        {
            cx.set_title(w, title.clone());
            self.title = title;
        }
    }

    fn window_state(&mut self, _window: WindowKey, state: WindowState, cx: &mut Cx<Msg>) {
        let shown_again = self.suspended && !state.suspended;
        self.suspended = state.suspended;
        if shown_again {
            cx.send(Msg::Poll);
        }
    }

    fn view(&self, window: WindowKey) -> Element<Msg> {
        if let Some(c) = self.connect.as_ref().filter(|c| c.sheet == window) {
            return crate::ui::connect_sheet(self, c);
        }
        crate::ui::view(self)
    }
}

impl Tasuke {
    /// "Why is my disk filling up? — Tasuke", "Models — Tasuke".
    pub fn window_title(&self) -> String {
        let page = match (self.first_run.is_some(), self.page) {
            (true, _) => None,
            (_, Page::Projects) => Some("Projects".to_owned()),
            (_, Page::Machines) => Some("Machines".to_owned()),
            (_, Page::Models) => Some("Models".to_owned()),
            (_, Page::Usage) => Some("Usage & Limits".to_owned()),
            (_, Page::Voice) => Some("Voice & HUD".to_owned()),
            (_, Page::Memory) => Some("Memory".to_owned()),
            (_, Page::Prompt) => Some("System Prompt".to_owned()),
            (_, Page::Backup) => Some("A Backup of the Memory".to_owned()),
            (_, Page::Table) => self.looking.table.as_ref().map(|t| t.name.clone()),
            (_, Page::Tools) => Some("Permissions".to_owned()),
            (_, Page::Issues) => Some("Issues".to_owned()),
            (_, Page::GitActivity) => Some("Git Activity".to_owned()),
            (_, Page::Compare) => Some("Compare Models".to_owned()),
            (_, Page::Conversation(id)) => self.conversation(id).and_then(|c| {
                if !c.title.is_empty() {
                    Some(c.title.clone())
                } else {
                    c.remote.as_ref().map(|r| format!("On {}", r.machine))
                }
            }),
        };
        let name = if self.build.as_ref().is_some_and(|b| b.development()) { "Tasuke DEV" } else { "Tasuke" };
        match page {
            Some(p) => format!("{p} — {name}"),
            None => name.to_owned(),
        }
    }

    fn handle(&mut self, msg: Msg, cx: &mut Cx<Msg>) {
        match msg {
            Msg::Show(page) => {
                if page == Page::Issues {
                    self.enter_issues(None, None, cx);
                    return;
                }
                if page == Page::GitActivity {
                    self.enter_git_activity(None, cx);
                    return;
                }
                self.composer_panel = None;
                self.models.show_origins = false;
                self.project_picker = None;
                self.composer_menu = None;
                self.settings_menu_open = false;
                if matches!(self.page, Page::Conversation(_)) && !matches!(page, Page::Conversation(_)) {
                    self.return_page = Some(self.page);
                } else if matches!(page, Page::Conversation(_)) {
                    self.return_page = None;
                    if self.prev_rail_open {
                        self.git_rail.open = true;
                        self.prev_rail_open = false;
                    }
                }
                if page != Page::Voice {
                    self.voice.recording_shortcut = None;
                    self.voice.shortcut_conflict = None;
                }
                if page != self.page {
                    (self.memory_notice, self.memory_undo) = (None, None);
                }
                self.page = page;
                if matches!(page, Page::Memory | Page::Backup) {
                    self.look_at_backups(cx);
                }
                if page == Page::Prompt {
                    self.read_prompt(cx);
                }
                if let Page::Conversation(cid) = page {
                    if self.conversation(cid).is_some_and(|c| !c.is_busy() && !c.needs_you()) {
                        self.reveal_group(cid);
                    }
                    if let Some(pid) = self
                        .conversation(cid)
                        .filter(|c| !c.is_remote())
                        .and_then(|c| c.project.clone())
                    {
                        self.record_last_project(&pid);
                    }
                    cx.focus("composer");
                }
                #[cfg(feature = "live")]
                if let Backend::Live(env) = &self.backend {
                    if page == Page::Voice {
                        cx.spawn(|| Msg::VoiceStatusPolled(Box::new(crate::live::poll_voice())));
                    } else if page == Page::Usage {
                        self.refresh_usage_if_live(cx, Some(false));
                    } else if page == Page::Machines {
                        let stale = self
                            .machines
                            .last_checked
                            .is_none_or(|t| self.now().saturating_sub(t) >= 15_000);
                        if stale && !self.machines.loading {
                            self.machines.loading = true;
                            self.machines.error = None;
                            let paths = env.paths.clone();
                            cx.spawn(move || Msg::MachinesLoaded(crate::live::probe_machines(&paths, false)));
                        } else {
                            self.refresh_machines_telemetry_if_live(false, cx);
                        }
                    }
                }
            }
            Msg::Rename(id) => {
                if self.conversation(id).is_some_and(Conversation::is_remote) {
                    return;
                }
                self.reveal_group(id);
                if let Some(c) = self.conversation(id) {
                    self.rename_draft = c.title.clone();
                    self.renaming = Some(id);
                    self.rename_error = None;
                    cx.focus("rename-session");
                }
            }
            Msg::RenameDraft(value) => {
                self.rename_draft = value;
                self.rename_error = None;
            }
            Msg::RenameCancel => self.renaming = None,
            Msg::RenameSave => {
                let Some(id) = self.renaming else { return };
                let name = self.rename_draft.trim().to_owned();
                if name.is_empty() || name.contains(char::is_control) || name.chars().count() > 100 {
                    self.rename_error = Some("Use 1–100 characters on one line.".into());
                    return;
                }
                if let Some(c) = self.conversation_mut(id) {
                    #[cfg(feature = "live")]
                    if let Some(session) = c.session.as_mut()
                        && let Err(e) = session.rename(&name)
                    {
                        self.rename_error = Some(format!("Couldn't save: {e}"));
                        return;
                    }
                    c.title = name;
                    c.title_manual = true;
                    c.title_generated = true;
                }
                self.renaming = None;
            }
            Msg::RegenerateTitle(id) => {
                let can_regen = self.conversation(id).is_some_and(|c| !c.is_remote() && !c.is_empty());
                if !can_regen {
                    return;
                }
                #[cfg(feature = "live")]
                if matches!(self.backend, Backend::Live(_))
                    && crate::live::generate_title(self, id, true, cx)
                    && let Some(c) = self.conversation_mut(id)
                {
                    c.title_in_flight = true;
                }
                let _ = cx;
            }
            Msg::TitleGenerated(id, title, force) => {
                let renaming = self.renaming == Some(id);
                if let Some(c) = self.conversation_mut(id) {
                    c.title_in_flight = false;
                    if !renaming && (force || !c.title_manual) {
                        #[cfg(feature = "live")]
                        if let Some(session) = c.session.as_mut()
                            && let Ok(false) = session.set_auto_title(&title, force)
                        {
                            return;
                        }
                        c.title = title;
                        c.title_generated = true;
                        if force {
                            c.title_manual = false;
                        }
                    }
                }
            }
            Msg::TitleFailed(id) => {
                if let Some(c) = self.conversation_mut(id) {
                    c.title_in_flight = false;
                }
            }
            Msg::SetCompleted(id, completed) => {
                self.set_conversation_completed(id, completed);
            }
            Msg::SetPinned(id, pinned) => {
                self.set_conversation_pinned(id, pinned);
            }
            Msg::ToggleCompletedSection => {
                self.set_completed_open(!self.completed_open);
            }
            Msg::NewConversation => {
                self.composer_panel = None;
                self.project_picker = None;
                self.composer_menu = None;
                self.settings_menu_open = false;
                self.return_page = None;
                if self.prev_rail_open {
                    self.git_rail.open = true;
                    self.prev_rail_open = false;
                }
                let id = self.new_conversation_id();
                self.page = Page::Conversation(id);
                cx.focus("composer");
            }
            Msg::Edit(id, action) => {
                if let Some(c) = self.conversation_mut(id) {
                    c.draft.perform(action);
                    c.draft_notice = None;
                }
            }
            Msg::Paste(id, plain_only) => {
                let read = cx.clipboard_read();
                cx.spawn(move || Msg::PasteReady(id, attachments::read_clipboard_paste(&read, plain_only)));
            }
            Msg::PasteReady(id, outcome) => {
                let mut need_thumbs = false;
                if let Some(c) = self.conversation_mut(id) {
                    match outcome {
                        PasteOutcome::Text(text) => {
                            let current_text = c.draft.text();
                            let sel = c.draft.selection();
                            if let Some(edit) = crate::widgets::lists::paste_url_over_selection(&current_text, sel, &text) {
                                let end = edit.range.start + edit.text.chars().count();
                                c.draft.perform(EditorAction::Replace { range: edit.range, text: edit.text });
                                if edit.selection != aizome_kit::editor::Selection::caret(end) {
                                    c.draft.perform(EditorAction::Select(edit.selection));
                                }
                            } else {
                                c.draft.perform(EditorAction::Paste(text));
                            }
                            c.draft_notice = None;
                            cx.focus("composer");
                        }
                        PasteOutcome::Attachments { items, notice } => {
                            if c.is_remote() {
                                c.draft_notice =
                                    Some("File attachments are only available in local conversations.".into());
                            } else {
                                for att in items {
                                    if !c.draft_attachments.iter().any(|existing| existing.path == att.path) {
                                        if att.is_image() {
                                            need_thumbs = true;
                                        }
                                        c.draft_attachments.push(att);
                                    }
                                }
                                c.draft_notice = notice;
                                cx.focus("composer");
                            }
                        }
                        PasteOutcome::Error(err) => {
                            c.draft_notice = Some(err);
                        }
                        PasteOutcome::Empty => {}
                    }
                }
                if need_thumbs {
                    self.want_thumbs(cx);
                }
            }
            Msg::Drop(id, dropped) => {
                let paths = attachments::parse_file_urls(&dropped.urls);
                if !paths.is_empty() {
                    if self.conversation(id).is_some_and(Conversation::is_remote) {
                        if let Some(c) = self.conversation_mut(id) {
                            c.draft_notice =
                                Some("File attachments are only available in local conversations.".into());
                        }
                    } else {
                        cx.spawn(move || {
                            let (items, notice) = attachments::attachments_from_paths(paths);
                            if !items.is_empty() {
                                Msg::PasteReady(id, PasteOutcome::Attachments { items, notice })
                            } else if let Some(msg) = notice {
                                Msg::PasteReady(id, PasteOutcome::Error(msg))
                            } else {
                                Msg::PasteReady(id, PasteOutcome::Empty)
                            }
                        });
                    }
                } else if let Some(text) = dropped.text.filter(|t| !t.is_empty()) {
                    if let Some(c) = self.conversation_mut(id) {
                        c.draft.perform(EditorAction::Paste(text));
                        c.draft_notice = None;
                        cx.focus("composer");
                    }
                }
            }
            Msg::AttachPick(id) => {
                if self.conversation(id).is_some_and(Conversation::is_remote) {
                    if let Some(c) = self.conversation_mut(id) {
                        c.draft_notice = Some("File attachments are only available in local conversations.".into());
                    }
                    return;
                }
                let initial = self
                    .conversation(id)
                    .and_then(|c| c.project.as_deref())
                    .and_then(|pid| self.projects.iter().find(|p| p.id == pid))
                    .and_then(|p| p.paths.first())
                    .map(|p| PathBuf::from(&p.path));
                match &self.backend {
                    Backend::Fixture => {
                        if let Some(c) = self.conversation_mut(id) {
                            c.draft_notice = Some("Attach photos or files by pasting (❖V) or dropping them here.".into());
                        }
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(_) => {
                        cx.spawn(move || {
                            let res = crate::live::pick_files_with_hako(
                                initial,
                                "Attach photos or files",
                                "Attach",
                            );
                            Msg::AttachPicked(id, res)
                        });
                    }
                }
            }
            Msg::AttachPicked(id, res) => match res {
                Ok(paths) if paths.is_empty() => {}
                Ok(paths) => {
                    cx.spawn(move || {
                        let (items, notice) = attachments::attachments_from_paths(paths);
                        if !items.is_empty() {
                            Msg::PasteReady(id, PasteOutcome::Attachments { items, notice })
                        } else if let Some(msg) = notice {
                            Msg::PasteReady(id, PasteOutcome::Error(msg))
                        } else {
                            Msg::PasteReady(id, PasteOutcome::Empty)
                        }
                    });
                }
                Err(e) => {
                    if let Some(c) = self.conversation_mut(id) {
                        c.draft_notice = Some(e);
                    }
                }
            },
            Msg::AttachRemove(id, idx) => {
                if let Some(c) = self.conversation_mut(id)
                    && idx < c.draft_attachments.len()
                {
                    let removed = c.draft_attachments.remove(idx);
                    if removed.staged {
                        let _ = std::fs::remove_file(&removed.path);
                    }
                }
            }
            Msg::DismissDraftNotice(id) => {
                if let Some(c) = self.conversation_mut(id) {
                    c.draft_notice = None;
                }
            }
            Msg::Send(id) => {
                let (text, atts) = self
                    .conversation(id)
                    .map(|c| (c.draft.text(), c.draft_attachments.clone()))
                    .unwrap_or_default();
                self.send(id, text, atts, cx);
            }
            Msg::Suggest(id, text) => self.send(id, text, Vec::new(), cx),
            Msg::ComposerMenu(which) => {
                if which.is_some() {
                    self.composer_panel = None;
                }
                self.composer_menu = which;
            }
            Msg::ConversationSearch(words) => self.conversation_search = words,
            Msg::Stop(id) => {
                let now = self.now();
                let stream = self.stream.clone();
                let Some(c) = self.conversation_mut(id) else { return };
                match c.turn.as_mut() {
                    Some(Turn::Script(p)) => {
                        let events = p.cancel();
                        for e in events {
                            c.transcript.apply(e, now);
                        }
                        c.turn = None;
                        c.turn_started = None;
                    }
                    #[cfg(feature = "live")]
                    Some(Turn::Live(l)) => l.cancel(),
                    None => {
                        if let Some(r) = c.remote.as_mut() {
                            if c.daemon_running {
                                #[cfg(feature = "live")]
                                if let Some(sid) = r.session_id.clone() {
                                    crate::live::remote_cancel(id, r.address.clone(), sid, stream);
                                } else {
                                    r.starting = false;
                                    c.daemon_running = false;
                                    c.turn_started = None;
                                }
                                #[cfg(not(feature = "live"))]
                                {
                                    let _ = (r, stream);
                                }
                            }
                        } else {
                            #[cfg(feature = "live")]
                            if c.daemon_running
                                && let Some(sid) = c.session.as_ref().map(|s| s.id().clone())
                            {
                                crate::live::daemon_cancel(sid);
                            }
                        }
                    }
                }
            }
            Msg::Retry(id) => {
                let choice = self.models.current_choice();
                let Some((text, atts)) = self
                    .conversation(id)
                    .and_then(|c| c.transcript.last_user())
                    .map(|(t, a)| (t.to_owned(), a.to_vec()))
                else {
                    return;
                };
                // The message and what went wrong stay; the turn runs again
                // (once: a turn under way isn't started twice).
                if self.conversation(id).is_none_or(|c| c.turn.is_some() || c.daemon_running) {
                    return;
                }
                if let Some(r) = self.conversation(id).and_then(|c| c.remote.clone()) {
                    if self.machines.by_name(&r.machine).is_some_and(|m| m.reachable && !m.has_model) {
                        let now = self.now();
                        if let Some(c) = self.conversation_mut(id) {
                            c.transcript.apply(
                                Event::Notice {
                                    level: Level::Warning,
                                    text: format!(
                                        "{} has no model configured. Use a local conversation to run fleet tools on {} instead.",
                                        r.machine, r.machine
                                    ),
                                },
                                now,
                            );
                        }
                        return;
                    }
                    let now = self.now();
                    if let Some(c) = self.conversation_mut(id) {
                        c.turn_model = None;
                        c.turn_started = Some(now);
                    }
                    match &self.backend {
                        Backend::Fixture => {
                            if let Some(c) = self.conversation_mut(id) {
                                c.turn = Some(Turn::Script(Player::new(fixture::script_for(&text))));
                            }
                            self.schedule(id, cx);
                        }
                        #[cfg(feature = "live")]
                        Backend::Live(_) => crate::live::start_remote(self, id, &text, cx),
                    }
                    return;
                }
                if let Some(pid) = self.conversation(id).and_then(|c| c.project.clone()) {
                    self.record_last_project(&pid);
                }
                let now = self.now();
                if let Some(c) = self.conversation_mut(id) {
                    c.turn_model = choice;
                    c.turn_started = Some(now);
                }
                if self.chip.state == ModelState::Asleep || self.chip.state == ModelState::Off {
                    self.chip.state = ModelState::Loading;
                }
                match &self.backend {
                    Backend::Fixture => {
                        if let Some(c) = self.conversation_mut(id) {
                            c.turn = Some(Turn::Script(Player::new(fixture::script_for(&text))));
                        }
                        self.schedule(id, cx);
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(_) => crate::live::start(self, id, &text, &atts, cx),
                }
            }
            Msg::Decide(id, call, decision) => {
                let stream = self.stream.clone();
                let (sent, active_project, is_remote) = {
                    let Some(c) = self.conversation_mut(id) else { return };
                    let Some(sent) = c.transcript.decide(&call, decision) else { return };
                    (sent, c.project.clone(), c.is_remote())
                };
                if !is_remote && let Some(pid) = active_project {
                    self.record_last_project(&pid);
                }
                let Some(c) = self.conversation_mut(id) else { return };
                match c.turn.as_mut() {
                    Some(Turn::Script(p)) => {
                        p.decide(&call, &sent);
                        self.schedule(id, cx);
                    }
                    #[cfg(feature = "live")]
                    Some(Turn::Live(l)) => l.decide(&call, sent),
                    None => {
                        if let Some(r) = c.remote.as_ref() {
                            #[cfg(feature = "live")]
                            if c.daemon_running
                                && let Some(sid) = r.session_id.clone()
                            {
                                crate::live::remote_decide(id, r.address.clone(), sid, call, sent, stream);
                            }
                            #[cfg(not(feature = "live"))]
                            let _ = (r, stream);
                        } else {
                            #[cfg(feature = "live")]
                            if c.daemon_running
                                && let Some(sid) = c.session.as_ref().map(|s| s.id().clone())
                            {
                                crate::live::daemon_decide(sid, call, sent);
                            }
                        }
                    }
                }
            }
            Msg::Toggle(id, key) => {
                if let Some(c) = self.conversation_mut(id)
                    && !c.open.remove(&key)
                {
                    c.open.insert(key);
                }
            }
            Msg::SetRunFilter(id, key, filter) => {
                if let Some(c) = self.conversation_mut(id) {
                    if filter == crate::fold::WorkFilter::All {
                        c.run_filters.remove(&key);
                    } else {
                        c.run_filters.insert(key, filter);
                    }
                }
            }
            Msg::OpenRunFiltered(id, key, filter) => {
                if let Some(c) = self.conversation_mut(id) {
                    c.open.insert(key);
                    if filter == crate::fold::WorkFilter::All {
                        c.run_filters.remove(&key);
                    } else {
                        c.run_filters.insert(key, filter);
                    }
                }
            }
            Msg::Read(id, r) => {
                if let Some(c) = self.conversation_mut(id) {
                    c.reading = r;
                }
            }
            Msg::Act(id, on) => {
                let mode = if on {
                    self.conversation(id).map_or(PermissionMode::Manual, |c| c.permission_mode)
                } else {
                    PermissionMode::Manual
                };
                self.apply_chat_permission(id, PermissionChange::Mode { act: on, mode });
            }
            Msg::AutoApprove(id, on) => {
                let mode = if on { PermissionMode::Auto } else { PermissionMode::Manual };
                let act = on || self.conversation(id).is_some_and(|c| c.act);
                self.apply_chat_permission(id, PermissionChange::Mode { act, mode });
            }
            Msg::ModelPickerOpen => {
                if self.first_run.is_some()
                    || !matches!(self.page, Page::Conversation(id) if self.conversation(id).is_some_and(|c| !c.is_remote()))
                {
                    return;
                }
                if matches!(self.composer_panel, Some(ComposerPanel::Models(_))) {
                    self.close_composer_panel(cx);
                    return;
                }
                self.project_picker = None;
                self.composer_menu = None;
                let current = self.models.current_choice();
                self.composer_panel = Some(ComposerPanel::Models(ModelPicker::for_current(current.as_ref())));
                cx.focus("model-picker-search");
            }
            Msg::ModelPickerProvider(provider) => {
                if let Some(ComposerPanel::Models(p)) = &mut self.composer_panel {
                    p.provider = provider;
                    p.query.clear();
                    p.highlighted = 0;
                    p.hovered = None;
                    p.error = None;
                    cx.focus("model-picker-search");
                }
            }
            Msg::PermissionsOpen(id) => {
                if self.page != Page::Conversation(id) {
                    return;
                }
                self.project_picker = None;
                self.composer_menu = None;
                self.composer_panel = Some(ComposerPanel::Permissions(id));
                cx.focus("composer-mode");
            }
            Msg::ContextOpen(id) => {
                if self.page != Page::Conversation(id) {
                    return;
                }
                if matches!(self.composer_panel, Some(ComposerPanel::Context(cur)) if cur == id) {
                    self.composer_panel = None;
                    return;
                }
                self.project_picker = None;
                self.composer_menu = None;
                self.composer_panel = Some(ComposerPanel::Context(id));
            }
            Msg::ComposerPanelClose => self.close_composer_panel(cx),
            Msg::ModelPickerQuery(query) => {
                if let Some(ComposerPanel::Models(p)) = &mut self.composer_panel {
                    p.query = query;
                    p.highlighted = 0;
                    p.hovered = None;
                }
            }
            Msg::ModelPickerMove(delta) => {
                if let Some(ComposerPanel::Models(p)) = &mut self.composer_panel {
                    let len = self.models.picker_rows_for(p.provider, &p.query).len();
                    p.highlighted = p.highlighted.saturating_add_signed(delta as isize).min(len.saturating_sub(1));
                    p.hovered = None;
                }
            }
            Msg::ModelPickerHover(row) => {
                if let Some(ComposerPanel::Models(p)) = &mut self.composer_panel {
                    p.hovered = row;
                }
            }
            Msg::ModelPickerSubmit => {
                if let Some(ComposerPanel::Models(p)) = &self.composer_panel
                    && let Some(row) = self.models.picker_rows_for(p.provider, &p.query).get(p.highlighted)
                {
                    self.pick_model(row.action.clone(), cx);
                }
            }
            Msg::ModelPickerSelect(action) => self.pick_model(action, cx),
            Msg::SetThinkingEffort(effort) => self.set_thinking_effort(effort),
            Msg::CommandMode(id, mode) => {
                self.composer_menu = None;
                let (act, permission_mode) = match mode {
                    0 => (false, PermissionMode::Manual),
                    2 => (true, PermissionMode::Auto),
                    3 => (true, PermissionMode::Bypass),
                    _ => (true, PermissionMode::Manual),
                };
                self.apply_chat_permission(id, PermissionChange::Mode { act, mode: permission_mode });
            }
            Msg::ScreenVision(id, on) => {
                self.apply_chat_permission(id, PermissionChange::Screen(on));
            }
            Msg::Clipboard(id, on) => {
                self.apply_chat_permission(id, PermissionChange::Clipboard(on));
            }
            Msg::Desktop(id, on) => {
                self.apply_chat_permission(id, PermissionChange::Desktop(on));
            }
            Msg::Step(id, generation) => {
                let Some(c) = self.conversation_mut(id) else { return };
                let Some(Turn::Script(p)) = c.turn.as_mut() else { return };
                if p.generation != generation {
                    return;
                }
                let events: Vec<Event> = p.advance().into_iter().collect();
                self.apply(id, events, cx);
                self.schedule(id, cx);
            }
            Msg::Woke(id) => {
                #[cfg(feature = "live")]
                {
                    let events = match self.conversation(id).and_then(|c| c.turn.as_ref()) {
                        Some(Turn::Live(l)) => l.drain(),
                        _ => Vec::new(),
                    };
                    if !events.is_empty() {
                        self.apply(id, events, cx);
                    }
                }
                let _ = id;
            }
            Msg::Thumb(path, thumb) => {
                self.thumbs.insert(path, thumb);
            }
            Msg::OpenLink(url) => cx.open_url(&url),
            Msg::Poll => self.poll(cx),
            Msg::Polled(p) => {
                self.polling = false;
                self.last_poll = Some(Instant::now());
                let in_use = self.models.in_use.clone();
                let installed = in_use.as_ref().is_some_and(|id| self.models.install(id) == Install::Installed);
                let current = self.models.current_choice();
                let busy = self
                    .conversations
                    .iter()
                    .any(|c| c.remote.is_none() && ((c.turn.is_some() && c.turn_model == current) || c.daemon_running));
                // A cloud or peer-hosted model's state isn't the local llama-server's.
                if self.models.cloud.is_none() && self.models.peer_host.is_none() {
                    self.chip.state = crate::server::chip_state(&p, in_use.as_ref(), installed, busy, self.chip.state);
                }
                let name = self.chip.name.clone();
                let local_in_use = in_use.as_ref().filter(|_| self.models.peer_host.is_none());
                self.models.server =
                    crate::server::line(&p, local_in_use.map(|id| (id, name.as_str())), self.models.idle_minutes);
            }
            #[cfg(feature = "live")]
            Msg::Loaded(l) => {
                crate::live::loaded(self, *l, cx);
                self.want_thumbs(cx);
                self.spawn_git_repo_refresh(true, cx);
                self.spawn_git_pr_refresh(true, cx);
                self.spawn_git_issues_refresh(false, cx);
            }
            Msg::GitPrsUpdated { project_prs, conv_prs } => {
                for (pid, pr) in project_prs {
                    if let Some(p) = self.projects.iter_mut().find(|p| p.id == pid)
                        && let Some(first) = p.paths.first_mut()
                    {
                        let mut next = pr;
                        if next.url.is_none()
                            && let Some(prev) = &first.git_pr
                            && prev.number == next.number
                        {
                            next.url = prev.url.clone();
                        }
                        first.git_pr = Some(next);
                    }
                }
                for (cid, pr) in conv_prs {
                    if let Some(c) = self.conversation_mut(cid) {
                        let mut next = pr;
                        if next.url.is_none()
                            && let Some(prev) = &c.pr
                            && prev.number == next.number
                        {
                            next.url = prev.url.clone();
                        }
                        c.pr = Some(next);
                    }
                }
            }
            Msg::GitRailToggle => {
                self.settings_menu_open = false;
                let opening = !self.git_rail.open;
                self.git_rail.open = opening;
                if opening {
                    let active_git_pid = match self.page {
                        Page::Conversation(id) => self
                            .conversation(id)
                            .and_then(|c| c.project.as_deref())
                            .and_then(|pid| self.projects.iter().find(|p| p.id == pid))
                            .filter(|p| {
                                self.git_rail.repo_for_project(p).is_some()
                                    || p.paths.iter().any(|r| r.git_branch.is_some() || r.git_repo.is_some())
                            })
                            .map(|p| p.id.clone()),
                        _ => None,
                    };
                    if let Some(pid) = active_git_pid {
                        self.git_rail.scope = crate::git::GitRailScope::Project;
                        self.git_rail.selected_project = Some(pid);
                    } else if self.git_rail.selected_project.is_none() {
                        self.git_rail.scope = crate::git::GitRailScope::AllProjects;
                    }
                    #[cfg(feature = "live")]
                    {
                        let force = self.git_rail.repos.is_empty()
                            || self.git_rail.last_local_refresh.is_none_or(|t| t.elapsed() >= Duration::from_secs(5));
                        self.spawn_git_repo_refresh(force, cx);
                        self.spawn_git_pr_refresh(false, cx);
                    }
                }
            }
            Msg::GitRailClose => {
                self.git_rail.open = false;
            }
            Msg::GitRailWidth(w) => {
                self.git_rail.width = w.clamp(crate::git::MIN_RAIL_WIDTH, crate::git::MAX_RAIL_WIDTH);
            }
            Msg::GitRailScope(scope) => {
                self.git_rail.scope = scope;
                if scope == crate::git::GitRailScope::Project && self.git_rail.selected_project.is_none() {
                    let active_git_pid = match self.page {
                        Page::Conversation(id) => self
                            .conversation(id)
                            .and_then(|c| c.project.as_deref())
                            .and_then(|pid| self.projects.iter().find(|p| p.id == pid))
                            .filter(|p| {
                                self.git_rail.repo_for_project(p).is_some()
                                    || p.paths.iter().any(|r| r.git_branch.is_some() || r.git_repo.is_some())
                            })
                            .map(|p| p.id.clone()),
                        _ => None,
                    };
                    self.git_rail.selected_project = active_git_pid.or_else(|| {
                        self.projects
                            .iter()
                            .find(|p| {
                                self.git_rail.repo_for_project(p).is_some()
                                    || p.paths.iter().any(|r| r.git_branch.is_some() || r.git_repo.is_some())
                            })
                            .map(|p| p.id.clone())
                    });
                }
            }
            Msg::GitRailSelectProject(pid) => {
                self.git_rail.selected_project = Some(pid);
                self.git_rail.scope = crate::git::GitRailScope::Project;
                self.git_rail.expanded_branch = None;
            }
            Msg::GitRailToggleBranch(root, branch) => {
                let key = (root, branch);
                if self.git_rail.expanded_branch.as_ref() == Some(&key) {
                    self.git_rail.expanded_branch = None;
                } else {
                    self.git_rail.expanded_branch = Some(key);
                }
            }
            Msg::GitRailToggleStale(root) => {
                if !self.git_rail.show_stale.remove(&root) {
                    self.git_rail.show_stale.insert(root);
                }
            }
            Msg::GitRailRefresh => {
                #[cfg(feature = "live")]
                {
                    self.spawn_git_repo_refresh(true, cx);
                    self.spawn_git_pr_refresh(true, cx);
                    self.spawn_git_issues_refresh(true, cx);
                }
            }
            Msg::GitRailFixCi(req) => {
                if self.git_rail.fixing_ci == Some((req.repo_root.clone(), req.pr_number)) {
                    return;
                }
                self.git_rail.fixing_ci = Some((req.repo_root.clone(), req.pr_number));
                match &self.backend {
                    Backend::Fixture => {
                        let summary = if req.failed_checks.is_empty() {
                            "Failing checks:\n- check (FAILURE)".to_owned()
                        } else {
                            format!(
                                "Failing checks:\n{}\n\nFailed log excerpt (run 12345, {}):\n```text\nerror[E0425]: sample CI failure\n```",
                                req.failed_checks
                                    .iter()
                                    .map(|c| format!("- {c} (FAILURE)"))
                                    .collect::<Vec<_>>()
                                    .join("\n"),
                                req.failed_checks.join(", "),
                            )
                        };
                        self.handle(Msg::GitRailFixCiReady { req, logs: Ok(summary) }, cx);
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(_) => {
                        let req_bg = req.clone();
                        cx.spawn(move || {
                            let logs = crate::live::fetch_pr_failed_logs(&req_bg);
                            Msg::GitRailFixCiReady { req: req_bg, logs }
                        });
                    }
                }
            }
            Msg::GitRailFixCiReady { req, logs } => {
                if self.git_rail.fixing_ci == Some((req.repo_root.clone(), req.pr_number)) {
                    self.git_rail.fixing_ci = None;
                }
                let draft = crate::git::format_fix_ci_draft(
                    &req,
                    match &logs {
                        Ok(s) => Ok(s.as_str()),
                        Err(e) => Err(e.as_str()),
                    },
                );
                let target_project = self
                    .projects
                    .iter()
                    .find(|p| p.id == req.project_id)
                    .map(|p| p.id.clone());
                self.start_group_chat(target_project, cx);
                if let Page::Conversation(cid) = self.page
                    && let Some(c) = self.conversation_mut(cid)
                {
                    c.pr = Some(PrInfo { number: req.pr_number, state: req.pr_state, url: req.pr_url.clone() });
                    #[cfg(feature = "live")]
                    if let Some(session) = c.session.as_mut() {
                        let _ = session.set_linked_pr(Some(tasuke_agent::LinkedPr {
                            number: req.pr_number,
                            url: req.pr_url.clone(),
                            repo: None,
                            state: Some(match req.pr_state {
                                PrState::Open => "open",
                                PrState::Merged => "merged",
                                PrState::Draft => "draft",
                                PrState::Closed => "closed",
                            }.to_owned()),
                        }));
                    }
                    c.draft.perform(EditorAction::Insert(draft));
                }
            }
            Msg::IssuesOpen { project, number } => {
                self.enter_issues(project, number, cx);
            }
            Msg::IssuesBack | Msg::PageBack => {
                self.leave_page(cx);
            }
            Msg::SettingsMenuToggle => {
                self.composer_panel = None;
                self.project_picker = None;
                self.settings_menu_open = !self.settings_menu_open;
            }
            Msg::SettingsMenuClose => {
                self.settings_menu_open = false;
            }
            Msg::GitActivityOpen { project } => {
                self.enter_git_activity(project, cx);
            }
            Msg::GitActivitySelectProject(pid) => {
                self.git_activity.project = pid;
            }
            Msg::GitActivityFilter(filter) => {
                self.git_activity.filter = filter;
            }
            Msg::GitActivityQuery(query) => {
                self.git_activity.query = query;
            }
            Msg::GitActivityStartConversation { project_id, draft } => {
                if self.prev_rail_open {
                    self.git_rail.open = true;
                    self.prev_rail_open = false;
                }
                self.return_page = None;
                self.start_group_chat(Some(project_id), cx);
                if let Some(text) = draft
                    && let Page::Conversation(cid) = self.page
                    && let Some(c) = self.conversation_mut(cid)
                {
                    c.draft.perform(EditorAction::Insert(text));
                }
            }
            Msg::IssuesSelectProject(pid) => {
                self.issues.project = Some(pid);
                self.issues.selected = None;
            }
            Msg::IssuesFilter(filter) => {
                self.issues.filter = filter;
            }
            Msg::IssuesQuery(query) => {
                self.issues.query = query;
            }
            Msg::IssuesSelect(number) => {
                self.issues.selected = Some(number);
            }
            Msg::IssuesRefresh => {
                #[cfg(feature = "live")]
                self.spawn_git_issues_refresh(true, cx);
            }
            Msg::IssuesStartConversation(number) => {
                let proj = self
                    .issues
                    .project
                    .as_deref()
                    .and_then(|pid| self.projects.iter().find(|p| p.id == pid))
                    .cloned();
                let Some(proj) = proj else { return };
                let Some(repo_issues) = self.issues.repo_for_project(&proj) else { return };
                let Some(issue) = repo_issues.items.iter().find(|i| i.number == number).cloned() else { return };
                let slug = repo_issues.repo_slug.clone().or_else(|| proj.paths.first().and_then(|p| p.git_repo.clone()));
                let draft = crate::issues::format_issue_draft(&issue, slug.as_deref());
                if self.prev_rail_open {
                    self.git_rail.open = true;
                    self.prev_rail_open = false;
                }
                self.return_page = None;
                self.start_group_chat(Some(proj.id), cx);
                if let Page::Conversation(cid) = self.page
                    && let Some(c) = self.conversation_mut(cid)
                {
                    c.issue = Some(IssueInfo {
                        number: issue.number,
                        state: issue.state,
                        url: issue.url.clone(),
                        repo: slug.clone(),
                    });
                    #[cfg(feature = "live")]
                    if let Some(session) = c.session.as_mut() {
                        let _ = session.set_linked_issue(Some(tasuke_agent::LinkedIssue {
                            number: issue.number,
                            url: issue.url.clone(),
                            repo: slug.clone(),
                            state: Some(match issue.state {
                                crate::issues::IssueState::Open => "open",
                                crate::issues::IssueState::Closed => "closed",
                            }.to_owned()),
                        }));
                    }
                    c.draft.perform(EditorAction::Insert(draft));
                }
            }
            Msg::GitIssuesUpdated { repos, notice } => {
                self.issues.loading = false;
                self.issues.last_refresh = Some(Instant::now());
                self.issues.gh_notice = notice;
                for repo in repos {
                    self.issues.repos.insert(repo.root.clone(), repo);
                }
            }
            Msg::GitReposUpdated { repos, fingerprints } => {
                self.git_rail.refreshing = false;
                self.git_rail.last_local_refresh = Some(Instant::now());
                self.git_rail.fingerprints = fingerprints;
                for (root, mut snap) in repos {
                    if let Some(prev) = self.git_rail.repos.get(&root) {
                        snap.prs = prev.prs.clone();
                    }
                    snap.apply_pr_parents();
                    // Sync project path badges directly from fresh snapshot.
                    let primary_branch = snap.primary_worktree().and_then(|w| w.branch.clone());
                    let slug = snap.repo_slug.clone();
                    for p in &mut self.projects {
                        for path_item in &mut p.paths {
                            if path_item.path == root {
                                if let Some(br) = &primary_branch {
                                    path_item.git_branch = Some(br.clone());
                                }
                                if slug.is_some() {
                                    path_item.git_repo.clone_from(&slug);
                                }
                            }
                        }
                    }
                    self.git_rail.repos.insert(root, snap);
                }
            }
            Msg::GitRepoPrsUpdated { repo_prs, project_prs, conv_prs } => {
                self.git_rail.pr_refreshing = false;
                self.git_rail.last_pr_refresh = Some(Instant::now());
                let notify_enabled = self.git_rail.pr_baseline_ready;
                let mut transitions = Vec::new();
                for (root, details) in repo_prs {
                    if let Some(snap) = self.git_rail.repos.get_mut(&root) {
                        let mut next_prs = HashMap::new();
                        for pr in details {
                            next_prs.entry(pr.head_branch.clone()).or_insert(pr);
                        }
                        if notify_enabled {
                            let slug = snap.repo_slug.as_deref().unwrap_or("");
                            transitions.extend(crate::git::diff_pr_transitions(slug, &snap.prs, &next_prs));
                        }
                        snap.prs = next_prs;
                        snap.apply_pr_parents();
                    }
                }
                self.git_rail.pr_baseline_ready = true;
                #[cfg(feature = "live")]
                if !transitions.is_empty() && matches!(self.backend, Backend::Live(_)) {
                    crate::live::notify_pr_transitions(transitions);
                }
                for (pid, pr) in project_prs {
                    if let Some(p) = self.projects.iter_mut().find(|p| p.id == pid)
                        && let Some(first) = p.paths.first_mut()
                    {
                        let mut next = pr;
                        if next.url.is_none()
                            && let Some(prev) = &first.git_pr
                            && prev.number == next.number
                        {
                            next.url = prev.url.clone();
                        }
                        first.git_pr = Some(next);
                    }
                }
                for (cid, pr) in conv_prs {
                    if let Some(c) = self.conversation_mut(cid) {
                        let mut next = pr;
                        if next.url.is_none()
                            && let Some(prev) = &c.pr
                            && prev.number == next.number
                        {
                            next.url = prev.url.clone();
                        }
                        c.pr = Some(next);
                    }
                }
            }
            #[cfg(feature = "live")]
            Msg::DaemonEvent(ev) => crate::live::on_daemon_event(self, *ev, cx),
            Msg::DaemonConnected { thin_client } => {
                self.daemon_connected = true;
                self.daemon_thin_client = thin_client;
                self.voice.daemon_running = true;
            }
            Msg::DaemonDisconnected => {
                self.daemon_connected = false;
                self.daemon_thin_client = false;
                self.voice.daemon_running = false;
                self.voice.daemon_pid = None;
                self.voice.voice_state = "Idle".into();
                self.voice.wake_active = false;
                self.voice.active_tts.clear();
                self.voice.tts_testing = false;
                self.clear_daemon_turns(cx);
            }
            #[cfg(feature = "live")]
            Msg::LocalDaemonTurnStarted { conv_id, text, attachments, result } => match result {
                Ok(()) => {}
                Err(crate::live::LocalDaemonStartErr::Transport(_)) => {
                    self.daemon_connected = false;
                    self.daemon_thin_client = false;
                    let should_fallback = if let Some(c) = self.conversation_mut(conv_id) {
                        let was_waiting = c.local_daemon_turn;
                        if was_waiting {
                            c.daemon_running = false;
                            c.local_daemon_turn = false;
                        }
                        was_waiting
                    } else {
                        false
                    };
                    if should_fallback {
                        crate::live::start_in_process(self, conv_id, &text, &attachments, cx);
                    }
                }
                Err(crate::live::LocalDaemonStartErr::Rejected(msg)) => {
                    if let Some(c) = self.conversation_mut(conv_id) {
                        c.daemon_running = false;
                        c.local_daemon_turn = false;
                        c.turn_started = None;
                    }
                    self.apply(conv_id, vec![Event::Error { text: msg, retryable: true }], cx);
                }
            },
            Msg::Copy(text) => cx.set_clipboard_text(&text),
            Msg::CopyFile(path) => {
                cx.spawn(move || Msg::ClipboardPrepared(attachments::prepare_file_clipboard(&path).map(PreparedClip)));
            }
            Msg::CopyImage(path) => {
                cx.spawn(move || {
                    Msg::ClipboardPrepared(attachments::prepare_image_clipboard(&path).map(PreparedClip))
                });
            }
            Msg::ClipboardPrepared(res) => match res {
                Ok(clip) => cx.set_prepared_clipboard(clip.0),
                Err(e) => {
                    if let Page::Conversation(id) = self.page
                        && let Some(c) = self.conversation_mut(id)
                    {
                        c.draft_notice = Some(format!("Couldn't copy attachment: {e}"));
                    }
                }
            },
            Msg::Tick => {
                if let Some(build) = &mut self.build {
                    build.check_for_replacement();
                }
                if !self.fixed_clock {
                    self.clock = Clock::system();
                }
            }
            Msg::Hardware(hw) => {
                self.models.hardware = Some(*hw);
                if self.first_run == Some(FirstRun::Looking) {
                    self.first_run = Some(FirstRun::Recommend);
                }
            }
            Msg::BrowseModels(role) => {
                self.models.browse_role = role;
                self.models.show_origins = false;
                self.models.show_title_model_picker = false;
                self.models.expanded_model = None;
            }
            Msg::ShowHardware(show) => self.models.show_hardware = show,
            Msg::ShowOrigins(show) => self.models.show_origins = show,
            Msg::ShowTitleModelPicker(show) => self.models.show_title_model_picker = show,
            Msg::SetTitleModel(choice) => {
                #[cfg(feature = "live")]
                if let Backend::Live(env) = &self.backend
                    && let Err(e) = crate::live::save_title_model(env, choice.as_ref())
                {
                    self.models.problem = Some(e);
                    self.models.show_title_model_picker = false;
                    return;
                }
                self.models.title_model = choice;
                self.models.show_title_model_picker = false;
                self.models.problem = None;
            }
            Msg::ToggleModel(id) => {
                self.models.expanded_model = (self.models.expanded_model.as_ref() != Some(&id)).then_some(id);
            }
            Msg::ToggleCloudProvider(p) => {
                if !self.models.expanded_cloud_providers.remove(&p) {
                    self.models.expanded_cloud_providers.insert(p);
                }
            }
            Msg::HideOrigin(origin, hide) => {
                self.models.expanded_model = None;
                let list = &mut self.models.prefs.exclude_lineage;
                list.retain(|o| !o.eq_ignore_ascii_case(&origin));
                if hide {
                    list.push(origin);
                }
                #[cfg(feature = "live")]
                if let Backend::Live(env) = &self.backend {
                    crate::live::save_prefs(env, &self.models.prefs);
                }
            }
            Msg::CompareSort(column, ascending) => {
                if let Some(&c) = crate::compare::Column::ALL.get(column) {
                    // A new column sorts best first; the same one again flips.
                    let view = &mut self.models.compare;
                    view.ascending = if view.sort == c { ascending } else { c.ascending_first() };
                    view.sort = c;
                }
            }
            Msg::CompareSelect(key) => self.models.compare.selected = key,
            Msg::CompareFitsOnly(on) => self.models.compare.fits_only = on,
            Msg::CompareCloud(on) => self.models.compare.cloud = on,
            Msg::Measure(key) => self.measure(key, cx),
            Msg::Measuring(key, step) => {
                if let Some(t) = self.models.timing.as_mut().filter(|t| t.key == key) {
                    t.step = step;
                }
            }
            Msg::Measured(key, result) => {
                if self.models.timing.as_ref().is_some_and(|t| t.key == key) {
                    self.models.timing = None;
                }
                match result {
                    Ok(m) => self.models.speeds.record(&key, m),
                    Err(e) => self.models.timing_failed = Some((key, e)),
                }
            }
            Msg::Connect(p, then_use) => self.open_connect(p, then_use, cx),
            Msg::ConnectProvider(p) => {
                let best = self.models.best_cloud(p);
                if let Some(c) = self
                    .connect
                    .as_mut()
                    .filter(|c| !matches!(c.step, ConnectStep::Checking | ConnectStep::WaitingBrowser) && c.provider != p)
                {
                    c.provider = p;
                    c.key.clear();
                    c.step = ConnectStep::Editing { error: None };
                    // A model of the other provider was to be used: this one's best instead.
                    if c.then_use.is_some() {
                        c.then_use = best;
                    }
                }
                cx.focus("connect-key");
            }
            Msg::ConnectKey(k) => {
                if let Some(c) = self
                    .connect
                    .as_mut()
                    .filter(|c| !matches!(c.step, ConnectStep::Checking | ConnectStep::WaitingBrowser))
                {
                    c.key = k;
                    c.step = ConnectStep::Editing { error: None };
                }
            }
            Msg::ConnectCheck => {
                let Some(c) = self.connect.as_mut().filter(|c| matches!(c.step, ConnectStep::Editing { .. })) else {
                    return;
                };
                let p = c.provider;
                let Some(key) = ApiKey::new(&c.key) else {
                    c.step = ConnectStep::Editing { error: Some("Paste the key first.".into()) };
                    return;
                };
                c.step = ConnectStep::Checking;
                match &self.backend {
                    Backend::Fixture => cx.spawn(move || {
                        std::thread::sleep(Duration::from_millis(700));
                        Msg::ConnectChecked(p, fixture::check(p, &key))
                    }),
                    #[cfg(feature = "live")]
                    Backend::Live(_) => cx.spawn(move || Msg::ConnectChecked(p, crate::live::connect(p, &key))),
                }
            }
            Msg::ConnectChatGpt(force_consent) => {
                if self.connect.is_none() {
                    self.open_connect(CloudProvider::OpenAi, None, cx);
                }
                let Some(c) = self.connect.as_mut() else { return };
                if matches!(c.step, ConnectStep::Checking | ConnectStep::WaitingBrowser) {
                    return;
                }
                c.provider = CloudProvider::OpenAi;
                c.step = ConnectStep::WaitingBrowser;
                c.auth_url = None;
                let cancel = Arc::new(AtomicBool::new(false));
                c.oauth_cancel = Some(cancel.clone());
                match &self.backend {
                    Backend::Fixture => cx.spawn(move || {
                        std::thread::sleep(Duration::from_millis(600));
                        Msg::ConnectChatGptDone(Ok((
                            "alice@example.com".into(),
                            vec![
                                CloudModelInfo {
                                    id: "gpt-6.2-sol".into(),
                                    name: "GPT-6.2 Sol".into(),
                                    context: Some(272_000),
                                },
                                CloudModelInfo {
                                    id: "gpt-6.1-terra".into(),
                                    name: "GPT-6.1 Terra".into(),
                                    context: Some(272_000),
                                },
                            ],
                        )))
                    }),
                    #[cfg(feature = "live")]
                    Backend::Live(_) => {
                        let stream = self.stream.clone();
                        cx.spawn(move || {
                            Msg::ConnectChatGptDone(crate::live::connect_chatgpt(force_consent, cancel, stream))
                        });
                    }
                }
            }
            Msg::ConnectAuthUrl(url) => {
                if let Some(c) = self.connect.as_mut().filter(|c| c.step == ConnectStep::WaitingBrowser) {
                    c.auth_url = Some(url);
                }
            }
            Msg::ConnectChatGptDone(result) => {
                if let Some(c) = self.connect.as_mut() {
                    c.auth_url = None;
                }
                if let Ok((label, models)) = &result {
                    let existing_key_hint = match self.models.account(CloudProvider::OpenAi) {
                        Account::Connected { hint, .. } => Some(hint.clone()),
                        Account::Subscription { api_key_hint, .. } => api_key_hint.clone(),
                        _ => None,
                    };
                    self.models.set_account(
                        CloudProvider::OpenAi,
                        Account::Subscription {
                            label: label.clone(),
                            plan_usage: true,
                            api_key_hint: existing_key_hint,
                        },
                    );
                    self.models.openai_models = models.clone();
                    self.account_changed();
                }
                let Some(c) = self
                    .connect
                    .as_mut()
                    .filter(|c| c.provider == CloudProvider::OpenAi && c.step == ConnectStep::WaitingBrowser)
                else {
                    return;
                };
                c.oauth_cancel = None;
                match result {
                    Ok((_, models)) => {
                        let names: Vec<String> = models.iter().take(6).map(|m| m.name.clone()).collect();
                        let first = models
                            .first()
                            .map(|m| CloudModelRef { provider: CloudProvider::OpenAi, id: m.id.clone() });
                        // On first run nobody chose a model: one the plan has, if it
                        // doesn't have Sekka's favourite.
                        if self.first_run.is_some()
                            && let Some(r) = &c.then_use
                            && !models.iter().any(|m| m.id == r.id)
                        {
                            c.then_use = first.clone().or(c.then_use.take());
                        }
                        let pick = c.then_use.clone().or(first);
                        c.step = ConnectStep::Connected { models: names };
                        if let Some(r) = pick {
                            if c.then_use.is_some() {
                                self.use_cloud(r);
                                if self.first_run.is_some() {
                                    self.first_run = None;
                                    let id = self.new_conversation_id();
                                    self.page = Page::Conversation(id);
                                }
                            }
                        }
                    }
                    Err(e) => c.step = ConnectStep::Editing { error: Some(e) },
                }
            }
            Msg::ConnectGoogleAcp => {
                if self.connect.is_none() {
                    self.open_connect(CloudProvider::Google, None, cx);
                }
                let Some(c) = self.connect.as_mut() else { return };
                if matches!(c.step, ConnectStep::Checking | ConnectStep::WaitingBrowser) {
                    return;
                }
                c.provider = CloudProvider::Google;
                c.step = ConnectStep::WaitingBrowser;
                c.auth_url = None;
                let cancel = Arc::new(AtomicBool::new(false));
                c.oauth_cancel = Some(cancel.clone());
                match &self.backend {
                    Backend::Fixture => cx.spawn(move || {
                        std::thread::sleep(Duration::from_millis(400));
                        Msg::ConnectGoogleAcpDone(Ok((
                            "Antigravity ACP Server".into(),
                            vec![CloudModelInfo {
                                id: tasuke_models::acp::DEFAULT_MODEL_ID.into(),
                                name: "Antigravity Default".into(),
                                context: None,
                            }],
                        )))
                    }),
                    #[cfg(feature = "live")]
                    Backend::Live(_) => {
                        let stream = self.stream.clone();
                        cx.spawn(move || {
                            Msg::ConnectGoogleAcpDone(crate::live::connect_google_acp(cancel, stream))
                        });
                    }
                }
            }
            Msg::ConnectGoogleAcpDone(result) => {
                if let Some(c) = self.connect.as_mut() {
                    c.auth_url = None;
                }
                if let Ok((agent_name, models)) = &result {
                    self.models.set_account(
                        CloudProvider::Google,
                        Account::Acp {
                            agent_name: agent_name.clone(),
                            connected: true,
                            binary_missing: false,
                            error: None,
                            models: models.clone(),
                        },
                    );
                    self.models.google_models = models.clone();
                    self.account_changed();
                }
                let Some(c) = self
                    .connect
                    .as_mut()
                    .filter(|c| c.provider == CloudProvider::Google && c.step == ConnectStep::WaitingBrowser)
                else {
                    return;
                };
                c.oauth_cancel = None;
                match result {
                    Ok((_, models)) => {
                        let names: Vec<String> = models.iter().take(6).map(|m| m.name.clone()).collect();
                        c.step = ConnectStep::Connected { models: names };
                        // What was to be used, or if it was only Antigravity's own choice
                        // (its models weren't known yet), the first it lists now.
                        if let Some(r) = c.then_use.as_mut() {
                            if let Some(first) = models.first()
                                && !models.iter().any(|m| m.id == r.id)
                            {
                                r.id = first.id.clone();
                            }
                            let r = r.clone();
                            self.use_cloud(r);
                            if self.first_run.is_some() {
                                self.first_run = None;
                                let id = self.new_conversation_id();
                                self.page = Page::Conversation(id);
                            }
                        }
                    }
                    Err(e) => c.step = ConnectStep::Editing { error: Some(e) },
                }
            }
            Msg::ConnectClaudeCli => {
                if self.connect.is_none() {
                    self.open_connect(CloudProvider::Anthropic, None, cx);
                }
                let Some(c) = self.connect.as_mut() else { return };
                if matches!(c.step, ConnectStep::Checking | ConnectStep::WaitingBrowser) {
                    return;
                }
                c.provider = CloudProvider::Anthropic;
                c.step = ConnectStep::WaitingBrowser;
                c.auth_url = None;
                let cancel = Arc::new(AtomicBool::new(false));
                c.oauth_cancel = Some(cancel.clone());
                match &self.backend {
                    Backend::Fixture => cx.spawn(move || {
                        std::thread::sleep(Duration::from_millis(400));
                        Msg::ConnectClaudeCliDone(Ok((
                            "Claude Max · alice@example.com".into(),
                            vec![
                                CloudModelInfo {
                                    id: "claude-opus-5-5".into(),
                                    name: "Claude Opus 5.5".into(),
                                    context: Some(1_000_000),
                                },
                                CloudModelInfo {
                                    id: "claude-sonnet-5-5".into(),
                                    name: "Claude Sonnet 5.5".into(),
                                    context: Some(1_000_000),
                                },
                                CloudModelInfo {
                                    id: "claude-haiku-5-5".into(),
                                    name: "Claude Haiku 5.5".into(),
                                    context: Some(1_000_000),
                                },
                            ],
                        )))
                    }),
                    #[cfg(feature = "live")]
                    Backend::Live(_) => {
                        let stream = self.stream.clone();
                        cx.spawn(move || {
                            Msg::ConnectClaudeCliDone(crate::live::connect_claude_cli(cancel, stream))
                        });
                    }
                }
            }
            Msg::ConnectClaudeCliDone(result) => {
                if let Some(c) = self.connect.as_mut() {
                    c.auth_url = None;
                }
                if let Ok((label, models)) = &result {
                    let existing_key_hint = match self.models.account(CloudProvider::Anthropic) {
                        Account::Connected { hint, .. } => Some(hint.clone()),
                        Account::ClaudeCli { api_key_hint, .. } => api_key_hint.clone(),
                        _ => None,
                    };
                    self.models.set_account(
                        CloudProvider::Anthropic,
                        Account::ClaudeCli {
                            label: label.clone(),
                            connected: true,
                            binary_missing: false,
                            error: None,
                            api_key_hint: existing_key_hint,
                            models: models.clone(),
                        },
                    );
                    self.models.anthropic_models = models.clone();
                    self.account_changed();
                }
                let Some(c) = self
                    .connect
                    .as_mut()
                    .filter(|c| c.provider == CloudProvider::Anthropic && c.step == ConnectStep::WaitingBrowser)
                else {
                    return;
                };
                c.oauth_cancel = None;
                match result {
                    Ok((_, models)) => {
                        let names: Vec<String> = models.iter().take(6).map(|m| m.name.clone()).collect();
                        let first = models
                            .first()
                            .map(|m| CloudModelRef { provider: CloudProvider::Anthropic, id: m.id.clone() });
                        if self.first_run.is_some()
                            && let Some(r) = &c.then_use
                            && !models.is_empty()
                            && !models.iter().any(|m| m.id == r.id)
                        {
                            c.then_use = first.clone().or(c.then_use.take());
                        }
                        c.step = ConnectStep::Connected { models: names };
                        if let Some(r) = c.then_use.clone() {
                            self.use_cloud(r);
                            if self.first_run.is_some() {
                                self.first_run = None;
                                let id = self.new_conversation_id();
                                self.page = Page::Conversation(id);
                            }
                        }
                    }
                    Err(e) => c.step = ConnectStep::Editing { error: Some(e) },
                }
            }
            Msg::ConnectChecked(p, result) => {
                let hint = self.connect.as_ref().filter(|c| c.provider == p).and_then(|c| ApiKey::new(&c.key));
                if result.is_ok() {
                    // Kept in the keyring even if the sheet was closed meanwhile.
                    let hint = hint.map_or_else(|| "kept in the keyring".to_owned(), |k| k.hint());
                    if p == CloudProvider::OpenAi {
                        self.voice.openai_api_key_ready = true;
                        if self.voice.notice_is_error {
                            self.voice.notice = None;
                            self.voice.notice_is_error = false;
                        }
                    }
                    // If OpenAI is already connected via ChatGPT subscription, keep that
                    // subscription active for GPT chat models while recording the API key
                    // (which enables OpenAI Speech /v1/audio/speech).
                    if p == CloudProvider::OpenAi
                        && let Account::Subscription { label, plan_usage, .. } =
                            self.models.account(CloudProvider::OpenAi).clone()
                    {
                        self.models.set_account(
                            p,
                            Account::Subscription { label, plan_usage, api_key_hint: Some(hint) },
                        );
                    } else if p == CloudProvider::Anthropic
                        && let Account::ClaudeCli {
                            label,
                            connected,
                            binary_missing,
                            error,
                            models,
                            ..
                        } = self.models.account(CloudProvider::Anthropic).clone()
                    {
                        self.models.set_account(
                            p,
                            Account::ClaudeCli {
                                label,
                                connected,
                                binary_missing,
                                error,
                                api_key_hint: Some(hint),
                                models,
                            },
                        );
                    } else {
                        self.models.set_account(p, Account::Connected { hint, from_env: false });
                    }
                    self.account_changed();
                }
                let Some(c) = self.connect.as_mut().filter(|c| c.provider == p && c.step == ConnectStep::Checking)
                else {
                    return;
                };
                match result {
                    Ok(models) => {
                        c.key.clear();
                        c.step = ConnectStep::Connected { models };
                        if let Some(r) = c.then_use.clone() {
                            self.use_cloud(r);
                            if self.first_run.is_some() {
                                self.first_run = None;
                                let id = self.new_conversation_id();
                                self.page = Page::Conversation(id);
                            }
                        }
                    }
                    Err(e) => c.step = ConnectStep::Editing { error: Some(e) },
                }
            }
            Msg::ConnectClose => {
                if let Some(c) = self.connect.take() {
                    if let Some(cancel) = c.oauth_cancel {
                        cancel.store(true, Ordering::SeqCst);
                    }
                    cx.close_window(c.sheet);
                    if matches!(self.page, Page::Conversation(_)) {
                        cx.focus("composer");
                    }
                }
            }
            Msg::Disconnect(p) => {
                // On a ChatGPT or Claude Code subscription with a separate API key, signing
                // out of the subscription keeps the API key intact as a fallback.
                let prev = self.models.account(p).clone();
                match prev {
                    Account::Subscription { api_key_hint: Some(hint), .. } if p == CloudProvider::OpenAi => {
                        self.models.set_account(p, Account::Connected { hint, from_env: false });
                        self.models.openai_models.clear();
                    }
                    Account::ClaudeCli { api_key_hint: Some(hint), .. } if p == CloudProvider::Anthropic => {
                        self.models.set_account(p, Account::Connected { hint, from_env: false });
                        self.models.anthropic_models.clear();
                    }
                    _ => {
                        self.models.set_account(p, Account::Absent);
                        if p == CloudProvider::OpenAi {
                            self.models.openai_models.clear();
                            self.voice.openai_api_key_ready = false;
                        } else if p == CloudProvider::Google {
                            self.models.google_models.clear();
                        } else if p == CloudProvider::Anthropic {
                            self.models.anthropic_models.clear();
                        }
                    }
                }
                self.account_changed();
                #[cfg(feature = "live")]
                if let Backend::Live(_) = &self.backend {
                    cx.spawn(move || Msg::Accounts(crate::live::disconnect(p)));
                }
            }
            Msg::RemoveApiKey(p) => {
                let prev = self.models.account(p).clone();
                match prev {
                    Account::Subscription { label, plan_usage, .. } => {
                        self.models.set_account(p, Account::Subscription { label, plan_usage, api_key_hint: None });
                    }
                    Account::ClaudeCli { label, connected, binary_missing, error, models, .. } => {
                        self.models.set_account(
                            p,
                            Account::ClaudeCli {
                                label,
                                connected,
                                binary_missing,
                                error,
                                api_key_hint: None,
                                models,
                            },
                        );
                    }
                    _ => {
                        self.models.set_account(p, Account::Absent);
                    }
                }
                if p == CloudProvider::OpenAi {
                    self.voice.openai_api_key_ready = false;
                }
                self.account_changed();
                #[cfg(feature = "live")]
                if let Backend::Live(_) = &self.backend {
                    cx.spawn(move || Msg::Accounts(crate::live::remove_api_key(p)));
                }
            }
            Msg::Accounts(list) => {
                let openai_connected =
                    list.iter().any(|(p, a)| *p == CloudProvider::OpenAi && a.connected());
                self.voice.openai_api_key_ready =
                    list.iter().any(|(p, a)| *p == CloudProvider::OpenAi && a.has_api_key());
                let mut google_models_update: Option<Vec<CloudModelInfo>> = None;
                let mut anthropic_models_update: Option<Vec<CloudModelInfo>> = None;
                for (p, a) in list {
                    if p == CloudProvider::Google {
                        google_models_update = match &a {
                            Account::Acp { connected: true, models, .. } => Some(models.clone()),
                            _ => Some(Vec::new()),
                        };
                    } else if p == CloudProvider::Anthropic {
                        anthropic_models_update = match &a {
                            Account::ClaudeCli { connected: true, models, .. } => Some(models.clone()),
                            _ => Some(Vec::new()),
                        };
                    }
                    self.models.set_account(p, a);
                }
                if let Some(models) = google_models_update {
                    self.models.google_models = models;
                    if let Some(r) = self.models.cloud.clone()
                        && r.provider == CloudProvider::Google
                    {
                        self.chip.name = self.models.cloud_name(&r);
                    }
                }
                if let Some(models) = anthropic_models_update {
                    self.models.anthropic_models = models;
                    if let Some(r) = self.models.cloud.clone()
                        && r.provider == CloudProvider::Anthropic
                    {
                        self.chip.name = self.models.cloud_name(&r);
                    }
                }
                self.account_changed();
                #[cfg(feature = "live")]
                if openai_connected && self.models.openai_models.is_empty() && matches!(self.backend, Backend::Live(_))
                {
                    cx.spawn(|| Msg::OpenAiModels(crate::live::openai_models()));
                }
                let _ = openai_connected;
            }
            Msg::OpenAiModels(models) => {
                self.models.openai_models = models;
                if let Some(r) = self.models.cloud.clone()
                    && r.provider == CloudProvider::OpenAi
                {
                    self.chip.name = self.models.cloud_name(&r);
                }
            }
            Msg::UseCloud(r) => {
                if self.models.account(r.provider).connected() {
                    self.use_cloud(r);
                } else {
                    self.open_connect(r.provider, Some(r), cx);
                }
            }
            Msg::Download(id) => self.start_download(id, cx),
            Msg::Pause => {
                if let Some(d) = &mut self.models.download {
                    d.progress.paused = true;
                    #[cfg(feature = "live")]
                    if let Some(h) = &d.handle {
                        h.pause();
                    }
                }
            }
            Msg::Resume => {
                if let Some(d) = &mut self.models.download {
                    d.progress.paused = false;
                    #[cfg(feature = "live")]
                    if let Some(h) = &d.handle {
                        h.resume();
                    }
                    if d.simulated {
                        cx.after(Duration::from_millis(250), Msg::DownloadTick);
                    }
                }
            }
            Msg::CancelDownload => {
                if let Some(d) = self.models.download.take() {
                    #[cfg(feature = "live")]
                    if let Some(h) = &d.handle {
                        h.cancel();
                    }
                    let p = d.progress;
                    if p.done > Bytes::ZERO {
                        self.models.installs.insert(d.id, Install::Partial { have: p.done, total: p.total });
                    }
                    if self.first_run == Some(FirstRun::Downloading) {
                        self.first_run = Some(FirstRun::Recommend);
                    }
                }
            }
            Msg::DownloadTick => {
                let Some(d) = self.models.download.as_mut().filter(|d| d.simulated) else { return };
                if d.progress.paused {
                    return;
                }
                let p = &mut d.progress;
                p.checking = false;
                // A steady connection, a little uneven.
                let wobble = 1.0 + 0.06 * ((p.done.0 / (37 << 20)) % 5) as f64 / 4.0;
                let rate = 38.6 * 1024.0 * 1024.0 * wobble;
                p.rate = Some(rate);
                p.done = Bytes((p.done.0 + (rate / 4.0) as u64).min(p.total.0));
                if p.done >= p.total {
                    let id = d.id.clone();
                    self.download_finished(&id);
                } else {
                    cx.after(Duration::from_millis(250), Msg::DownloadTick);
                }
            }
            Msg::Downloaded(id, news) => {
                let Some(d) = self.models.download.as_mut().filter(|d| d.id == id) else { return };
                match news {
                    DownloadNews::Progress { done, total, rate } => {
                        d.progress.done = done;
                        d.progress.total = total;
                        d.progress.rate = (rate > 0.0).then_some(rate);
                        d.progress.checking = false;
                    }
                    DownloadNews::Checking => d.progress.checking = true,
                    DownloadNews::Paused => d.progress.paused = true,
                    DownloadNews::Resumed => d.progress.paused = false,
                    DownloadNews::Finished => self.download_finished(&id),
                    DownloadNews::Failed(why) => {
                        let p = self.models.download.take().map(|d| d.progress);
                        if let Some(p) = p.filter(|p| p.done > Bytes::ZERO) {
                            self.models.installs.insert(id, Install::Partial { have: p.done, total: p.total });
                        }
                        self.models.problem = Some(format!("The download stopped: {why}"));
                        if self.first_run == Some(FirstRun::Downloading) {
                            self.first_run = Some(FirstRun::Recommend);
                        }
                    }
                    DownloadNews::Cancelled => {
                        self.models.download = None;
                    }
                }
            }
            Msg::Use(id) => self.use_model(id),
            Msg::Remove(id) => match &self.backend {
                Backend::Fixture => {
                    self.models.installs.insert(id.clone(), Install::Absent);
                    if self.models.peer_host.is_none() && self.models.in_use.as_ref() == Some(&id) {
                        self.models.in_use = None;
                        self.chip.state = ModelState::Missing;
                    }
                }
                #[cfg(feature = "live")]
                Backend::Live(env) => {
                    let store = env.store();
                    let target = id.clone();
                    cx.spawn(move || Msg::Removed(target.clone(), store.remove(&target).map_err(|e| e.to_string())));
                }
            },
            Msg::Removed(id, result) => match result {
                Ok(()) => {
                    self.models.installs.insert(id.clone(), Install::Absent);
                    if self.models.peer_host.is_none() && self.models.in_use.as_ref() == Some(&id) {
                        self.models.in_use = None;
                        self.chip.state = ModelState::Missing;
                    }
                }
                Err(e) => self.models.problem = Some(format!("It couldn't be removed: {e}")),
            },
            Msg::Fold(name) => {
                if !self.folds.remove(name) {
                    self.folds.insert(name);
                }
            }
            Msg::ToolsCloud(p) => self.tools_cloud = p,
            Msg::ToggleModelNotes(id) => {
                if !self.expanded_model_notes.remove(&id) {
                    self.expanded_model_notes.insert(id);
                }
            }
            Msg::Memory(act) => self.memory_act(act, cx),
            Msg::Prompt(act) => self.prompt_act(act),
            Msg::Forget(id) => {
                let Some(at) = self.notes.iter().position(|n| n.id == id) else { return };
                if matches!(&self.looking.edit, Some(crate::memory::Edit::Note { id: open, .. }) if *open == id) {
                    self.looking.edit = None;
                }
                #[cfg(feature = "live")]
                if let Backend::Live(env) = &self.backend
                    && let Err(e) = crate::live::forget(env, &id)
                {
                    (self.memory_notice, self.memory_undo) = (Some(Err(e)), None);
                    return;
                }
                let note = self.notes.remove(at);
                self.say("Forgot the note.", Some(MemoryUndo::Note(note)));
                self.look_at_backups(cx);
            }
            Msg::MemoryUndo => {
                if let Some(undo) = self.memory_undo.take() {
                    self.undo_memory(undo, cx);
                }
            }
            Msg::MemorySearch(q) => {
                self.memory_search = q;
            }
            Msg::MemoryScopeFilter(scope) => {
                self.memory_scope_filter = scope;
            }
            Msg::MemoryDraft(text) => {
                self.memory_draft = text;
            }
            Msg::MemoryDraftProject(proj) => {
                self.memory_draft_project = proj;
            }
            Msg::MemoryAdd => {
                let text = self.memory_draft.trim().to_owned();
                if text.is_empty() {
                    return;
                }
                self.memory_draft.clear();
                let target_project = self.memory_draft_project.clone();
                match &self.backend {
                    Backend::Fixture => {
                        let id = format!("m{}", self.notes.len() + 1);
                        let now = self.now();
                        let global = target_project.is_none();
                        let projects = target_project.into_iter().collect();
                        self.notes.push(Note {
                            id,
                            text,
                            created: now,
                            category: "general".into(),
                            tags: Vec::new(),
                            pinned: false,
                            global,
                            projects,
                            sessions: Vec::new(),
                        });
                        self.look_at_backups(cx);
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(env) => {
                        crate::live::remember_note(env, &text, target_project.as_deref());
                        self.reload_notes(cx);
                    }
                }
            }
            Msg::ProjectOpenNew => {
                self.project_editor_open = true;
                self.project_editing_id = None;
                self.project_draft_name.clear();
                self.project_draft_folders.clear();
                self.project_draft_desc.clear();
                self.project_notice = None;
                cx.focus("project-name");
            }
            Msg::ProjectEdit(id) => {
                if let Some(p) = self.projects.iter().find(|p| p.id == id).cloned() {
                    self.project_editor_open = true;
                    self.project_editing_id = Some(p.id);
                    self.project_draft_name = p.name;
                    self.project_draft_folders = p.paths;
                    self.project_draft_desc = p.description;
                    self.project_notice = None;
                    cx.focus("project-name");
                }
            }
            Msg::ProjectCancelEdit => {
                self.project_editor_open = false;
                self.project_editing_id = None;
                self.project_draft_name.clear();
                self.project_draft_folders.clear();
                self.project_draft_desc.clear();
            }
            Msg::ProjectDraftName(v) => self.project_draft_name = v,
            Msg::ProjectDraftDesc(v) => self.project_draft_desc = v,
            Msg::ProjectDraftRemoveFolder(idx) => {
                if idx < self.project_draft_folders.len() {
                    self.project_draft_folders.remove(idx);
                }
            }
            Msg::ProjectDraftMakePrimary(idx) => {
                if idx > 0 && idx < self.project_draft_folders.len() {
                    let item = self.project_draft_folders.remove(idx);
                    self.project_draft_folders.insert(0, item);
                }
            }
            Msg::ProjectPickFolders(target) => {
                if self.project_picking {
                    return;
                }
                match &self.backend {
                    Backend::Fixture => {
                        if matches!(target, PickFolderTarget::Draft) {
                            self.project_notice = None;
                        }
                        let sample = ProjectPathItem {
                            path: "/home/alice/work/wow-quest-pilot".into(),
                            exists: true,
                            git_branch: Some("main".into()),
                            git_repo: None,
                            git_pr: None,
                        };
                        self.handle(Msg::ProjectFoldersPicked(target, Ok(vec![sample])), cx);
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(_) => {
                        self.project_picking = true;
                        self.project_notice = None;
                        let initial = match &target {
                            PickFolderTarget::Draft => self
                                .project_draft_folders
                                .last()
                                .and_then(|p| std::path::Path::new(&p.path).parent().map(PathBuf::from)),
                            PickFolderTarget::Project(pid) => self
                                .projects
                                .iter()
                                .find(|p| p.id == *pid)
                                .and_then(|p| p.paths.last())
                                .and_then(|p| std::path::Path::new(&p.path).parent().map(PathBuf::from)),
                        };
                        let title = match &target {
                            PickFolderTarget::Draft => "Choose project folder".to_owned(),
                            PickFolderTarget::Project(pid) => {
                                let label = self
                                    .projects
                                    .iter()
                                    .find(|p| p.id == *pid)
                                    .map(|p| p.name.as_str())
                                    .unwrap_or(pid);
                                format!("Add folder to {label}")
                            }
                        };
                        cx.spawn(move || {
                            let res = crate::live::pick_folders_with_hako(initial, &title, "Choose folder");
                            Msg::ProjectFoldersPicked(target, res)
                        });
                    }
                }
            }
            Msg::ProjectFoldersPicked(target, res) => {
                self.project_picking = false;
                let picked = match res {
                    Ok(v) if v.is_empty() => return,
                    Ok(v) => v,
                    Err(e) => {
                        self.project_notice = Some(e);
                        return;
                    }
                };
                match target {
                    PickFolderTarget::Draft => {
                        self.project_editor_open = true;
                        if self.project_draft_name.trim().is_empty()
                            && let Some(first) = picked.first()
                            && let Some(stem) = std::path::Path::new(&first.path)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .filter(|s| !s.is_empty())
                        {
                            self.project_draft_name = prettify_folder_name(stem);
                        }
                        for item in picked {
                            if !self.project_draft_folders.iter().any(|p| p.path == item.path) {
                                self.project_draft_folders.push(item);
                            }
                        }
                        cx.focus("project-name");
                    }
                    PickFolderTarget::Project(pid) => {
                        match &self.backend {
                            Backend::Fixture => {
                                if let Some(p) = self.projects.iter_mut().find(|p| p.id == pid) {
                                    for item in picked {
                                        if !p.paths.iter().any(|x| x.path == item.path) {
                                            p.paths.push(item);
                                        }
                                    }
                                    self.project_notice = Some(format!("Added folder to @{pid}."));
                                }
                            }
                            #[cfg(feature = "live")]
                            Backend::Live(env) => {
                                let paths: Vec<PathBuf> = picked.iter().map(|i| PathBuf::from(&i.path)).collect();
                                match crate::live::add_project_folders(env, &pid, &paths) {
                                    Ok(()) => {
                                        self.project_notice = Some(format!(
                                            "Added {} folder{} to @{pid}.",
                                            paths.len(),
                                            if paths.len() == 1 { "" } else { "s" }
                                        ));
                                        self.reload_notes(cx);
                                    }
                                    Err(e) => self.project_notice = Some(format!("Couldn't add folder: {e}")),
                                }
                            }
                        }
                    }
                }
            }
            Msg::ProjectCreate => {
                let name = self.project_draft_name.trim().to_owned();
                let desc = self.project_draft_desc.trim().to_owned();
                let edit_id = self.project_editing_id.clone().unwrap_or_default();
                let folders = self.project_draft_folders.clone();
                if name.is_empty() {
                    self.project_notice = Some("Give the project a name first.".into());
                    return;
                }
                let raw_paths: Vec<String> = folders.iter().map(|p| p.path.clone()).collect();
                let saved_id: Result<String, String> = match &self.backend {
                    Backend::Fixture => {
                        let slug_res = if !edit_id.is_empty() {
                            Ok(edit_id.clone())
                        } else {
                            let slug = name
                                .to_ascii_lowercase()
                                .chars()
                                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                                .collect::<String>()
                                .split('-')
                                .filter(|s| !s.is_empty())
                                .collect::<Vec<_>>()
                                .join("-");
                            if slug.is_empty() {
                                Err("Project name must contain letters or numbers.".to_owned())
                            } else if self.projects.iter().any(|p| p.id == slug) {
                                Err(format!(
                                    "Project @{slug} already exists. Choose a different name or edit @{slug}."
                                ))
                            } else {
                                Ok(slug)
                            }
                        };
                        slug_res.map(|id| {
                            let bumped = self.now().max(self.max_project_recency() + 1);
                            self.projects.retain(|p| p.id != id);
                            self.projects.push(ProjectItem {
                                id: id.clone(),
                                name: name.clone(),
                                paths: folders,
                                description: desc,
                                last_used: bumped,
                            });
                            id
                        })
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(env) => crate::live::save_project(env, &edit_id, &name, &raw_paths, &desc),
                };
                match saved_id {
                    Ok(id) => {
                        self.project_editor_open = false;
                        self.project_editing_id = None;
                        self.project_draft_name.clear();
                        self.project_draft_folders.clear();
                        self.project_draft_desc.clear();
                        self.project_notice = Some(format!("Saved project @{id}."));
                        self.reload_notes(cx);
                    }
                    Err(e) => {
                        // Keep the editor and draft fields intact so the user can fix the name or retry.
                        self.project_notice = Some(format!("Couldn't save project: {e}"));
                    }
                }
            }
            Msg::ProjectRemoveFolder(pid, path) => match &self.backend {
                Backend::Fixture => {
                    if let Some(p) = self.projects.iter_mut().find(|p| p.id == pid) {
                        p.paths.retain(|x| x.path != path);
                    }
                }
                #[cfg(feature = "live")]
                Backend::Live(env) => match crate::live::remove_project_folder(env, &pid, &path) {
                    Ok(()) => {
                        self.reload_notes(cx);
                    }
                    Err(e) => self.project_notice = Some(format!("Couldn't remove folder: {e}")),
                },
            },
            Msg::ProjectOpenInHako(path) => match &self.backend {
                Backend::Fixture => {
                    self.project_notice = Some(format!("Opened {path} in Hako."));
                }
                #[cfg(feature = "live")]
                Backend::Live(_) => {
                    if let Err(e) = crate::live::open_in_hako(&path) {
                        self.project_notice = Some(e);
                    }
                }
            },
            Msg::ProjectDelete(id) => {
                self.project_pending_delete = Some(id);
            }
            Msg::ProjectDeleteCancel => {
                self.project_pending_delete = None;
            }
            Msg::ProjectDeleteConfirm(id) => {
                self.project_pending_delete = None;
                self.project_picker = None;
                #[cfg(feature = "live")]
                if let Backend::Live(env) = &self.backend
                    && let Err(e) = crate::live::delete_project(env, &id)
                {
                    self.project_notice = Some(format!("Couldn't remove @{id}: {e}"));
                    return;
                }
                self.projects.retain(|p| p.id != id);
                self.set_group_collapsed(id.clone(), false);
                let affected_convs: Vec<ConvId> = self
                    .conversations
                    .iter()
                    .filter(|c| c.project.as_deref() == Some(id.as_str()))
                    .map(|c| c.id)
                    .collect();
                for cid in affected_convs {
                    if let Some(c) = self.conversation_mut(cid) {
                        c.project = None;
                    }
                    #[cfg(feature = "live")]
                    if matches!(self.backend, Backend::Live(_)) {
                        crate::live::set_conversation_project(self, cid, None);
                    }
                }
                if self.last_project.as_deref() == Some(id.as_str()) {
                    self.last_project = None;
                    self.last_project_rev += 1;
                    #[cfg(feature = "live")]
                    if let Backend::Live(env) = &self.backend {
                        crate::live::save_last_project(env, None);
                    }
                }
                if self.memory_scope_filter.as_deref() == Some(id.as_str()) {
                    self.memory_scope_filter = None;
                }
                if self.memory_draft_project.as_deref() == Some(id.as_str()) {
                    self.memory_draft_project = None;
                }
                self.project_notice = Some(format!("Removed project @{id}."));
                self.reload_notes(cx);
            }
            Msg::ToggleProjectGroup(key) => {
                let collapsed = self.collapsed_projects.contains(&key);
                self.set_group_collapsed(key, !collapsed);
            }
            Msg::NewUnassignedConversation => self.start_group_chat(None, cx),
            Msg::NewProjectConversation(project_id) => self.start_group_chat(Some(project_id), cx),
            Msg::SetConversationProject(conv_id, project_id) => {
                if let Some(pid) = project_id.as_deref() {
                    self.record_last_project(pid);
                }
                let set_rev = self.last_project_rev;
                if let Some(c) = self.conversation_mut(conv_id) {
                    c.project = project_id.clone();
                    c.project_set_rev = Some(set_rev);
                }
                if self.page == Page::Conversation(conv_id) {
                    self.reveal_group(conv_id);
                }
                #[cfg(feature = "live")]
                if let Backend::Live(_) = &self.backend {
                    crate::live::set_conversation_project(self, conv_id, project_id);
                }
            }
            Msg::ProjectPickerOpen(target) => {
                if let ProjectPickerTarget::Conversation(cid) = target
                    && self.conversation(cid).is_some_and(Conversation::is_remote)
                {
                    return;
                }
                if self.project_picker.as_ref().is_some_and(|p| p.target == target) {
                    self.project_picker = None;
                } else {
                    let mut picker = ProjectPickerState { target, query: String::new(), hovered: None, highlighted: 0 };
                    // In a project already: Return goes to the one used
                    // before it, rather than to none.
                    if let ProjectPickerTarget::Conversation(id) = target
                        && let Some(now) = self.conversation(id).and_then(|c| c.project.clone())
                    {
                        let choices = self.picker_choices(&picker);
                        let other = choices.iter().position(|(_, p)| p.as_ref().is_some_and(|p| *p != now));
                        let same = choices.iter().position(|(_, p)| p.as_ref() == Some(&now));
                        picker.highlighted = other.or(same).unwrap_or(0);
                    }
                    self.project_picker = Some(picker);
                    cx.focus("project-picker-search");
                }
            }
            Msg::ProjectPickerQuery(q) => {
                let Some(mut picker) = self.project_picker.clone() else { return };
                picker.query = q;
                picker.hovered = None;
                let q_lo = picker.query.trim().to_ascii_lowercase();
                let exact_special = matches!(
                    q_lo.as_str(),
                    "none" | "no project" | "clear" | "detach" | "global" | "all" | "all memories" | "global only"
                );
                let choices = self.picker_choices(&picker);
                picker.highlighted = if !q_lo.is_empty() && !exact_special {
                    choices.iter().position(|(k, _)| !k.starts_with("__")).unwrap_or(0)
                } else {
                    0
                };
                self.project_picker = Some(picker);
            }
            Msg::ProjectPickerHover(row) => {
                if let Some(picker) = &mut self.project_picker {
                    picker.hovered = row;
                }
            }
            Msg::ProjectPickerMove(delta) => {
                let Some(picker) = self.project_picker.clone() else { return };
                let count = self.picker_choices(&picker).len();
                if count == 0 {
                    return;
                }
                if let Some(p) = &mut self.project_picker {
                    let cur = p.highlighted.min(count - 1) as isize;
                    let next = (cur + delta as isize).rem_euclid(count as isize) as usize;
                    p.highlighted = next;
                    p.hovered = None;
                }
            }
            Msg::ProjectPickerClose => {
                self.project_picker = None;
            }
            Msg::ProjectPickerSelect(choice) => {
                let Some(picker) = self.project_picker.take() else { return };
                match picker.target {
                    ProjectPickerTarget::Conversation(conv_id) => {
                        self.handle(Msg::SetConversationProject(conv_id, choice), cx);
                    }
                    ProjectPickerTarget::MemoryDraft => {
                        if let Some(pid) = choice.as_deref() {
                            self.touch_project(pid);
                        }
                        self.memory_draft_project = choice;
                    }
                    ProjectPickerTarget::MemoryEdit => {
                        if let Some(crate::memory::Edit::Note { global, projects, .. }) = &mut self.looking.edit {
                            *global = choice.is_none();
                            *projects = choice.into_iter().collect();
                        }
                    }
                    ProjectPickerTarget::MemoryFilter => {
                        // Filtering memories is read-only and should not bump project recency.
                        self.memory_scope_filter = choice;
                    }
                }
            }
            Msg::ProjectPickerSubmit => {
                let Some(picker) = self.project_picker.clone() else { return };
                let choices = self.picker_choices(&picker);
                let selected = choices
                    .get(picker.highlighted)
                    .or_else(|| choices.first())
                    .map(|(_, v)| v.clone());
                if let Some(choice) = selected {
                    self.handle(Msg::ProjectPickerSelect(choice), cx);
                }
            }
            Msg::ProjectListFilter(q) => {
                self.project_filter = q;
            }
            Msg::T3ImportOpen => {
                self.project_editor_open = false;
                self.project_notice = None;
                let source = self
                    .import_sources()
                    .into_iter()
                    .next()
                    .unwrap_or(ImportSourceChoice::T3Code);
                self.t3_import = T3ImportState {
                    open: true,
                    loading: true,
                    running: false,
                    source,
                    error: None,
                    threads: T3ImportThreads::ActiveOnly,
                    ..T3ImportState::default()
                };
                self.load_import_preview(source, false, cx);
            }
            Msg::T3ImportSetSource(source) => {
                if self.t3_import.running || self.t3_import.source == source {
                    return;
                }
                self.t3_import.source = source;
                self.t3_import.loading = true;
                self.t3_import.error = None;
                self.t3_import.include_scratch = false;
                self.t3_import.include_t3code_sessions = false;
                self.load_import_preview(source, false, cx);
            }
            Msg::T3ImportToggleIncludeT3Code(on) => {
                if self.t3_import.running || self.t3_import.include_t3code_sessions == on {
                    return;
                }
                self.t3_import.include_t3code_sessions = on;
                self.t3_import.loading = true;
                self.t3_import.error = None;
                let source = self.t3_import.source;
                self.load_import_preview(source, on, cx);
            }
            Msg::T3ImportLoaded(res) => {
                self.t3_import.loading = false;
                match res {
                    Ok(preview) => {
                        if preview.source != self.t3_import.source {
                            return;
                        }
                        self.t3_import.error = None;
                        self.t3_import.db_path = preview.db_path;
                        self.t3_import.projects = preview.projects;
                        self.t3_import.scratch_active_threads = preview.scratch_active_threads;
                        self.t3_import.scratch_settled_threads = preview.scratch_settled_threads;
                        self.t3_import.scratch_already_imported = preview.scratch_already_imported;
                        self.t3_import.skipped_t3code_overlap = preview.skipped_t3code_overlap;
                        self.t3_import.skipped_native_tasuke = preview.skipped_native_tasuke;
                    }
                    Err(e) => {
                        self.t3_import.error = Some(e);
                    }
                }
            }
            Msg::T3ImportToggleProject(ext_id) => {
                if let Some(p) = self.t3_import.projects.iter_mut().find(|p| p.external_id == ext_id) {
                    p.selected = !p.selected;
                }
            }
            Msg::T3ImportSelectAll(on) => {
                for p in &mut self.t3_import.projects {
                    p.selected = on;
                }
            }
            Msg::T3ImportSetThreads(scope) => {
                self.t3_import.threads = scope;
            }
            Msg::T3ImportToggleScratch(on) => {
                self.t3_import.include_scratch = on;
            }
            Msg::T3ImportCancel => {
                if !self.t3_import.running {
                    self.t3_import.open = false;
                    self.t3_import.error = None;
                }
            }
            Msg::T3ImportRun => {
                if self.t3_import.running || self.t3_import.loading {
                    return;
                }
                let selected_ids: Vec<String> = self
                    .t3_import
                    .projects
                    .iter()
                    .filter(|p| p.selected)
                    .map(|p| p.external_id.clone())
                    .collect();
                let include_scratch =
                    self.t3_import.include_scratch && self.t3_import.threads != T3ImportThreads::None;
                if selected_ids.is_empty() && !include_scratch {
                    self.t3_import.error = Some("Select at least one project or scratch threads to import.".into());
                    return;
                }
                self.t3_import.running = true;
                self.t3_import.error = None;
                let source = self.t3_import.source;
                let include_t3code = self.t3_import.include_t3code_sessions;
                let threads = self.t3_import.threads;
                match &self.backend {
                    Backend::Fixture => {
                        let mut added_projects = 0usize;
                        let mut added_convs = 0usize;
                        let selected_projects: Vec<T3ImportProject> = self
                            .t3_import
                            .projects
                            .iter()
                            .filter(|p| p.selected)
                            .cloned()
                            .collect();
                        for p in &selected_projects {
                            if !self.projects.iter().any(|existing| existing.id == p.slug) {
                                let bumped = self.now().max(self.max_project_recency() + 1);
                                self.projects.push(ProjectItem {
                                    id: p.slug.clone(),
                                    name: p.name.clone(),
                                    paths: vec![ProjectPathItem {
                                        path: p.primary_path.clone(),
                                        exists: true,
                                        git_branch: Some("main".into()),
                                        git_repo: None,
                                        git_pr: None,
                                    }],
                                    description: String::new(),
                                    last_used: bumped,
                                });
                                added_projects += 1;
                            }
                            let count = match threads {
                                T3ImportThreads::None => 0,
                                T3ImportThreads::ActiveOnly => p.active_threads,
                                T3ImportThreads::All => p.active_threads + p.settled_threads,
                            };
                            for i in 0..count {
                                let cid = self.add_conversation(
                                    self.now(),
                                    true,
                                    PermissionMode::Manual,
                                    false,
                                    false,
                                    false,
                                );
                                if let Some(c) = self.conversation_mut(cid) {
                                    c.title = format!("{} thread {}", p.name, i + 1);
                                    c.title_manual = true;
                                    c.project = Some(p.slug.clone());
                                    c.completed = i >= p.active_threads;
                                }
                                added_convs += 1;
                            }
                        }
                        if include_scratch {
                            let scratch_active = self.t3_import.scratch_active_threads;
                            let count = match threads {
                                T3ImportThreads::None => 0,
                                T3ImportThreads::ActiveOnly => scratch_active,
                                T3ImportThreads::All => scratch_active + self.t3_import.scratch_settled_threads,
                            };
                            for i in 0..count {
                                let cid = self.add_conversation(
                                    self.now(),
                                    true,
                                    PermissionMode::Manual,
                                    false,
                                    false,
                                    false,
                                );
                                if let Some(c) = self.conversation_mut(cid) {
                                    c.title = format!("Scratch thread {}", i + 1);
                                    c.title_manual = true;
                                    c.completed = i >= scratch_active;
                                }
                                added_convs += 1;
                            }
                        }
                        let msg = format!(
                            "Imported from {}: {added_projects} new project(s), {added_convs} conversation(s).",
                            source.label()
                        );
                        self.handle(Msg::T3ImportDone(Ok(msg)), cx);
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(env) => {
                        let data = env.data.clone();
                        cx.spawn(move || {
                            Msg::T3ImportDone(crate::live::run_import(
                                source,
                                &data,
                                selected_ids,
                                include_scratch,
                                include_t3code,
                                threads,
                            ))
                        });
                    }
                }
            }
            Msg::T3ImportDone(res) => {
                self.t3_import.running = false;
                match res {
                    Ok(summary) => {
                        self.t3_import.open = false;
                        self.t3_import.error = None;
                        self.project_notice = Some(summary);
                        #[cfg(feature = "live")]
                        if let Backend::Live(env) = &self.backend {
                            let data = env.data.clone();
                            cx.spawn(move || Msg::Loaded(Box::new(crate::live::reload_data(&data))));
                        }
                    }
                    Err(e) => {
                        self.t3_import.error = Some(e);
                    }
                }
            }
            Msg::MemoryDropTable(name) => {
                let Some(at) = self.tables.iter().position(|t| t.name == name) else { return };
                let snapshot = match &self.backend {
                    Backend::Fixture => Ok(String::new()),
                    #[cfg(feature = "live")]
                    Backend::Live(env) => crate::live::drop_table(env, &name),
                };
                match snapshot {
                    Ok(snapshot) => {
                        let table = self.tables.remove(at);
                        self.reload_notes(cx);
                        self.page = Page::Memory;
                        self.say(format!("Deleted the table {name}."), Some(MemoryUndo::Table { table, snapshot }));
                    }
                    Err(e) => (self.memory_notice, self.memory_undo) = (Some(Err(e)), None),
                }
            }
            Msg::VoiceTrigger(idx) => {
                self.voice.trigger = idx.min(2);
                self.save_voice();
                #[cfg(feature = "live")]
                if matches!(self.backend, Backend::Live(_)) {
                    cx.spawn(|| Msg::VoiceStatusPolled(Box::new(crate::live::poll_voice())));
                }
            }
            Msg::VoiceWakePhrases(s) => {
                self.voice.wake_phrases = s;
            }
            Msg::VoiceSilence(idx) => {
                self.voice.silence_index = idx.min(2);
                self.save_voice();
            }
            Msg::VoiceBargeIn(on) => {
                self.voice.barge_in = on;
                self.save_voice();
            }
            Msg::VoiceChimeStyle(idx) => {
                self.voice.chime_style = idx.min(2);
                self.save_voice();
                if self.voice.chime_style > 0 && self.voice.daemon_running {
                    #[cfg(feature = "live")]
                    if matches!(self.backend, Backend::Live(_)) {
                        cx.spawn(|| Msg::VoiceActionDone(crate::live::voice_chime(true)));
                    }
                }
            }
            Msg::VoiceChimeVolume(idx) => {
                self.voice.chime_volume_index = idx.min(2);
                self.save_voice();
                if self.voice.chime_style > 0 && self.voice.daemon_running {
                    #[cfg(feature = "live")]
                    if matches!(self.backend, Backend::Live(_)) {
                        cx.spawn(|| Msg::VoiceActionDone(crate::live::voice_chime(true)));
                    }
                }
            }
            Msg::VoiceTestChime(is_start) => {
                if !self.voice.daemon_running {
                    self.set_voice_notice("Turn voice on to hear the chimes.", true, false);
                    return;
                }
                self.save_voice();
                match &self.backend {
                    Backend::Fixture => {
                        let which = if is_start { "start" } else { "stop" };
                        self.set_voice_notice(format!("Played {which} listening chime."), false, false);
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(_) => {
                        cx.spawn(move || Msg::VoiceActionDone(crate::live::voice_chime(is_start)));
                    }
                }
            }
            Msg::VoiceCaptureScreen(full) => {
                self.voice.capture_screen = full;
                self.save_voice();
            }
            Msg::VoiceTtsBackend(idx) => {
                self.voice.tts_backend = idx.min(8);
                self.voice.notice = None;
                self.voice.notice_is_error = false;
                self.voice.notice_in_speech = false;
                self.voice.tts_error = None;
                self.voice.dismissed_tts_error = None;
                self.voice.tts_testing = false;
                self.save_voice();
                #[cfg(feature = "live")]
                if matches!(self.backend, Backend::Live(_)) {
                    cx.spawn(|| Msg::VoiceStatusPolled(Box::new(crate::live::poll_voice())));
                }
            }
            Msg::VoiceKokoroSpeaker(name) => {
                self.voice.kokoro_voice = name;
                self.save_voice();
            }
            Msg::VoicePocketSpeaker(name) => {
                self.voice.pocket_voice = name;
                self.save_voice();
            }
            Msg::VoicePhononSpeaker(name) => {
                self.voice.phonon_voice = name;
                self.save_voice();
            }
            Msg::VoiceQwen3Speaker(name) => {
                self.voice.qwen3_voice = name;
                self.save_voice();
            }
            Msg::VoiceChatterboxSpeaker(name) => {
                self.voice.chatterbox_voice = name;
                self.save_voice();
            }
            Msg::VoiceOpenAiSpeaker(name) => {
                self.voice.openai_voice = name;
                self.save_voice();
            }
            Msg::VoiceConnectOpenAiKey => {
                self.open_connect(CloudProvider::OpenAi, None, cx);
            }
            Msg::VoiceSpeed(idx) => {
                self.voice.speed_index = idx.min(3);
                self.save_voice();
            }
            Msg::VoiceTestText(text) => {
                self.voice.test_text = text;
            }
            Msg::VoiceSaveConfig => {
                let has_phrase = self.voice.wake_phrases.split(',').any(|p| !p.trim().is_empty());
                if !has_phrase {
                    self.set_voice_notice("It needs at least one wake word.", true, false);
                    return;
                }
                self.voice.wake_phrases_saved = self.voice.wake_phrases.clone();
                self.save_voice();
                if !self.voice.notice_is_error {
                    self.set_voice_notice("Saved voice settings.", false, false);
                }
            }
            Msg::VoiceSpeakTest => {
                if !self.voice.daemon_running {
                    self.set_voice_notice("Turn voice on to hear it.", true, true);
                    return;
                }
                if self.voice.tts_backend == 8 {
                    self.set_voice_notice("Choose a voice to hear it.", true, true);
                    return;
                }
                let text = self.voice.test_text.trim().to_owned();
                if text.is_empty() {
                    return;
                }
                self.save_voice();
                self.voice.notice_in_speech = true;
                match &self.backend {
                    Backend::Fixture => {
                        if self.voice.tts_backend == 6
                            && !self.voice.openai_api_key_ready
                            && !self.models.account(CloudProvider::OpenAi).has_api_key()
                            && !self.voice.openai_custom_url
                        {
                            self.set_voice_notice(
                                "OpenAI Speech requires an OpenAI Platform API key (ChatGPT subscription sign-in \
                                 covers chat models only).",
                                true,
                                true,
                            );
                        } else {
                            let voice = match self.voice.tts_backend {
                                2 => crate::ui::voice::voice_display_name("pocket", &self.voice.pocket_voice),
                                3 => crate::ui::voice::voice_display_name("phonon", &self.voice.phonon_voice),
                                4 => crate::ui::voice::voice_display_name("qwen3", &self.voice.qwen3_voice),
                                5 => crate::ui::voice::voice_display_name("chatterbox", &self.voice.chatterbox_voice),
                                6 => crate::ui::voice::voice_display_name("openai_speech", &self.voice.openai_voice),
                                7 => "system speech".to_owned(),
                                _ => crate::ui::voice::voice_display_name("kokoro", &self.voice.kokoro_voice),
                            };
                            self.set_voice_notice(format!("Previewing with {voice}."), false, true);
                        }
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(env) => {
                        let paths = env.paths.clone();
                        self.voice.tts_testing = true;
                        let msg = match self.voice.tts_backend {
                            4 => "Loading Qwen3-TTS on GPU and speaking sample…",
                            5 => "Loading Chatterbox Turbo on GPU and speaking sample…",
                            _ => "Speaking sample…",
                        };
                        self.set_voice_notice(msg, false, true);
                        cx.spawn(move || Msg::VoiceSpeakDone(crate::live::voice_speak(&paths, &text)));
                    }
                }
            }
            Msg::VoiceStartDaemon => match &self.backend {
                Backend::Fixture => {
                    self.voice.daemon_running = true;
                    self.set_voice_notice("Voice is on.", false, false);
                }
                #[cfg(feature = "live")]
                Backend::Live(_) => {
                    self.set_voice_notice("Turning voice on…", false, false);
                    cx.spawn(|| Msg::VoiceActionDone(crate::live::start_daemon()));
                }
            },
            Msg::VoiceStopDaemon => match &self.backend {
                Backend::Fixture => {
                    self.handle(Msg::DaemonDisconnected, cx);
                    self.set_voice_notice("Voice is off.", false, false);
                }
                #[cfg(feature = "live")]
                Backend::Live(_) => {
                    self.set_voice_notice("Turning voice off…", false, false);
                    cx.spawn(|| Msg::VoiceActionDone(crate::live::stop_daemon()));
                }
            },
            Msg::VoiceLaunchHud => match &self.backend {
                Backend::Fixture => {
                    self.voice.hud_running = true;
                    self.set_voice_notice("The overlay is on. It shows when you speak, and when something needs you.", false, false);
                }
                #[cfg(feature = "live")]
                Backend::Live(_) => {
                    cx.spawn(|| Msg::VoiceActionDone(crate::live::launch_hud()));
                }
            },
            Msg::VoiceCloseHud => match &self.backend {
                Backend::Fixture => {
                    self.voice.hud_running = false;
                    self.set_voice_notice("The overlay is off.", false, false);
                }
                #[cfg(feature = "live")]
                Backend::Live(_) => {
                    cx.spawn(|| Msg::VoiceActionDone(crate::live::close_hud()));
                }
            },
            Msg::VoicePollNow => match &self.backend {
                Backend::Fixture => {
                    self.set_voice_notice("Looked again at which voices are installed.", false, true);
                }
                #[cfg(feature = "live")]
                Backend::Live(_) => {
                    cx.spawn(|| Msg::VoiceStatusPolled(Box::new(crate::live::poll_voice())));
                }
            },
            Msg::VoicePushToTalk => match &self.backend {
                Backend::Fixture => {
                    self.voice.voice_state =
                        if self.voice.voice_state == "Listening" { "Idle".into() } else { "Listening".into() };
                }
                #[cfg(feature = "live")]
                Backend::Live(_) => {
                    cx.spawn(|| Msg::VoiceActionDone(crate::live::voice_toggle()));
                }
            },
            Msg::VoiceTalk(id) => {
                let listening = self.voice.voice_state == "Listening";
                match &self.backend {
                    Backend::Fixture => {
                        self.voice.voice_session =
                            self.conversation(id).filter(|c| !c.is_empty()).map(|c| format!("conv-{}", c.id.0));
                        self.voice.voice_state = if listening { "Idle".into() } else { "Listening".into() };
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(_) => {
                        let session = self
                            .conversation(id)
                            .and_then(|c| c.session.as_ref())
                            .map(|s| s.id().as_str().to_owned());
                        // Where the words go is settled before anyone speaks.
                        let moves = !listening && self.voice.voice_session != session;
                        if moves {
                            self.voice.voice_session.clone_from(&session);
                        }
                        cx.spawn(move || {
                            let there = if moves { crate::live::set_voice_session(session).map(drop) } else { Ok(()) };
                            Msg::VoiceActionDone(there.and_then(|()| crate::live::voice_toggle()))
                        });
                    }
                }
            }
            Msg::VoiceInterrupt => match &self.backend {
                Backend::Fixture => {
                    self.voice.voice_state = "Idle".into();
                }
                #[cfg(feature = "live")]
                Backend::Live(_) => {
                    cx.spawn(|| Msg::VoiceActionDone(crate::live::voice_interrupt()));
                }
            },
            Msg::VoiceTestVision => match &self.backend {
                Backend::Fixture => {
                    self.voice.last_vision = Some("World of Warcraft · 1024×576 · 24 ms".into());
                }
                #[cfg(feature = "live")]
                Backend::Live(_) => {
                    let full_screen = self.voice.capture_screen;
                    self.voice.notice = Some("Looking at the screen…".into());
                    self.voice.notice_is_error = false;
                    self.voice.notice_in_speech = false;
                    cx.spawn(move || Msg::VoiceActionDone(crate::live::test_vision(full_screen)));
                }
            },
            Msg::VoicePinConversation(id) => {
                if let Some(pid) = self.conversation(id).and_then(|c| c.project.clone()) {
                    self.record_last_project(&pid);
                }
                match &self.backend {
                    Backend::Fixture => {
                        if self.conversation(id).is_some_and(|c| !c.is_empty()) {
                            self.voice.voice_session = Some(format!("conv-{}", id.0));
                            self.voice.notice = Some("What you say next continues this conversation.".into());
                            self.voice.notice_is_error = false;
                            self.voice.notice_in_speech = false;
                        }
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(_) => {
                        let Some(sid) = self
                            .conversation(id)
                            .and_then(|c| c.session.as_ref())
                            .map(|s| s.id().as_str().to_owned())
                        else {
                            return;
                        };
                        self.voice.voice_session = Some(sid.clone());
                        cx.spawn(move || Msg::VoiceActionDone(crate::live::set_voice_session(Some(sid))));
                    }
                }
            }
            Msg::VoiceNewSession => match &self.backend {
                Backend::Fixture => {
                    self.voice.voice_session = None;
                    self.voice.notice = Some("What you say next starts a new conversation.".into());
                    self.voice.notice_is_error = false;
                    self.voice.notice_in_speech = false;
                }
                #[cfg(feature = "live")]
                Backend::Live(_) => {
                    self.voice.voice_session = None;
                    cx.spawn(|| Msg::VoiceActionDone(crate::live::set_voice_session(None)));
                }
            },
            Msg::VoiceStatusPolled(st) => {
                // Only `Msg::DaemonDisconnected` (real subscription EOF) clears
                // in-flight daemon turns so a transient status-poll timeout never
                // marks an active voice turn Cancelled.
                self.voice.apply_status(*st);
            }
            Msg::VoiceActionDone(res) => {
                match res {
                    Ok(msg) => {
                        self.voice.notice = Some(msg);
                        self.voice.notice_is_error = false;
                    }
                    Err(err) => {
                        self.voice.notice = Some(err);
                        self.voice.notice_is_error = true;
                    }
                }
                self.voice.notice_in_speech = false;
                #[cfg(feature = "live")]
                if matches!(self.backend, Backend::Live(_)) {
                    cx.spawn(|| Msg::VoiceStatusPolled(Box::new(crate::live::poll_voice())));
                }
            }
            Msg::VoiceSpeakDone(res) => {
                self.voice.tts_testing = false;
                match res {
                    Ok(msg) => {
                        self.voice.notice = Some(msg);
                        self.voice.notice_is_error = false;
                    }
                    Err(err) => {
                        self.voice.notice = Some(err);
                        self.voice.notice_is_error = true;
                    }
                }
                self.voice.notice_in_speech = true;
                #[cfg(feature = "live")]
                if matches!(self.backend, Backend::Live(_)) {
                    cx.spawn(|| Msg::VoiceStatusPolled(Box::new(crate::live::poll_voice())));
                }
            }
            Msg::VoiceDismissNotice => {
                self.voice.notice = None;
                self.voice.notice_is_error = false;
                self.voice.notice_in_speech = false;
            }
            Msg::VoiceDismissTtsError => {
                self.voice.dismissed_tts_error = self.voice.tts_error.take();
            }
            Msg::VoiceRecordShortcut(action) => {
                self.voice.recording_shortcut = Some(action);
                self.voice.shortcut_conflict = None;
                cx.focus("voice-shortcut-recorder");
            }
            Msg::VoiceShortcutRecordCancel => {
                self.voice.recording_shortcut = None;
                self.voice.shortcut_conflict = None;
            }
            Msg::VoiceShortcutRecorded(chord) => {
                let Some(action) = self.voice.recording_shortcut.take() else { return };
                self.assign_voice_shortcut(action, chord, false);
            }
            Msg::VoiceShortcutUseDefault(action) => {
                self.voice.recording_shortcut = None;
                if let Some(chord) = crate::shortcuts::Chord::parse(action.default_chord()) {
                    self.assign_voice_shortcut(action, chord, false);
                }
            }
            Msg::VoiceShortcutConfirmReplace => {
                let Some(conflict) = self.voice.shortcut_conflict.take() else { return };
                if let Some(chord) = crate::shortcuts::Chord::parse(&conflict.chord) {
                    self.assign_voice_shortcut(conflict.action, chord, true);
                }
            }
            Msg::VoiceShortcutClear(action) => {
                self.voice.recording_shortcut = None;
                self.voice.shortcut_conflict = None;
                match &self.backend {
                    Backend::Fixture => {
                        self.voice.shortcuts.set_for_action(action, None);
                        self.set_voice_notice(format!("Cleared {} shortcut.", action.label()), false, false);
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(_) => match crate::shortcuts::save(action, None) {
                        Ok(shortcuts) => {
                            self.voice.shortcuts = shortcuts;
                            self.set_voice_notice(
                                format!(
                                    "Cleared {} shortcut (synced with Settings ▸ Keyboard ▸ Shortcuts).",
                                    action.label()
                                ),
                                false,
                                false,
                            );
                        }
                        Err(e) => self.set_voice_notice(e, true, false),
                    },
                }
            }
            Msg::VoiceOpenKeyboardSettings => match &self.backend {
                Backend::Fixture => {
                    self.set_voice_notice("Opened Settings, at Keyboard.", false, false);
                }
                #[cfg(feature = "live")]
                Backend::Live(_) => match crate::shortcuts::open_keyboard_settings() {
                    Ok(msg) => self.set_voice_notice(msg, false, false),
                    Err(e) => self.set_voice_notice(e, true, false),
                },
            },
            Msg::ToolsSetDefaultAutoApprove(on) => {
                let mode = if on { PermissionMode::Auto } else { PermissionMode::Manual };
                self.tools_panel.act_default = true;
                self.tools_panel.permission_mode_default = mode;
                self.tools_panel.auto_approve_default = on;
                self.tools_panel.notice = Some(if on {
                    "Auto permissions enabled for new conversations and push-to-talk turns (existing chats keep their own switches)."
                        .into()
                } else {
                    "Manual approve set for new conversations and push-to-talk turns.".into()
                });
                self.save_tools();
            }
            Msg::ToolsSetDefaultPermissionMode(mode) => {
                self.tools_panel.act_default = true;
                self.tools_panel.permission_mode_default = mode;
                self.tools_panel.auto_approve_default = mode != PermissionMode::Manual;
                self.tools_panel.notice = Some(match mode {
                    PermissionMode::Manual => {
                        "Manual approve set for new conversations and push-to-talk turns (existing chats keep their own switches)."
                            .into()
                    }
                    PermissionMode::Auto => {
                        "Auto permissions enabled for new conversations and push-to-talk turns (existing chats keep their own switches)."
                            .into()
                    }
                    PermissionMode::Bypass => {
                        "Bypass permissions enabled for new conversations and push-to-talk turns (passive wake-word and admin password prompts still apply)."
                            .into()
                    }
                });
                self.save_tools();
            }
            Msg::ToolsSetDefaultClipboard(on) => {
                self.tools_panel.clipboard_default = on;
                self.tools_panel.notice = Some(if on {
                    "Clipboard access enabled by default for new conversations and voice turns.".into()
                } else {
                    "Clipboard access disabled by default for new conversations and voice turns.".into()
                });
                self.save_tools();
            }
            Msg::ToolsToggleGeneric(id, on) => {
                self.tools_panel.config.generic.set(id, on);
                self.tools_panel.notice = None;
                self.save_tools();
            }
            Msg::ToolsToggleOpenAi(id, on) => {
                self.tools_panel.config.openai.set(id, on);
                self.tools_panel.notice = None;
                self.save_tools();
            }
            Msg::ToolsToggleAnthropic(id, on) => {
                self.tools_panel.config.anthropic.set(id, on);
                self.tools_panel.notice = None;
                self.save_tools();
            }
            Msg::ToolsOpenAiSearchSize(sz) => {
                self.tools_panel.config.openai.web_search_context_size = sz.to_owned();
                self.save_tools();
            }
            Msg::ToolsOpenAiMemory(mem) => {
                self.tools_panel.config.openai.code_interpreter_memory = mem.to_owned();
                self.save_tools();
            }
            Msg::ToolsOpenAiImageQuality(q) => {
                self.tools_panel.config.openai.image_generation_quality = q.to_owned();
                self.save_tools();
            }
            Msg::ToolsOpenAiImageSize(sz) => {
                self.tools_panel.config.openai.image_generation_size = sz.to_owned();
                self.save_tools();
            }
            Msg::ToolsAnthropicToolSearchMode(mode) => {
                self.tools_panel.config.anthropic.tool_search_mode = mode.to_owned();
                self.save_tools();
            }
            Msg::ToolsField(field, val) => match field {
                ToolsField::OpenAiAllowedDomains => self.tools_panel.openai_allowed_domains = val,
                ToolsField::OpenAiVectorStores => self.tools_panel.openai_vector_stores = val,
                ToolsField::AnthropicAllowedDomains => self.tools_panel.anthropic_allowed_domains = val,
                ToolsField::AnthropicBlockedDomains => self.tools_panel.anthropic_blocked_domains = val,
                ToolsField::AnthropicMaxUses => self.tools_panel.anthropic_max_uses = val,
                ToolsField::OpenAiMcpLabel => self.tools_panel.openai_mcp_label = val,
                ToolsField::OpenAiMcpUrl => self.tools_panel.openai_mcp_url = val,
                ToolsField::OpenAiMcpToken => self.tools_panel.openai_mcp_token = val,
                ToolsField::OpenAiMcpAllowed => self.tools_panel.openai_mcp_allowed = val,
                ToolsField::AnthropicMcpLabel => self.tools_panel.anthropic_mcp_label = val,
                ToolsField::AnthropicMcpUrl => self.tools_panel.anthropic_mcp_url = val,
                ToolsField::AnthropicMcpToken => self.tools_panel.anthropic_mcp_token = val,
                ToolsField::AnthropicMcpAllowed => self.tools_panel.anthropic_mcp_allowed = val,
            },
            Msg::ToolsOpenAiMcpAutoApprove(on) => {
                self.tools_panel.openai_mcp_auto_approve = on;
            }
            Msg::ToolsApplyOptions => {
                self.tools_panel.config.openai.web_search_allowed_domains =
                    parse_csv_list(&self.tools_panel.openai_allowed_domains);
                self.tools_panel.config.openai.file_search_vector_store_ids =
                    parse_csv_list(&self.tools_panel.openai_vector_stores);
                self.tools_panel.config.anthropic.web_allowed_domains =
                    parse_csv_list(&self.tools_panel.anthropic_allowed_domains);
                self.tools_panel.config.anthropic.web_blocked_domains =
                    parse_csv_list(&self.tools_panel.anthropic_blocked_domains);
                let max_raw = self.tools_panel.anthropic_max_uses.trim();
                if max_raw.is_empty() {
                    self.tools_panel.config.anthropic.web_max_uses = None;
                } else if let Ok(n) = max_raw.parse::<u32>()
                    && n > 0
                {
                    self.tools_panel.config.anthropic.web_max_uses = Some(n.min(50));
                } else {
                    self.tools_panel.notice = Some("Anthropic max web uses must be a positive number (1–50).".into());
                    return;
                }
                self.tools_panel.sync_text_fields();
                self.tools_panel.notice = Some("Saved tool options to config.toml.".into());
                self.save_tools();
            }
            Msg::ToolsAddMcp(provider) => {
                let (label, url, token, allowed, approval) = match provider {
                    CloudProvider::OpenAi => (
                        self.tools_panel.openai_mcp_label.trim().to_owned(),
                        self.tools_panel.openai_mcp_url.trim().to_owned(),
                        self.tools_panel.openai_mcp_token.trim().to_owned(),
                        parse_csv_list(&self.tools_panel.openai_mcp_allowed),
                        if self.tools_panel.openai_mcp_auto_approve { "never" } else { "always" }.to_owned(),
                    ),
                    CloudProvider::Anthropic => (
                        self.tools_panel.anthropic_mcp_label.trim().to_owned(),
                        self.tools_panel.anthropic_mcp_url.trim().to_owned(),
                        self.tools_panel.anthropic_mcp_token.trim().to_owned(),
                        parse_csv_list(&self.tools_panel.anthropic_mcp_allowed),
                        "always".to_owned(),
                    ),
                    CloudProvider::Google => return,
                };
                if label.is_empty() || url.is_empty() {
                    let who = if provider == CloudProvider::OpenAi { "OpenAI" } else { "Anthropic" };
                    let noun = if provider == CloudProvider::OpenAi { "server label" } else { "server name" };
                    self.tools_panel.notice = Some(format!("Enter both a {noun} and URL to add an {who} MCP server."));
                    return;
                }
                if matches!(self.backend, Backend::Fixture) {
                    let token_in_keyring = !token.is_empty();
                    self.finish_add_mcp(provider, label, url, approval, allowed, token_in_keyring);
                } else {
                    self.tools_panel.notice = Some(format!("Saving MCP server {label:?}…"));
                    cx.spawn(move || {
                        let result = if !token.is_empty() {
                            tasuke_models::secrets::store_mcp_token(provider, &label, &token)
                                .map(|()| true)
                                .map_err(|e| {
                                    format!("Couldn't store MCP token in your keyring ({e}); server not added.")
                                })
                        } else {
                            let _ = tasuke_models::secrets::clear_mcp_token(provider, &label);
                            Ok(false)
                        };
                        Msg::ToolsMcpSaved { provider, label, url, approval, allowed, result }
                    });
                }
            }
            Msg::ToolsMcpSaved { provider, label, url, approval, allowed, result } => match result {
                Ok(token_in_keyring) => {
                    self.finish_add_mcp(provider, label, url, approval, allowed, token_in_keyring);
                }
                Err(e) => {
                    self.tools_panel.notice = Some(e);
                }
            },
            Msg::ToolsRemoveMcp(provider, label) => {
                match provider {
                    CloudProvider::OpenAi => self.tools_panel.config.openai.mcp_servers.retain(|s| s.label != label),
                    CloudProvider::Anthropic => {
                        self.tools_panel.config.anthropic.mcp_servers.retain(|s| s.label != label)
                    }
                    CloudProvider::Google => {}
                }
                if !matches!(self.backend, Backend::Fixture) {
                    let lbl = label.clone();
                    let _ = std::thread::Builder::new().name("tasuke-keyring-clear".into()).spawn(move || {
                        let _ = tasuke_models::secrets::clear_mcp_token(provider, &lbl);
                    });
                }
                self.tools_panel.notice = Some(format!("Removed MCP server {label:?}."));
                self.save_tools();
            }
            Msg::ToolsRequestReset => {
                self.tools_panel.confirm_reset = true;
            }
            Msg::ToolsCancelReset => {
                self.tools_panel.confirm_reset = false;
            }
            Msg::ToolsConfirmReset => {
                self.tools_panel.config.reset_defaults_keeping_mcp();
                self.tools_panel.auto_approve_default = false;
                self.tools_panel.permission_mode_default = PermissionMode::Manual;
                self.tools_panel.chat_defaults = None;
                self.tools_panel.confirm_reset = false;
                self.tools_panel.sync_text_fields();
                #[cfg(feature = "live")]
                if let Backend::Live(env) = &self.backend {
                    let _ = crate::live::save_chat_permissions(env, None);
                }
                self.tools_panel.notice =
                    Some("Restored default tool settings (your remote MCP servers were kept).".into());
                self.save_tools();
            }
            Msg::ToolsResetChatDefaults => {
                let result: Result<(), String> = match &self.backend {
                    Backend::Fixture => Ok(()),
                    #[cfg(feature = "live")]
                    Backend::Live(env) => crate::live::save_chat_permissions(env, None),
                };
                match result {
                    Ok(()) => {
                        self.tools_panel.chat_defaults = None;
                        self.tools_panel.chat_default_error = None;
                        self.tools_panel.notice =
                            Some("New window chats will follow the default permissions below until you change them in a chat.".into());
                    }
                    Err(e) => {
                        self.tools_panel.chat_default_error = Some(e.clone());
                        self.tools_panel.notice = Some(e);
                    }
                }
            }
            Msg::MachinesRefresh => {
                self.machines.notice = None;
                match &self.backend {
                    Backend::Fixture => {
                        self.machines.last_checked = Some(self.now());
                        self.machines.notice = Some("Checked machines.".into());
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(_) => self.refresh_machines_if_live(cx),
                }
            }
            Msg::UsageTab(tab) => {
                self.usage_panel.tab = tab;
            }
            Msg::UsageRange(range) => {
                if self.usage_panel.range != range {
                    self.usage_panel.range = range;
                    self.usage_panel.selected_bucket = None;
                    self.usage_panel.show_all_sessions = false;
                    self.refresh_usage_if_live(cx, None);
                }
            }
            Msg::UsageMachine(machine) => {
                if self.usage_panel.machine != machine {
                    self.usage_panel.machine = machine;
                    self.usage_panel.report = None;
                    self.usage_panel.remote_limits = None;
                    self.usage_panel.probe_outcomes.clear();
                    self.usage_panel.probe_notice = None;
                    self.usage_panel.error = None;
                    self.usage_panel.selected_model = None;
                    self.usage_panel.selected_bucket = None;
                    self.usage_panel.show_all_sessions = false;
                    self.refresh_usage_if_live(cx, Some(false));
                }
            }
            Msg::UsageChartMode(mode) => {
                self.usage_panel.chart_mode = mode;
            }
            Msg::UsageSelectModel(model) => {
                if self.usage_panel.selected_model == model {
                    self.usage_panel.selected_model = None;
                } else {
                    self.usage_panel.selected_model = model;
                }
                self.usage_panel.show_all_sessions = false;
            }
            Msg::UsageSelectBucket(idx) => {
                if self.usage_panel.selected_bucket == idx {
                    self.usage_panel.selected_bucket = None;
                } else {
                    self.usage_panel.selected_bucket = idx;
                }
            }
            Msg::UsageToggleSessions => {
                self.usage_panel.show_all_sessions = !self.usage_panel.show_all_sessions;
            }
            Msg::UsageOpenSession(session_id) => {
                if let Some(machine) = self.usage_panel.machine.clone() {
                    self.handle(Msg::OpenRemoteSession { machine, session_id }, cx);
                } else if let Some(conv_id) = self.local_conv_for_session(&session_id) {
                    self.handle(Msg::Show(Page::Conversation(conv_id)), cx);
                }
            }
            Msg::UsageRefresh => {
                self.usage_panel.error = None;
                self.usage_panel.probe_notice = None;
                match &self.backend {
                    Backend::Fixture => {
                        self.usage_panel.last_refreshed = Some(self.now());
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(_) => self.refresh_usage_if_live(cx, Some(true)),
                }
            }
            Msg::UsageLoaded(res) => {
                self.usage_panel.loading = false;
                self.usage_panel.last_refreshed = Some(self.now());
                match res {
                    Ok(loaded) => {
                        if loaded.machine != self.usage_panel.machine {
                            return;
                        }
                        if loaded.report.range == self.usage_panel.range {
                            if let Some(idx) = self.usage_panel.selected_bucket
                                && idx >= loaded.report.buckets.len()
                            {
                                self.usage_panel.selected_bucket = None;
                            }
                            if let Some((p, ref m)) = self.usage_panel.selected_model
                                && !loaded.report.by_model.iter().any(|r| r.provider == p && r.model == *m)
                            {
                                self.usage_panel.selected_model = None;
                            }
                            self.usage_panel.report = Some(loaded.report);
                            self.usage_panel.error = None;
                        }
                        if loaded.machine.is_none() {
                            for snap in loaded.limits.snapshots {
                                self.models.rate_limits.upsert(snap);
                            }
                            for ext in loaded.limits.external {
                                self.models.rate_limits.upsert_external(ext);
                            }
                        } else {
                            self.usage_panel.remote_limits = Some(loaded.limits);
                        }
                        if !loaded.outcomes.is_empty() {
                            self.usage_panel.probe_notice = summarize_probe_outcomes(&loaded.outcomes, loaded.explicit_refresh);
                            self.usage_panel.probe_outcomes = loaded.outcomes;
                        }
                    }
                    Err(e) => {
                        self.usage_panel.error = Some(e);
                    }
                }
            }
            Msg::MachinesLoaded(res) => {
                self.machines.loading = false;
                self.machines.last_checked = Some(self.now());
                match res {
                    Ok(snap) => {
                        self.apply_machines_snapshot(snap);
                    }
                    Err(e) => {
                        self.machines.error = Some(e);
                    }
                }
            }
            Msg::MachinesOpenAdd => {
                self.machines.editor_open = true;
                self.machines.editor_editing = None;
                self.machines.editor_name.clear();
                self.machines.editor_address.clear();
                self.machines.editor_error = None;
                self.machines.editor_saving = false;
                cx.focus("machines-form-name");
            }
            Msg::MachinesOpenEdit(name) => {
                if let Some(m) = self.machines.by_name(&name).cloned() {
                    self.machines.editor_open = true;
                    self.machines.editor_editing = Some(m.name.clone());
                    self.machines.editor_name = m.name;
                    self.machines.editor_address = m.address;
                    self.machines.editor_error = None;
                    self.machines.editor_saving = false;
                    cx.focus("machines-form-name");
                }
            }
            Msg::MachinesEditorCancel => {
                self.machines.editor_open = false;
                self.machines.editor_editing = None;
                self.machines.editor_name.clear();
                self.machines.editor_address.clear();
                self.machines.editor_error = None;
                self.machines.editor_saving = false;
            }
            Msg::MachinesEditorName(s) => {
                self.machines.editor_name = s;
                self.machines.editor_error = None;
            }
            Msg::MachinesEditorAddress(s) => {
                self.machines.editor_address = s;
                self.machines.editor_error = None;
            }
            Msg::MachinesEditorSave => {
                let name = match validate_machine_name(&self.machines.editor_name) {
                    Ok(v) => v,
                    Err(e) => {
                        self.machines.editor_error = Some(e);
                        return;
                    }
                };
                let addr = match validate_machine_address(&self.machines.editor_address) {
                    Ok(v) => v,
                    Err(e) => {
                        self.machines.editor_error = Some(e);
                        return;
                    }
                };
                let prev = self.machines.editor_editing.clone();
                match &self.backend {
                    Backend::Fixture => {
                        let port = if self.machines.local_port == 0 { 8739 } else { self.machines.local_port };
                        let formatted = format_machine_addr_for_display(&addr, port);
                        let existing = prev
                            .as_deref()
                            .and_then(|p| self.machines.by_name(p).cloned())
                            .or_else(|| self.machines.by_name(&name).cloned());
                        if let Some(p) = prev.as_deref() {
                            self.machines.machines.retain(|m| !m.name.eq_ignore_ascii_case(p));
                        }
                        self.machines.machines.retain(|m| !m.name.eq_ignore_ascii_case(&name));
                        let entry = match existing {
                            Some(mut m) => {
                                m.name = name.clone();
                                m.address = formatted;
                                m.configured = true;
                                m
                            }
                            None => MachineEntry {
                                name: name.clone(),
                                dns_name: None,
                                address: formatted,
                                online: true,
                                reachable: false,
                                configured: true,
                                hostname: None,
                                model: None,
                                provider: None,
                                has_model: false,
                                remote_tools: false,
                                hardware: None,
                                projects: Vec::new(),
                                active_turns: 0,
                                error: Some("Not probed yet in preview.".into()),
                                sessions: Vec::new(),
                                subscribed: false,
                                shared_models_port: None,
                                shared_models: Vec::new(),
                                telemetry: None,
                                telemetry_unsupported: false,
                            },
                        };
                        self.machines.machines.push(entry);
                        self.machines.editor_open = false;
                        self.machines.editor_editing = None;
                        self.machines.editor_name.clear();
                        self.machines.editor_address.clear();
                        self.machines.editor_error = None;
                        self.machines.editor_saving = false;
                        self.machines.notice = Some(format!("Saved machine {name}."));
                        self.machines.error = None;
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(env) => {
                        self.machines.editor_saving = true;
                        self.machines.editor_error = None;
                        let paths = env.paths.clone();
                        cx.spawn(move || Msg::MachinesSaved(crate::live::save_machine(&paths, name, addr, prev)));
                    }
                }
            }
            Msg::MachinesSaved(res) => {
                self.machines.editor_saving = false;
                self.machines.last_checked = Some(self.now());
                match res {
                    Ok((name, snap)) => {
                        self.machines.editor_open = false;
                        self.machines.editor_editing = None;
                        self.machines.editor_name.clear();
                        self.machines.editor_address.clear();
                        self.machines.editor_error = None;
                        self.apply_machines_snapshot(snap);
                        self.machines.notice = Some(format!("Saved machine {name}."));
                    }
                    Err(e) => {
                        self.machines.editor_error = Some(e);
                    }
                }
            }
            Msg::MachinesRemove(name) => match &self.backend {
                Backend::Fixture => {
                    self.machines.machines.retain(|m| !m.name.eq_ignore_ascii_case(&name));
                    if self.machines.editor_editing.as_deref().is_some_and(|e| e.eq_ignore_ascii_case(&name)) {
                        self.machines.editor_open = false;
                        self.machines.editor_editing = None;
                        self.machines.editor_name.clear();
                        self.machines.editor_address.clear();
                        self.machines.editor_error = None;
                    }
                    self.machines.notice = Some(format!("Removed machine {name}."));
                    self.machines.error = None;
                }
                #[cfg(feature = "live")]
                Backend::Live(env) => {
                    let paths = env.paths.clone();
                    cx.spawn(move || Msg::MachinesRemoved(crate::live::remove_machine(&paths, name)));
                }
            },
            Msg::MachinesRemoved(res) => {
                self.machines.last_checked = Some(self.now());
                match res {
                    Ok((name, snap)) => {
                        if self.machines.editor_editing.as_deref().is_some_and(|e| e.eq_ignore_ascii_case(&name)) {
                            self.machines.editor_open = false;
                            self.machines.editor_editing = None;
                            self.machines.editor_name.clear();
                            self.machines.editor_address.clear();
                            self.machines.editor_error = None;
                        }
                        self.apply_machines_snapshot(snap);
                        self.machines.notice = Some(format!("Removed machine {name}."));
                    }
                    Err(e) => {
                        self.machines.error = Some(e);
                    }
                }
            }
            Msg::MachinesSetRemoteEnabled(enabled) => match &self.backend {
                Backend::Fixture => {
                    self.machines.local_remote_enabled = enabled;
                    if self.machines.local_port == 0 {
                        self.machines.local_port = 8739;
                    }
                    self.machines.notice = Some(if enabled {
                        format!("Listening on tailnet :{} (gated by tailscale whois).", self.machines.local_port)
                    } else {
                        "Stopped listening for incoming tailnet connections.".to_owned()
                    });
                    self.machines.error = None;
                }
                #[cfg(feature = "live")]
                Backend::Live(env) => {
                    let paths = env.paths.clone();
                    cx.spawn(move || {
                        Msg::MachinesRemoteEnabledUpdated(crate::live::set_remote_enabled(&paths, enabled))
                    });
                }
            },
            Msg::MachinesRemoteEnabledUpdated(res) => match res {
                Ok((enabled, port, msg)) => {
                    self.machines.local_remote_enabled = enabled;
                    self.machines.local_port = port;
                    self.machines.notice = Some(msg);
                    self.machines.error = None;
                }
                Err(e) => {
                    self.machines.error = Some(e);
                }
            },
            Msg::MachinesTelemetryLoaded(update) => {
                self.machines.telemetry_loading = false;
                if let Some(tel) = update.local {
                    self.machines.record_history("__local__", &tel);
                    self.machines.local_telemetry = Some(tel);
                }
                for (name, tel, unsupported) in update.peers {
                    if let Some(m) = self.machines.by_name_mut(&name) {
                        m.telemetry_unsupported = unsupported;
                        if let Some(t) = tel {
                            m.telemetry = Some(t.clone());
                            self.machines.record_history(&name, &t);
                        }
                    }
                }
            }
            Msg::MachinesToggleHealth(key) => {
                let k = key.to_ascii_lowercase();
                if !self.machines.expanded_health.remove(&k) {
                    self.machines.expanded_health.insert(k);
                }
            }
            Msg::MachinesSetShareModels(enabled) => match &self.backend {
                Backend::Fixture => {
                    self.machines.local_share_models = enabled;
                    if self.machines.local_models_port == 0 {
                        self.machines.local_models_port = 8738;
                    }
                    self.machines.notice = Some(if enabled {
                        format!("Sharing local models on tailnet :{}.", self.machines.local_models_port)
                    } else {
                        "Stopped sharing local models with tailnet peers.".to_owned()
                    });
                    self.machines.error = None;
                }
                #[cfg(feature = "live")]
                Backend::Live(env) => {
                    let paths = env.paths.clone();
                    cx.spawn(move || Msg::MachinesShareModelsUpdated(crate::live::set_share_models(&paths, enabled)));
                }
            },
            Msg::MachinesShareModelsUpdated(res) => match res {
                Ok((enabled, port, msg)) => {
                    self.machines.local_share_models = enabled;
                    self.machines.local_models_port = port;
                    self.machines.notice = Some(msg);
                    self.machines.error = None;
                }
                Err(e) => {
                    self.machines.error = Some(e);
                }
            },
            Msg::UsePeerModel(host, id) => {
                self.select_model(ModelChoice::Peer { host, id });
            }
            Msg::NewRemoteConversation(machine) => {
                self.composer_panel = None;
                self.project_picker = None;
                let Some(entry) = self.machines.by_name(&machine).cloned() else {
                    self.machines.notice = Some(format!("Unknown machine {machine:?}."));
                    return;
                };
                if !entry.can_host_chat() {
                    self.machines.notice = Some(if entry.reachable {
                        format!(
                            "{} has no model configured. Use a local chat to run tools on {} instead.",
                            entry.name, entry.name
                        )
                    } else {
                        format!("{} isn't reachable right now.", entry.name)
                    });
                    return;
                }
                if let Some(existing) = self
                    .conversations
                    .iter()
                    .rev()
                    .find(|c| {
                        c.is_empty()
                            && !c.is_busy()
                            && c.remote.as_ref().is_some_and(|r| r.machine.eq_ignore_ascii_case(&entry.name))
                    })
                    .map(|c| c.id)
                {
                    self.page = Page::Conversation(existing);
                    cx.focus("composer");
                    return;
                }
                let id = self.add_conversation(self.now(), true, PermissionMode::Manual, false, false, false);
                let model_label = entry.model_display();
                if let Some(c) = self.conversation_mut(id) {
                    c.remote = Some(RemoteConv {
                        machine: entry.name,
                        address: entry.address,
                        session_id: None,
                        model_label,
                        starting: false,
                        loading: false,
                        disconnected: false,
                    });
                }
                self.page = Page::Conversation(id);
                cx.focus("composer");
            }
            Msg::OpenRemoteSession { machine, session_id } => {
                self.composer_panel = None;
                self.project_picker = None;
                if let Some(existing) = self
                    .conversations
                    .iter()
                    .find(|c| {
                        c.remote.as_ref().is_some_and(|r| {
                            r.machine.eq_ignore_ascii_case(&machine)
                                && r.session_id.as_deref() == Some(session_id.as_str())
                        })
                    })
                    .map(|c| c.id)
                {
                    self.page = Page::Conversation(existing);
                    self.reveal_group(existing);
                    return;
                }
                let entry = self.machines.by_name(&machine).cloned();
                let summary = entry
                    .as_ref()
                    .and_then(|m| m.sessions.iter().find(|s| s.id == session_id))
                    .cloned();
                let address = entry.as_ref().map(|m| m.address.clone()).unwrap_or_else(|| machine.clone());
                let model_label = entry.as_ref().and_then(MachineEntry::model_display);
                let machine_name = entry.map(|m| m.name).unwrap_or(machine);
                let updated = summary.as_ref().map_or_else(|| self.now(), |s| s.updated);
                let running = summary.as_ref().is_some_and(|s| s.running);
                let id = self.add_conversation(updated, true, PermissionMode::Manual, false, false, false);
                if let Some(c) = self.conversation_mut(id) {
                    c.title = summary
                        .as_ref()
                        .map(|s| s.title.clone())
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| "Remote conversation".to_owned());
                    c.project = summary.and_then(|s| s.project);
                    c.daemon_running = running;
                    if running {
                        c.turn_started = Some(updated);
                    }
                    c.remote = Some(RemoteConv {
                        machine: machine_name,
                        address: address.clone(),
                        session_id: Some(session_id.clone()),
                        model_label,
                        starting: false,
                        loading: true,
                        disconnected: false,
                    });
                }
                self.page = Page::Conversation(id);
                self.reveal_group(id);
                match &self.backend {
                    Backend::Fixture => {
                        let (transcript, still_running) = fixture::remote_session_replay(&session_id, self.now());
                        if let Some(c) = self.conversation_mut(id) {
                            c.transcript = transcript;
                            c.daemon_running = still_running;
                            if let Some(r) = &mut c.remote {
                                r.loading = false;
                            }
                        }
                        self.want_thumbs(cx);
                    }
                    #[cfg(feature = "live")]
                    Backend::Live(_) => {
                        crate::live::fetch_remote_transcript(id, address, session_id, cx);
                    }
                }
            }
            Msg::AskLocalAboutMachine(machine) => {
                self.composer_panel = None;
                self.project_picker = None;
                let id = self.new_conversation_id();
                if let Some(c) = self.conversation_mut(id)
                    && c.draft.text().trim().is_empty()
                {
                    c.draft = EditorContent::new(&format!("Check on {machine}: "));
                }
                self.page = Page::Conversation(id);
                cx.focus("composer");
            }
            Msg::SetConversationMachine(conv_id, target) => {
                self.composer_panel = None;
                let eligible = self
                    .conversation(conv_id)
                    .is_some_and(|c| c.is_empty() && !c.is_busy());
                if !eligible {
                    return;
                }
                match target {
                    None => {
                        let defaults = self.chat_defaults();
                        let default_project = self.default_new_conversation_project();
                        if let Some(c) = self.conversation_mut(conv_id) {
                            c.remote = None;
                            c.project = default_project;
                            c.project_set_rev = None;
                            c.set_permissions(defaults);
                        }
                    }
                    Some(machine) => {
                        let Some(entry) = self.machines.by_name(&machine).filter(|m| m.can_host_chat()).cloned() else {
                            return;
                        };
                        let model_label = entry.model_display();
                        if let Some(c) = self.conversation_mut(conv_id) {
                            let mode = if c.permission_mode == PermissionMode::Bypass {
                                PermissionMode::Auto
                            } else {
                                c.permission_mode
                            };
                            c.remote = Some(RemoteConv {
                                machine: entry.name,
                                address: entry.address,
                                session_id: None,
                                model_label,
                                starting: false,
                                loading: false,
                                disconnected: false,
                            });
                            c.project = None;
                            c.project_set_rev = None;
                            c.draft_attachments.clear();
                            c.draft_notice = None;
                            c.screen_vision = false;
                            c.clipboard = false;
                            c.desktop = false;
                            c.permission_mode = if c.act { mode } else { PermissionMode::Manual };
                            c.auto_approve = c.act && c.permission_mode != PermissionMode::Manual;
                        }
                    }
                }
                cx.focus("composer");
            }
            Msg::MachinePickerOpen(id) => {
                if self.first_run.is_some() || self.page != Page::Conversation(id) {
                    return;
                }
                if matches!(self.composer_panel, Some(ComposerPanel::Machines(cur)) if cur == id) {
                    self.close_composer_panel(cx);
                    return;
                }
                self.project_picker = None;
                self.composer_menu = None;
                self.composer_panel = Some(ComposerPanel::Machines(id));
                if self.machines.machines.is_empty() && !self.machines.loading {
                    self.refresh_machines_if_live(cx);
                }
            }
            Msg::RemoteTurnStarted { conv_id, result } => {
                let now = self.now();
                let Some(c) = self.conversation_mut(conv_id) else { return };
                match result {
                    Ok(sid) => {
                        if let Some(r) = &mut c.remote {
                            r.session_id = Some(sid);
                            r.starting = false;
                            r.disconnected = false;
                        }
                    }
                    Err(err) => {
                        c.daemon_running = false;
                        c.turn_started = None;
                        if let Some(r) = &mut c.remote {
                            r.starting = false;
                        }
                        c.transcript.apply(Event::Error { text: err, retryable: true }, now);
                    }
                }
            }
            Msg::RemoteTranscriptLoaded { conv_id, result } => {
                let now = self.now();
                let mut need_thumbs = false;
                if let Some(c) = self.conversation_mut(conv_id) {
                    if let Some(r) = &mut c.remote {
                        r.loading = false;
                    }
                    match result {
                        Ok((mut loaded, title, project, updated, running)) => {
                            if let Some(t) = title.filter(|t| !t.is_empty()) {
                                c.title = t;
                            }
                            if let Some(p) = project {
                                c.project = Some(p);
                            }
                            c.updated = c.updated.max(updated);
                            // Preserve local button clicks that happened while the transcript RPC was in flight.
                            let decided: Vec<(String, crate::approval::Gate)> = c
                                .transcript
                                .items
                                .iter()
                                .filter_map(|item| match &item.body {
                                    crate::transcript::Body::Tool(t) => t
                                        .gate
                                        .as_ref()
                                        .filter(|g| !g.is_pending())
                                        .map(|g| (t.call_id.clone(), g.clone())),
                                    _ => None,
                                })
                                .collect();
                            for (call_id, gate) in decided {
                                if let Some(tool) = loaded.tool_mut(&call_id)
                                    && tool.gate.as_ref().is_some_and(crate::approval::Gate::is_pending)
                                {
                                    tool.gate = Some(gate);
                                }
                            }
                            let should_replace = !c
                                .transcript
                                .items
                                .iter()
                                .any(|i| matches!(i.body, crate::transcript::Body::User { .. }))
                                || loaded.items.len() >= c.transcript.items.len()
                                || !c.daemon_running;
                            if should_replace {
                                c.transcript = loaded;
                            }
                            c.daemon_running = running || c.transcript.busy;
                            if c.daemon_running {
                                c.turn_started = c.turn_started.or_else(|| c.transcript.last_user_at()).or(Some(updated));
                            } else {
                                c.turn_started = None;
                            }
                            need_thumbs = true;
                        }
                        Err(e) => {
                            c.daemon_running = false;
                            c.turn_started = None;
                            c.transcript.apply(
                                Event::Notice {
                                    level: Level::Warning,
                                    text: format!("Couldn't load remote transcript: {e}"),
                                },
                                now,
                            );
                        }
                    }
                }
                if need_thumbs {
                    self.want_thumbs(cx);
                }
            }
            Msg::RemoteActionError(conv_id, err) => {
                let now = self.now();
                if let Some(c) = self.conversation_mut(conv_id) {
                    c.transcript.apply(Event::Notice { level: Level::Warning, text: err }, now);
                }
            }
            #[cfg(feature = "live")]
            Msg::RemoteDaemonEvent { machine, address, event } => {
                crate::live::on_remote_daemon_event(self, machine, address, *event, cx);
            }
            Msg::RemotePeerConnected(machine) => {
                if let Some(m) = self.machines.by_name_mut(&machine) {
                    m.subscribed = true;
                    m.reachable = true;
                    m.error = None;
                }
                for c in &mut self.conversations {
                    if let Some(r) = &mut c.remote
                        && r.machine.eq_ignore_ascii_case(&machine)
                    {
                        r.disconnected = false;
                    }
                }
            }
            Msg::RemotePeerDisconnected(machine) => {
                if let Some(m) = self.machines.by_name_mut(&machine) {
                    m.subscribed = false;
                }
                let affected: Vec<(ConvId, bool)> = self
                    .conversations
                    .iter_mut()
                    .filter_map(|c| {
                        let r = c.remote.as_mut()?;
                        if !r.machine.eq_ignore_ascii_case(&machine) {
                            return None;
                        }
                        r.disconnected = true;
                        r.starting = false;
                        let was_running = c.daemon_running;
                        c.daemon_running = false;
                        if c.turn.is_none() {
                            c.turn_started = None;
                        }
                        Some((c.id, was_running && c.turn.is_none() && c.transcript.busy))
                    })
                    .collect();
                for (id, was_busy) in affected {
                    if was_busy {
                        self.apply(
                            id,
                            vec![
                                Event::Notice {
                                    level: Level::Warning,
                                    text: format!(
                                        "Connection to {machine} dropped; the turn may still be running there. Refresh Machines to reconnect."
                                    ),
                                },
                                Event::TurnFinished {
                                    resolved_model: None,
                                    reason: crate::agent::FinishReason::Cancelled,
                                    usage: crate::agent::Usage::default(),
                                    decode_tps: None,
                                },
                            ],
                            cx,
                        );
                    }
                }
            }
            Msg::FirstRunDownload => {
                if let Some(id) = self.first_choice() {
                    self.first_run = Some(FirstRun::Downloading);
                    self.start_download(id, cx);
                }
            }
            // Straight to the browser: the sheet says what it's waiting for.
            Msg::FirstRunChatGpt => {
                self.open_connect(CloudProvider::OpenAi, self.models.best_cloud(CloudProvider::OpenAi), cx);
                self.handle(Msg::ConnectChatGpt(false), cx);
            }
            Msg::FirstRunUse(p) => {
                if let Some(r) = self.models.best_cloud(p) {
                    self.use_cloud(r);
                    self.handle(Msg::FirstRunDone, cx);
                }
            }
            Msg::FirstRunDone => {
                self.first_run = None;
                let id = self.new_conversation_id();
                self.page = Page::Conversation(id);
            }
            // To every model, and what else there is to choose from.
            Msg::FirstRunSkip => {
                self.first_run = None;
                self.page = Page::Models;
            }
            Msg::Hover(which) => self.hovered = which,
        }
    }

    /// Look up an already-loaded local conversation matching a saved session ID.
    pub fn local_conv_for_session(&self, session_id: &str) -> Option<ConvId> {
        #[cfg(feature = "live")]
        if let Some(c) = self
            .conversations
            .iter()
            .find(|c| c.remote.is_none() && c.session.as_ref().is_some_and(|s| s.id().as_str() == session_id))
        {
            return Some(c.id);
        }
        if let Some(raw) = session_id.strip_prefix("conv-")
            && let Ok(num) = raw.parse::<u64>()
            && let Some(c) = self.conversations.iter().find(|c| c.remote.is_none() && c.id.0 == num)
        {
            return Some(c.id);
        }
        None
    }

    fn refresh_machines_if_live(&mut self, cx: &mut Cx<Msg>) {
        #[cfg(feature = "live")]
        if let Backend::Live(env) = &self.backend
            && !self.machines.loading
        {
            self.machines.loading = true;
            self.machines.error = None;
            let paths = env.paths.clone();
            cx.spawn(move || Msg::MachinesLoaded(crate::live::probe_machines(&paths, true)));
        }
        #[cfg(not(feature = "live"))]
        let _ = cx;
    }

    #[cfg(feature = "live")]
    fn refresh_machines_telemetry_if_live(&mut self, refresh: bool, cx: &mut Cx<Msg>) {
        if matches!(self.backend, Backend::Live(_)) && !self.machines.telemetry_loading {
            self.machines.telemetry_loading = true;
            let peers: Vec<(String, String)> = self
                .machines
                .machines
                .iter()
                .filter(|m| m.reachable)
                .map(|m| (m.name.clone(), m.address.clone()))
                .collect();
            cx.spawn(move || Msg::MachinesTelemetryLoaded(crate::live::poll_machines_telemetry(peers, refresh)));
        }
    }

    /// Load usage rollups and provider rate limits on a worker thread.
    /// `probe = None` skips CLI probes (fast range switch); `Some(false)` respects
    /// the 60 s cache TTL; `Some(true)` forces fresh Antigravity & Codex CLI probes.
    fn refresh_usage_if_live(&mut self, cx: &mut Cx<Msg>, probe: Option<bool>) {
        #[cfg(feature = "live")]
        if let Backend::Live(env) = &self.backend {
            self.usage_panel.loading = true;
            self.usage_panel.error = None;
            let paths = env.paths.clone();
            let range = self.usage_panel.range;
            let machine = self.usage_panel.machine.clone();
            cx.spawn(move || Msg::UsageLoaded(crate::live::load_usage(&paths, range, probe, machine)));
        }
        #[cfg(not(feature = "live"))]
        let _ = (cx, probe);
    }
}

fn summarize_probe_outcomes(
    outcomes: &[tasuke_models::ProviderProbeOutcome],
    explicit_refresh: bool,
) -> Option<String> {
    use tasuke_models::ProbeState;
    let mut updated: Vec<&str> = Vec::new();
    let mut unavailable: Vec<String> = Vec::new();
    for o in outcomes {
        match &o.state {
            ProbeState::Updated => updated.push(o.source.as_str()),
            ProbeState::Unavailable { reason } => unavailable.push(format!("{}: {reason}", o.source)),
            ProbeState::Cached | ProbeState::Skipped => {}
        }
    }
    if !updated.is_empty() && unavailable.is_empty() {
        return explicit_refresh.then(|| format!("Probed {}.", updated.join(" & ")));
    }
    if !updated.is_empty() && !unavailable.is_empty() {
        return Some(format!("Probed {} · {}", updated.join(" & "), unavailable.join(" · ")));
    }
    if explicit_refresh && !unavailable.is_empty() {
        return Some(unavailable.join(" · "));
    }
    None
}

impl Tasuke {
    fn apply_machines_snapshot(&mut self, mut snap: MachinesSnapshot) {
        for m in &mut snap.machines {
            if let Some(prev) = self.machines.by_name(&m.name)
                && prev.address == m.address
            {
                m.subscribed = prev.subscribed;
                if m.telemetry.is_none() && !m.telemetry_unsupported {
                    m.telemetry = prev.telemetry.clone();
                }
            }
            for c in &mut self.conversations {
                if let Some(r) = &mut c.remote
                    && r.machine.eq_ignore_ascii_case(&m.name)
                {
                    r.address = m.address.clone();
                    if m.reachable {
                        r.disconnected = false;
                        if let Some(label) = m.model_display() {
                            r.model_label = Some(label);
                        }
                    }
                }
            }
        }
        let peer_tels: Vec<(String, tasuke_models::MachineTelemetry)> = snap
            .machines
            .iter()
            .filter_map(|m| m.telemetry.as_ref().map(|t| (m.name.clone(), t.clone())))
            .collect();
        self.machines.machines = snap.machines;
        self.machines.local_remote_enabled = snap.local_remote_enabled;
        self.machines.local_port = snap.local_port;
        self.machines.local_share_models = snap.local_share_models;
        self.machines.local_models_port = snap.local_models_port;
        if let Some(tel) = snap.local_telemetry {
            self.machines.record_history("__local__", &tel);
            self.machines.local_telemetry = Some(tel);
        }
        for (name, tel) in peer_tels {
            self.machines.record_history(&name, &tel);
        }
        self.machines.error = None;
        self.sync_peer_models();
        #[cfg(feature = "live")]
        if matches!(self.backend, Backend::Live(_)) {
            crate::live::sync_peer_subscriptions(self);
        }
    }
}

fn validate_machine_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Machine name can't be empty.".to_owned());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("Machine name can't contain spaces.".to_owned());
    }
    if !trimmed.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
        return Err("Use letters, numbers, hyphens, underscores, or dots for the machine name.".to_owned());
    }
    Ok(trimmed.to_owned())
}

fn validate_machine_address(address: &str) -> Result<String, String> {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return Err("Host or IP address can't be empty.".to_owned());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Address can't contain spaces.".to_owned());
    }
    if trimmed.contains("://") || trimmed.contains('/') {
        return Err("Enter a hostname or IP (with optional :port), not a URL.".to_owned());
    }
    if trimmed.parse::<std::net::IpAddr>().is_ok() {
        return Ok(trimmed.to_owned());
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return Err("Unclosed '[' in IPv6 address.".to_owned());
        };
        if host.parse::<std::net::IpAddr>().is_err() {
            return Err("Invalid IPv6 address inside brackets.".to_owned());
        }
        if after.is_empty() {
            return Ok(trimmed.to_owned());
        }
        let Some(port_str) = after.strip_prefix(':') else {
            return Err("Unexpected characters after ']' in IPv6 address.".to_owned());
        };
        port_str
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| "Port must be a number between 1 and 65535.".to_owned())?;
        return Ok(trimmed.to_owned());
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':') {
        if host.is_empty() || host.contains(':') {
            return Err("Enter a valid hostname, IPv4, or bracketed IPv6 address.".to_owned());
        }
        port_str
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| "Port must be a number between 1 and 65535.".to_owned())?;
    }
    Ok(trimmed.to_owned())
}

fn format_machine_addr_for_display(raw: &str, default_port: u16) -> String {
    let trimmed = raw.trim();
    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => format!("{v4}:{default_port}"),
            std::net::IpAddr::V6(v6) => format!("[{v6}]:{default_port}"),
        };
    }
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        return format!("{trimmed}:{default_port}");
    }
    if trimmed.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) {
        return trimmed.to_owned();
    }
    format!("{trimmed}:{default_port}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Body;

    /// The sidebar asks for every conversation's links at each redraw: only
    /// text that is new since the last one is looked through.
    #[test]
    fn a_redraw_looks_for_links_only_in_new_text() {
        let mut t = Tasuke::fixture("home").unwrap();
        let Page::Conversation(id) = t.page else { panic!() };
        let c = t.conversation_mut(id).unwrap();
        for i in 0..50 {
            c.transcript.user(&format!("{i} {}", "words ".repeat(200)), 10);
        }
        let links = |t: &Tasuke| {
            LINK_BYTES.set(0);
            let c = t.conversation(id).unwrap();
            let pr = c.effective_pr(None);
            let issue = t.effective_issue(c, None, pr.as_ref());
            (pr.map(|p| p.number), issue.map(|i| i.number), LINK_BYTES.get())
        };
        let (pr, issue, read) = links(&t);
        assert_eq!((pr, issue), (None, None));
        assert!(read > 50_000, "all of it is looked through once: {read}");
        assert_eq!(links(&t), (None, None, 0), "nothing is new");

        // A streamed answer: a link can arrive in pieces.
        let c = t.conversation_mut(id).unwrap();
        c.transcript.apply(Event::TextDelta { text: "See https://github.com/o/r/pull/1".into() }, 11);
        let (pr, _, read) = links(&t);
        assert_eq!(pr, Some(1));
        assert!(read < 200, "{read}");
        let c = t.conversation_mut(id).unwrap();
        c.transcript.apply(Event::TextDelta { text: "2 and https://github.com/o/r/issues/7".into() }, 12);
        let (pr, issue, read) = links(&t);
        assert_eq!((pr, issue), (Some(12), Some(7)));
        assert!(read < 300, "{read}");

        // Another transcript in its place, the same length, is read afresh.
        let c = t.conversation_mut(id).unwrap();
        let n = c.transcript.items.len();
        c.transcript = crate::transcript::Transcript::new();
        for _ in 0..n {
            c.transcript.user("https://github.com/o/r/pull/99", 13);
        }
        assert_eq!(links(&t).0, Some(99));
    }

    #[test]
    fn a_legacy_daemon_turn_does_not_inherit_the_windows_previous_model() {
        let mut t = Tasuke::fixture("day-theme").unwrap();
        let Page::Conversation(id) = t.page else { panic!() };
        let c = t.conversation_mut(id).unwrap();
        assert!(c.latest_model().is_some());
        c.daemon_running = true;
        c.transcript.user("Voice prompt", 10);
        c.apply_event(Event::TurnStarted { turn: 2, model: None }, 10);
        assert_eq!(c.latest_model(), None);
    }

    #[test]
    fn every_fixture_builds() {
        for name in FIXTURES {
            let t = Tasuke::fixture(name).unwrap_or_else(|| panic!("{name}"));
            assert!(t.models.hardware.is_some(), "{name}");
        }
        assert!(Tasuke::fixture("nonsense").is_none());
    }

    #[test]
    fn the_diagnosis_waits_on_its_card_and_earlier_ones_were_answered() {
        let t = Tasuke::fixture("diagnose").unwrap();
        let Page::Conversation(id) = t.page else { panic!() };
        let c = t.conversation(id).unwrap();
        assert_eq!(c.title, "Why is my disk filling up?");
        assert!(c.needs_you(), "the card waits");
        assert!(c.transcript.busy);
        let sound = t.conversations.iter().find(|c| c.title == "My sound stopped working").unwrap();
        assert!(!sound.needs_you() && !sound.transcript.busy);
        assert!(matches!(sound.transcript.items.last().map(|i| &i.body), Some(Body::Answer(_))));
        // The sidebar's order: the most recent first.
        let titles: Vec<&str> = t.recent().iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles[..2], ["Clean up old system versions", "Why is my disk filling up?"]);
        assert_eq!(*titles.last().unwrap(), "What's a swap file?");
    }

    #[test]
    fn new_reuses_an_empty_conversation_and_keeps_modes() {
        let mut t = Tasuke::fixture("home").unwrap();
        let Page::Conversation(first) = t.page else { panic!() };
        assert!(t.conversation(first).unwrap().is_empty());
        assert_eq!(t.new_conversation_id(), first, "one empty conversation at a time");
        assert_eq!(t.recent().len(), 6, "empty ones aren't listed");
    }

    #[test]
    fn accounts_message_populates_google_models_from_single_acp_probe() {
        let mut h = aizome_kit::testing::Harness::with(
            Tasuke::fixture("home").unwrap(),
            aizome_kit::theme::Appearance::default(),
            false,
        );
        assert!(h.program().models.google_models.is_empty());

        let discovered = vec![
            CloudModelInfo { id: "gemini-3-pro".into(), name: "Gemini 3 Pro".into(), context: None },
            CloudModelInfo { id: "gemini-3-flash".into(), name: "Gemini 3 Flash".into(), context: None },
        ];
        h.send(Msg::Accounts(vec![(
            CloudProvider::Google,
            Account::Acp {
                agent_name: "Antigravity".into(),
                connected: true,
                binary_missing: false,
                error: None,
                models: discovered.clone(),
            },
        )]));

        assert!(h.program().models.account(CloudProvider::Google).connected());
        assert_eq!(h.program().models.google_models, discovered);
    }
}

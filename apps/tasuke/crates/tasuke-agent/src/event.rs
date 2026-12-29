//! What a turn reports as it runs. The window and `tasuke ask` consume the
//! same stream, and the session file records it.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ids::{CallId, MarkId, NoteId, Tokens, TurnNumber};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    TurnStarted {
        turn: TurnNumber,
        /// The route requested for this turn. Older session logs lack these fields.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<tasuke_models::CloudProvider>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Peer machine hosting a local model across the tailnet, if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<String>,
    },
    /// The model's thinking, as it streams (not every model has any).
    ReasoningDelta {
        text: String,
    },
    /// The model's answer, as it streams.
    TextDelta {
        text: String,
    },
    /// The model asked for a tool. When `needs` asks, the turn waits for
    /// [`crate::TurnHandle::decide`] with this id.
    ToolCall {
        id: CallId,
        call: ToolCall,
        needs: Approval,
    },
    ToolStarted {
        id: CallId,
    },
    ToolOutput {
        id: CallId,
        output: ToolOutput,
    },
    /// A note was remembered or forgotten.
    MemoryChanged,
    /// Something the person should know: the model is loading, the context
    /// was trimmed or summarized, the step budget ran out.
    Notice {
        level: Level,
        text: String,
    },
    /// Live token / context-window progress emitted mid-turn as requests
    /// complete or wrapper harnesses stream usage frames. Not written to the
    /// session file (only `TurnFinished` is persisted).
    UsageUpdate {
        usage: Usage,
    },
    /// Passively observed provider rate-limit / quota update (from HTTP headers
    /// or Claude Code `rate_limit_event`). Live-only, not written to the session file.
    RateLimitUpdated {
        snapshot: tasuke_models::RateLimitSnapshot,
    },
    /// The turn is over: it is saved, and its session is free for the next one
    /// (unless this turn was refused because another was running there).
    TurnFinished {
        reason: FinishReason,
        usage: Usage,
        /// The last request's decode speed, as the server measured it.
        decode_tps: Option<f32>,
        /// ACP can resume with a different model or decline a requested switch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolved_model: Option<String>,
    },
    Error {
        text: String,
        /// Whether sending the request again could work (the server was
        /// unreachable or busy), as opposed to a bad request.
        retryable: bool,
    },
}

/// A point in the global layout, in points (what `aizomectl input motion` takes).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScreenPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

impl MouseButton {
    pub fn as_str(self) -> &'static str {
        match self {
            MouseButton::Left => "left",
            MouseButton::Right => "right",
            MouseButton::Middle => "middle",
        }
    }
}

/// A tool call as Tasuke understood it, with the model's arguments checked
/// and typed. Paths have `~` expanded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case")]
pub enum ToolCall {
    RunCommand {
        command: String,
        purpose: String,
        timeout_seconds: u32,
    },
    RunAsRoot {
        command: String,
        purpose: String,
        timeout_seconds: u32,
    },
    ReadFile {
        path: PathBuf,
        /// The first line to show, from 1.
        offset: Option<u64>,
        /// How many lines.
        limit: Option<u64>,
    },
    WriteFile {
        path: PathBuf,
        content: String,
        /// What changes, as a unified diff (filled in before approval).
        diff: String,
    },
    EditFile {
        path: PathBuf,
        old: String,
        new: String,
        diff: String,
    },
    LoadSkill {
        name: String,
        /// One section of it, by heading (the whole guide when absent).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        section: Option<String>,
    },
    /// Earlier conversations with this person, searched for `query`.
    SearchConversations {
        query: String,
    },
    /// Memory, the busiest processes and each disk's space, labelled.
    SystemUsage,
    Remember {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        category: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tags: Vec<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pinned: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        global: Option<bool>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        projects: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sessions: Vec<String>,
    },
    /// Attach or detach project/session links or toggle global visibility on an existing note.
    TagMemory {
        id: NoteId,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        add_projects: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remove_projects: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        add_sessions: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remove_sessions: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        global: Option<bool>,
    },
    Forget {
        id: NoteId,
    },
    /// Full-text search across stored memory notes (SQLite FTS5), across global, project, or session scopes.
    RecallMemory {
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        category: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        #[serde(default = "default_recall_limit")]
        limit: u32,
    },
    /// Update (or clear when value is empty) a scoped working-state entry.
    UpdateState {
        scope: String,
        key: String,
        value: String,
    },
    /// Read-only SQLite query against Tasuke's persistent memory database
    /// (supports joins, CTEs, FTS5, JSON1, and linear-time REGEXP).
    MemoryQuery {
        sql: String,
    },
    /// Sandboxed SQLite schema/write execution on agent-managed memory tables.
    MemoryExec {
        sql: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        purpose: String,
    },
    /// Read-only access to text currently on the system clipboard.
    ReadClipboard {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_chars: Option<usize>,
    },
    Screenshot,
    /// Read-only screen sight (active window or full screen), decoupled from desktop input.
    LookAtScreen {
        #[serde(default)]
        target: crate::vision::CaptureTarget,
        #[serde(default)]
        fresh: bool,
    },
    /// Native-resolution crop of a rectangle in the latest overview frame (for small text/tooltips).
    ZoomScreen {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    },
    ListWindows,
    UiElements,
    Click {
        at: ScreenPoint,
        button: MouseButton,
    },
    DoubleClick {
        at: ScreenPoint,
    },
    Drag {
        from: ScreenPoint,
        to: ScreenPoint,
    },
    Scroll {
        at: ScreenPoint,
        /// Lines: positive scrolls down.
        lines: f64,
    },
    TypeText {
        text: String,
    },
    Key {
        keys: String,
    },
    OpenApp {
        name: String,
    },
    /// A click on a numbered element of the last marked screenshot (set-of-marks).
    ClickElement {
        mark: MarkId,
        label: String,
        at: ScreenPoint,
    },
    /// A click on a numbered element, then typing into it.
    TypeInto {
        mark: MarkId,
        label: String,
        at: ScreenPoint,
        text: String,
    },
    Wait {
        seconds: f64,
    },
    /// OpenAI native `apply_patch` tool call (`create_file`, `update_file`, `delete_file`).
    ApplyPatch {
        operation: String,
        path: PathBuf,
        diff: String,
    },
    /// Anthropic native `str_replace_based_edit_tool` call (`view`, `create`, `str_replace`, `insert`).
    TextEditor {
        command: String,
        path: PathBuf,
        #[serde(default)]
        params: serde_json::Value,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        diff: String,
    },
    /// Anthropic native `memory_20250818` virtual workspace tool call.
    AnthropicMemory {
        command: String,
        path: String,
        #[serde(default)]
        params: serde_json::Value,
    },
    /// OpenAI `computer_use_preview` or Anthropic `computer_20251124` action.
    ComputerAction {
        provider: String,
        action: String,
        #[serde(default)]
        params: serde_json::Value,
    },
    /// OpenAI remote MCP server tool approval request (`mcp_approval_request`).
    McpApproval {
        server_label: String,
        tool_name: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        arguments: String,
    },
    /// Tool call reported or permission-gated by an official ACP agent (e.g. Google Antigravity).
    AcpTool {
        title: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        kind: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        detail: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        read_only: bool,
    },
    /// Discover peer Sekka machines and their capabilities.
    ListMachines,
    /// Inspect live performance (CPU, RAM, GPU, disk space) and hardware life
    /// (NVMe/SATA SMART wear, TBW, power-on hours, battery health) across this
    /// computer and peer machines.
    MachineTelemetry {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
        #[serde(default)]
        refresh: bool,
    },
    /// Execute a sandboxed shell command on another machine's daemon.
    MachineRun {
        machine: String,
        command: String,
        purpose: String,
        timeout_seconds: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
    },
    /// Read a text file on another machine's daemon.
    MachineReadFile {
        machine: String,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
    },
    /// Create or replace a file on another machine's daemon (diff hydrated by target).
    MachineWriteFile {
        machine: String,
        path: String,
        content: String,
        #[serde(default)]
        diff: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
    },
    /// Targeted search-and-replace edit on another machine's daemon (diff hydrated by target).
    MachineEditFile {
        machine: String,
        path: String,
        old: String,
        new: String,
        #[serde(default)]
        diff: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
    },
    /// Dispatch an autonomous turn onto a peer machine that has a model configured.
    MachineDispatch {
        machine: String,
        request: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(default)]
        act: bool,
        #[serde(default)]
        wait: bool,
        #[serde(default = "default_dispatch_wait")]
        wait_timeout_seconds: u32,
    },
    /// List sessions or read a session transcript on another machine's daemon.
    MachineSession {
        machine: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
    },
    /// Discover connected local and cloud models available for local delegation.
    ListAgents,
    /// Delegate an isolated subtask to another connected local or cloud model.
    DelegateTask {
        target: String,
        task: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<String>,
        #[serde(default)]
        act: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        #[serde(default = "default_delegate_isolation")]
        isolation: String,
        #[serde(default = "default_delegate_timeout")]
        timeout_seconds: u32,
    },
    /// Fetch failing GitHub Actions CI check logs for a PR (via read-only `gh`).
    PrFailedLogs {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pr: Option<String>,
    },
    /// Link a pull / merge request to the current session so Tasuke shows it as a clickable badge.
    LinkPullRequest {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        state: Option<String>,
    },
    /// Link a tracker issue to the current session so Tasuke shows it as a clickable badge.
    LinkIssue {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        state: Option<String>,
    },
    /// A call that can't run as written: an unknown tool, or arguments that
    /// don't fit its schema. The model is told why.
    Invalid {
        name: String,
        arguments: String,
        error: String,
    },
}

impl ToolCall {
    /// The tool's name, as the model calls it.
    pub fn tool_name(&self) -> &str {
        match self {
            ToolCall::RunCommand { .. } => "run_command",
            ToolCall::RunAsRoot { .. } => "run_as_root",
            ToolCall::ReadFile { .. } => "read_file",
            ToolCall::WriteFile { .. } => "write_file",
            ToolCall::EditFile { .. } => "edit_file",
            ToolCall::LoadSkill { .. } => "load_skill",
            ToolCall::SearchConversations { .. } => "search_conversations",
            ToolCall::SystemUsage => "system_usage",
            ToolCall::Remember { .. } => "remember",
            ToolCall::TagMemory { .. } => "tag_memory",
            ToolCall::Forget { .. } => "forget",
            ToolCall::RecallMemory { .. } => "recall_memory",
            ToolCall::UpdateState { .. } => "update_state",
            ToolCall::MemoryQuery { .. } => "memory_query",
            ToolCall::MemoryExec { .. } => "memory_exec",
            ToolCall::ReadClipboard { .. } => "read_clipboard",
            ToolCall::Screenshot => "screenshot",
            ToolCall::LookAtScreen { .. } => "look_at_screen",
            ToolCall::ZoomScreen { .. } => "zoom_screen",
            ToolCall::ListWindows => "list_windows",
            ToolCall::UiElements => "ui_elements",
            ToolCall::Click { .. } => "click",
            ToolCall::DoubleClick { .. } => "double_click",
            ToolCall::Drag { .. } => "drag",
            ToolCall::Scroll { .. } => "scroll",
            ToolCall::TypeText { .. } => "type_text",
            ToolCall::Key { .. } => "key",
            ToolCall::OpenApp { .. } => "open_app",
            ToolCall::ClickElement { .. } => "click_element",
            ToolCall::TypeInto { .. } => "type_into",
            ToolCall::Wait { .. } => "wait",
            ToolCall::ApplyPatch { .. } => "apply_patch",
            ToolCall::TextEditor { .. } => "str_replace_based_edit_tool",
            ToolCall::AnthropicMemory { .. } => "memory",
            ToolCall::ComputerAction { .. } => "computer",
            ToolCall::McpApproval { .. } => "mcp_approval",
            ToolCall::AcpTool { .. } => "acp_tool",
            ToolCall::ListMachines => "list_machines",
            ToolCall::MachineTelemetry { .. } => "machine_telemetry",
            ToolCall::MachineRun { .. } => "machine_run",
            ToolCall::MachineReadFile { .. } => "machine_read_file",
            ToolCall::MachineWriteFile { .. } => "machine_write_file",
            ToolCall::MachineEditFile { .. } => "machine_edit_file",
            ToolCall::MachineDispatch { .. } => "machine_dispatch",
            ToolCall::MachineSession { .. } => "machine_session",
            ToolCall::ListAgents => "list_agents",
            ToolCall::DelegateTask { .. } => "delegate_task",
            ToolCall::PrFailedLogs { .. } => "pr_failed_logs",
            ToolCall::LinkPullRequest { .. } => "link_pull_request",
            ToolCall::LinkIssue { .. } => "link_issue",
            ToolCall::Invalid { name, .. } => name,
        }
    }

    /// One line for a transcript row: the verb and its command or target.
    pub fn summary(&self) -> String {
        fn pt(p: &ScreenPoint) -> String {
            format!("({:.0}, {:.0})", p.x, p.y)
        }
        match self {
            ToolCall::RunCommand { command, .. } => format!("Run {}", first_line(command)),
            ToolCall::RunAsRoot { command, .. } => format!("Run as administrator {}", first_line(command)),
            ToolCall::ReadFile { path, .. } => format!("Read {}", path.display()),
            ToolCall::WriteFile { path, .. } => format!("Write {}", path.display()),
            ToolCall::EditFile { path, .. } => format!("Edit {}", path.display()),
            ToolCall::LoadSkill { name, section: None } => format!("Read the guide {name}"),
            ToolCall::LoadSkill { name, section: Some(s) } => format!("Read \"{}\" in the guide {name}", first_line(s)),
            ToolCall::SearchConversations { query } => {
                format!("Search earlier conversations for \"{}\"", first_line(query))
            }
            ToolCall::SystemUsage => "Look at memory, processes and disks".into(),
            ToolCall::Remember { text, .. } => format!("Remember \"{}\"", first_line(text)),
            ToolCall::TagMemory { id, .. } => format!("Tag memory {id}"),
            ToolCall::Forget { id } => format!("Forget note {id}"),
            ToolCall::RecallMemory { query, .. } => format!("Recall memory for \"{}\"", first_line(query)),
            ToolCall::UpdateState { scope, key, value } => {
                if value.trim().is_empty() {
                    format!("Clear state {scope}:{key}")
                } else {
                    format!("Update state {scope}:{key}")
                }
            }
            ToolCall::MemoryQuery { sql } => format!("Query memory SQL {}", first_line(sql)),
            ToolCall::MemoryExec { sql, .. } => format!("Update memory SQL {}", first_line(sql)),
            ToolCall::ReadClipboard { offset: None, .. } => "Read the clipboard".into(),
            ToolCall::ReadClipboard { offset: Some(o), .. } => format!("Read the clipboard from char {o}"),
            ToolCall::Screenshot => "Look at the screen".into(),
            ToolCall::LookAtScreen { target: crate::vision::CaptureTarget::FocusedWindow, .. } => {
                "Look at the active window".into()
            }
            ToolCall::LookAtScreen { target: crate::vision::CaptureTarget::Screen, .. } => "Look at the screen".into(),
            ToolCall::ZoomScreen { x, y, width, height } => format!("Zoom in on ({x}, {y}) {width}×{height}"),
            ToolCall::ListWindows => "List the windows".into(),
            ToolCall::UiElements => "List the controls on screen".into(),
            ToolCall::Click { at, button } => match button {
                MouseButton::Left => format!("Click at {}", pt(at)),
                b => format!("Click {} at {}", b.as_str(), pt(at)),
            },
            ToolCall::DoubleClick { at } => format!("Double-click at {}", pt(at)),
            ToolCall::Drag { from, to } => format!("Drag from {} to {}", pt(from), pt(to)),
            ToolCall::Scroll { at, lines } => {
                format!("Scroll {} {} lines at {}", if *lines < 0.0 { "up" } else { "down" }, lines.abs(), pt(at))
            }
            ToolCall::TypeText { text } => format!("Type \"{}\"", first_line(text)),
            ToolCall::Key { keys } => format!("Press {keys}"),
            ToolCall::OpenApp { name } => format!("Open {name}"),
            ToolCall::ClickElement { mark, label, .. } => format!("Click [{mark}] \"{}\"", first_line(label)),
            ToolCall::TypeInto { mark, label, text, .. } => {
                format!("Type \"{}\" into [{mark}] \"{}\"", first_line(text), first_line(label))
            }
            ToolCall::Wait { seconds } => format!("Wait {seconds} s"),
            ToolCall::ApplyPatch { operation, path, .. } => format!("Patch ({operation}) {}", path.display()),
            ToolCall::TextEditor { command, path, .. } => format!("Text editor ({command}) {}", path.display()),
            ToolCall::AnthropicMemory { command, path, .. } => format!("Memory ({command}) {path}"),
            ToolCall::ComputerAction { action, .. } => format!("Computer action: {action}"),
            ToolCall::McpApproval { server_label, tool_name, .. } => {
                format!("Approve MCP tool {server_label}/{tool_name}")
            }
            ToolCall::AcpTool { title, detail, .. } => {
                let clean = title.strip_prefix("Run ").unwrap_or(title);
                if detail.is_empty() || detail == title || detail == clean {
                    first_line(clean)
                } else {
                    format!("{}: {}", first_line(clean), first_line(detail))
                }
            }
            ToolCall::ListMachines => "List fleet machines".into(),
            ToolCall::MachineTelemetry { machine: None, .. } => "Check performance and PC life across all machines".into(),
            ToolCall::MachineTelemetry { machine: Some(m), .. } => format!("[{m}] Check performance and PC life"),
            ToolCall::MachineRun { machine, command, .. } => format!("[{machine}] Run {}", first_line(command)),
            ToolCall::MachineReadFile { machine, path, .. } => format!("[{machine}] Read {}", first_line(path)),
            ToolCall::MachineWriteFile { machine, path, .. } => format!("[{machine}] Write {}", first_line(path)),
            ToolCall::MachineEditFile { machine, path, .. } => format!("[{machine}] Edit {}", first_line(path)),
            ToolCall::MachineDispatch { machine, request, .. } => {
                format!("[{machine}] Dispatch {}", first_line(request))
            }
            ToolCall::MachineSession { machine, session_id: None } => format!("[{machine}] List sessions"),
            ToolCall::MachineSession { machine, session_id: Some(sid) } => {
                format!("[{machine}] Read session {}", first_line(sid))
            }
            ToolCall::ListAgents => "List available models for delegation".into(),
            ToolCall::DelegateTask { target, task, .. } => {
                format!("Delegate to {target}: {}", first_line(task))
            }
            ToolCall::PrFailedLogs { pr: Some(p) } => format!("Fetch failing CI logs for PR {}", first_line(p)),
            ToolCall::PrFailedLogs { pr: None } => "Fetch failing CI logs for current branch PR".into(),
            ToolCall::LinkPullRequest { url, number, .. } => match (number, url.as_deref()) {
                (Some(n), _) => format!("Link PR #{n}"),
                (None, Some(u)) => format!("Link PR {}", first_line(u)),
                (None, None) => "Link PR".into(),
            },
            ToolCall::LinkIssue { url, number, .. } => match (number, url.as_deref()) {
                (Some(n), _) => format!("Link issue #{n}"),
                (None, Some(u)) => format!("Link issue {}", first_line(u)),
                (None, None) => "Link issue".into(),
            },
            ToolCall::Invalid { name, .. } => format!("{name} (not understood)"),
        }
    }

    /// Whether it acts on the desktop through the compositor's input.
    pub fn is_desktop_action(&self) -> bool {
        match self {
            ToolCall::Click { .. }
            | ToolCall::DoubleClick { .. }
            | ToolCall::Drag { .. }
            | ToolCall::Scroll { .. }
            | ToolCall::TypeText { .. }
            | ToolCall::Key { .. }
            | ToolCall::OpenApp { .. }
            | ToolCall::ClickElement { .. }
            | ToolCall::TypeInto { .. } => true,
            ToolCall::ComputerAction { action, .. } => !matches!(action.as_str(), "screenshot" | "wait" | "cursor_position"),
            _ => false,
        }
    }
}

fn default_recall_limit() -> u32 {
    8
}

fn default_dispatch_wait() -> u32 {
    120
}

fn default_delegate_isolation() -> String {
    "shared".to_owned()
}

fn default_delegate_timeout() -> u32 {
    180
}

fn first_line(s: &str) -> String {
    let line = s.lines().next().unwrap_or("");
    let mut out: String = line.chars().take(200).collect();
    if out.len() < line.len() || s.lines().nth(1).is_some() {
        out.push('…');
    }
    out
}

/// What a call needs before it runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Approval {
    /// It only inspects: it runs at once.
    None,
    /// It may change something: the person decides.
    Ask { reason: String },
    /// It runs as root: the person decides, then polkit asks for a password.
    AskRoot { reason: String },
    /// Tasuke never runs it (it would end the session, delete everything,
    /// or cut the assistant off). No decision is asked for; the model is told.
    Refused { reason: String },
}

impl Approval {
    pub fn asks(&self) -> bool {
        matches!(self, Approval::Ask { .. } | Approval::AskRoot { .. })
    }
}

/// The person's answer to an approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Decision {
    Allow,
    /// Don't run it; the note, if any, is passed to the model.
    Deny {
        note: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    /// It ran (a command may still have exited non-zero: see `exit_code`).
    Done,
    /// It could not run, or the tool failed.
    Failed,
    /// The person said no.
    Denied,
    /// The policy refused it outright.
    Refused,
    TimedOut,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub status: ToolStatus,
    /// What it printed or returned, capped (head and tail kept).
    pub text: String,
    pub exit_code: Option<i32>,
    /// A screenshot it took, if any.
    pub image: Option<PathBuf>,
    /// Whether `text` lost its middle to the cap.
    pub truncated: bool,
}

impl ToolOutput {
    pub(crate) fn done(text: impl Into<String>) -> ToolOutput {
        ToolOutput { status: ToolStatus::Done, text: text.into(), exit_code: None, image: None, truncated: false }
    }

    pub(crate) fn failed(text: impl Into<String>) -> ToolOutput {
        ToolOutput { status: ToolStatus::Failed, ..ToolOutput::done(text) }
    }

    pub(crate) fn with_status(status: ToolStatus, text: impl Into<String>) -> ToolOutput {
        ToolOutput { status, ..ToolOutput::done(text) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Info,
    Warning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    /// The model answered without asking for another tool.
    Answered,
    /// The model's reply was cut off by the output or context limit.
    Length,
    StepBudget,
    TimeLimit,
    Cancelled,
    /// The server failed, or the model kept sending calls that couldn't be parsed.
    Failed,
}

/// What one turn cost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// Prompt tokens over all requests (each request counts its whole prompt).
    pub prompt_tokens: Tokens,
    /// Of those, how many came from the server's prompt cache.
    pub cached_tokens: Tokens,
    /// Of those, how many were written to the server's prompt cache (e.g. Anthropic cache creation).
    #[serde(default)]
    pub cache_write_tokens: Tokens,
    pub completion_tokens: Tokens,
    /// The largest prompt: how full the context got.
    pub max_prompt_tokens: Tokens,
    /// Active model/session context window in tokens, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<Tokens>,
    pub requests: u32,
    pub tool_calls: u32,
    /// Wall time in the model's requests.
    pub llm_seconds: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_turns_do_not_invent_model_history() {
        let event: Event = serde_json::from_str(r#"{"type":"turn_started","turn":1}"#).unwrap();
        assert!(matches!(event, Event::TurnStarted { provider: None, model: None, .. }));
    }

    #[test]
    fn events_round_trip_through_json() {
        let events = vec![
            Event::TurnStarted {
                turn: TurnNumber(1),
                provider: Some(tasuke_models::CloudProvider::Google),
                model: Some("gemini".into()),
                host: None,
            },
            Event::ToolCall {
                id: CallId::new("c1"),
                call: ToolCall::RunCommand { command: "ls".into(), purpose: "look".into(), timeout_seconds: 60 },
                needs: Approval::None,
            },
            Event::ToolCall { id: CallId::new("c2"), call: ToolCall::Screenshot, needs: Approval::None },
            Event::ToolOutput { id: CallId::new("c1"), output: ToolOutput::done("x") },
            Event::TurnFinished {
                resolved_model: None,
                reason: FinishReason::Answered,
                usage: Usage::default(),
                decode_tps: Some(42.0),
            },
        ];
        for e in events {
            let s = serde_json::to_string(&e).unwrap();
            assert_eq!(serde_json::from_str::<Event>(&s).unwrap(), e, "{s}");
        }
    }

    #[test]
    fn summaries_are_one_line() {
        let c = ToolCall::RunCommand { command: "ls\nrm x".into(), purpose: String::new(), timeout_seconds: 60 };
        assert_eq!(c.summary(), "Run ls…");
        let c = ToolCall::Click { at: ScreenPoint { x: 10.4, y: 20.6 }, button: MouseButton::Right };
        assert_eq!(c.summary(), "Click right at (10, 21)");
        assert!(c.is_desktop_action());
        assert!(!ToolCall::Screenshot.is_desktop_action());
    }
}

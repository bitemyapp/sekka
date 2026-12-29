//! What the agent tells the window, in the window's own terms: the event
//! stream of `apps/tasuke/DESIGN.md` ("Events"), which `tasuke-agent`'s
//! `TurnHandle` delivers and [`crate::live`] maps into these. The window
//! folds them into a transcript ([`crate::transcript`]) and never asks
//! the agent anything but to start, decide, or cancel.
//!
//! A tool call is kept as the model made it, a name and its JSON
//! arguments, so the window shows any tool the agent offers, and words
//! the ones it knows ([`ToolCall::describe`]).

use std::path::PathBuf;

use aizome_kit::Icon;
use serde_json::Value;

/// One thing that happened in a turn.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    TurnStarted {
        turn: u32,
        model: Option<crate::app::ModelChoice>,
    },
    ReasoningDelta {
        text: String,
    },
    TextDelta {
        text: String,
    },
    ToolCall {
        id: String,
        call: ToolCall,
        needs: Approval,
    },
    ToolStarted {
        id: String,
    },
    ToolOutput {
        id: String,
        output: ToolOutput,
    },
    /// The notes changed (`remember`, `forget`): read them again.
    MemoryChanged,
    Notice {
        level: Level,
        text: String,
    },
    /// Live token / context-window progress emitted mid-turn.
    UsageUpdate {
        usage: Usage,
    },
    /// Passively observed provider rate-limit / quota snapshot.
    RateLimitUpdated {
        snapshot: tasuke_models::RateLimitSnapshot,
    },
    TurnFinished {
        reason: FinishReason,
        usage: Usage,
        decode_tps: Option<f32>,
        resolved_model: Option<String>,
    },
    Error {
        text: String,
        retryable: bool,
    },
}

/// Whether a call waits for the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Approval {
    None,
    /// It changes something: the reason the policy gave.
    Ask {
        reason: String,
    },
    /// It runs as root: approval, then polkit's password.
    AskRoot {
        reason: String,
    },
    /// Tasuke never runs it (it would end the session or delete what
    /// can't come back): nobody is asked, and the model is told why.
    Refused {
        reason: String,
    },
}

impl Approval {
    pub fn asks(&self) -> bool {
        matches!(self, Approval::Ask { .. } | Approval::AskRoot { .. })
    }
}

/// What the person decided about a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny { note: Option<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Level {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinishReason {
    /// The model answered without asking for a tool.
    Done,
    /// The answer reached the model's length limit.
    Length,
    /// The step budget ran out.
    StepBudget,
    /// The turn's wall-clock limit ran out.
    TimeLimit,
    Cancelled,
    Failed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub cache_write_tokens: u64,
    pub completion_tokens: u64,
    pub max_prompt_tokens: u64,
    pub context_window: Option<u64>,
    pub requests: u32,
    pub tool_calls: u32,
    pub llm_seconds: f32,
}

impl Usage {
    /// Prompt size representing the current context fill for this turn.
    pub fn context_tokens(&self) -> u64 {
        if self.max_prompt_tokens > 0 { self.max_prompt_tokens } else { self.prompt_tokens }
    }

    pub fn is_empty(&self) -> bool {
        self.prompt_tokens == 0
            && self.completion_tokens == 0
            && self.max_prompt_tokens == 0
            && self.cached_tokens == 0
    }
}

/// How a call ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Outcome {
    /// It ran (a command may still have exited non-zero).
    #[default]
    Ran,
    /// It couldn't run, or the tool failed.
    Failed,
    /// The person said no.
    Denied,
    /// The policy refused it outright.
    Refused,
    TimedOut,
    Cancelled,
}

/// What a tool gave back.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolOutput {
    pub outcome: Outcome,
    /// Its output, capped by the agent (head and tail).
    pub text: String,
    /// Whether the agent's cap took the middle of `text`.
    pub truncated: bool,
    /// A command's exit status; `None` for tools that have none.
    pub exit: Option<i32>,
    /// A screenshot it took.
    pub image: Option<PathBuf>,
}

impl ToolOutput {
    /// It didn't run because someone (the person, or the policy) said no.
    pub fn refused(&self) -> bool {
        matches!(self.outcome, Outcome::Denied | Outcome::Refused)
    }
}

/// A call as the model made it.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub name: String,
    pub args: Value,
}

/// How a call is shown: what it does, to what, and for what.
#[derive(Clone, Debug, PartialEq)]
pub struct Described {
    pub icon: Icon,
    /// While it runs and once it has: "Running", "Ran".
    pub doing: &'static str,
    pub done: &'static str,
    /// The command, path, keys or app: shown in monospace when `code`.
    pub target: String,
    pub code: bool,
    /// The model's stated purpose, for an approval.
    pub purpose: Option<String>,
    pub kind: Kind,
}

/// What an approval would let it do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Command,
    RootCommand,
    /// Writing or editing a file: the change, as a unified diff.
    FileChange {
        path: String,
        diff: String,
    },
    Desktop,
    Other,
}

impl ToolCall {
    pub fn new(name: &str, args: Value) -> ToolCall {
        ToolCall { name: name.to_owned(), args }
    }

    fn arg(&self, key: &str) -> Option<&str> {
        self.args.get(key).and_then(Value::as_str)
    }

    fn num(&self, key: &str) -> Option<f64> {
        self.args.get(key).and_then(Value::as_f64)
    }

    pub fn describe(&self) -> Described {
        let purpose = self.arg("purpose").map(str::to_owned).filter(|p| !p.trim().is_empty());
        let d = |icon, doing, done, target: String, code| Described {
            icon,
            doing,
            done,
            target,
            code,
            purpose: purpose.clone(),
            kind: Kind::Other,
        };
        // A point, as the agent sends it (`at: {x, y}`) or flat (`x`, `y`).
        let at = |c: &ToolCall| {
            let p = c.args.get("at").unwrap_or(&c.args);
            match (p.get("x").and_then(Value::as_f64), p.get("y").and_then(Value::as_f64)) {
                (Some(x), Some(y)) => format!("{x:.0}, {y:.0}"),
                _ => String::new(),
            }
        };
        // A numbered element of a marked screenshot: `[3] "Day"`.
        let mark = |c: &ToolCall| match (c.num("mark"), c.arg("label")) {
            (Some(m), Some(l)) if !l.is_empty() => format!("[{m:.0}] “{l}”"),
            (Some(m), _) => format!("[{m:.0}]"),
            _ => at(c),
        };
        match self.name.as_str() {
            "run_command" => Described {
                kind: Kind::Command,
                ..d(Icon::SquareTerminal, "Running", "Ran", self.arg("command").unwrap_or("").to_owned(), true)
            },
            "acp_tool" => {
                let raw_title = self.arg("title").unwrap_or("Antigravity action");
                let kind = self.arg("kind").unwrap_or("other");
                let raw_detail = self.arg("detail").unwrap_or("");
                describe_acp(raw_title, kind, raw_detail)
            }
            "run_as_root" => Described {
                kind: Kind::RootCommand,
                ..d(
                    Icon::ShieldCheck,
                    "Running as administrator",
                    "Ran as administrator",
                    self.arg("command").unwrap_or("").to_owned(),
                    true,
                )
            },
            "read_file" => d(Icon::FileText, "Reading", "Read", self.arg("path").unwrap_or("").to_owned(), true),
            "system_usage" => d(Icon::Activity, "Looking at", "Looked at", "memory, processes and disks".into(), false),
            "write_file" => {
                let path = self.arg("path").unwrap_or("").to_owned();
                let diff = self
                    .arg("diff")
                    .map(str::to_owned)
                    .unwrap_or_else(|| crate::diff::unified("", self.arg("content").unwrap_or("")));
                Described {
                    kind: Kind::FileChange { path: path.clone(), diff },
                    ..d(Icon::Pencil, "Writing", "Wrote", path, true)
                }
            }
            "edit_file" => {
                let path = self.arg("path").unwrap_or("").to_owned();
                let diff = self.arg("diff").map(str::to_owned).unwrap_or_else(|| {
                    crate::diff::unified(self.arg("old").unwrap_or(""), self.arg("new").unwrap_or(""))
                });
                Described {
                    kind: Kind::FileChange { path: path.clone(), diff },
                    ..d(Icon::Pencil, "Changing", "Changed", path, true)
                }
            }
            "load_skill" => {
                d(Icon::BookOpen, "Reading notes on", "Read notes on", self.arg("name").unwrap_or("").to_owned(), false)
            }
            "remember" => {
                d(Icon::NotebookPen, "Remembering", "Remembered", self.arg("text").unwrap_or("").to_owned(), false)
            }
            "tag_memory" => d(Icon::Tag, "Tagging memory", "Tagged memory", self.arg("id").unwrap_or("").to_owned(), false),
            "forget" => d(Icon::NotebookPen, "Forgetting", "Forgot", self.arg("id").unwrap_or("").to_owned(), false),
            "recall_memory" => d(
                Icon::Search,
                "Searching memory for",
                "Searched memory for",
                self.arg("query").unwrap_or("").to_owned(),
                false,
            ),
            "update_state" => {
                let target = match (self.arg("scope"), self.arg("key")) {
                    (Some(s), Some(k)) => format!("{s}:{k}"),
                    _ => String::new(),
                };
                d(Icon::NotebookPen, "Updating state", "Updated state", target, false)
            }
            "memory_query" => d(
                Icon::Search,
                "Querying memory",
                "Queried memory",
                self.arg("sql").unwrap_or("").to_owned(),
                true,
            ),
            "memory_exec" => Described {
                purpose: self.arg("purpose").filter(|s| !s.is_empty()).map(str::to_owned),
                kind: Kind::Command,
                ..d(
                    Icon::HardDrive,
                    "Updating memory SQL",
                    "Updated memory SQL",
                    self.arg("sql").unwrap_or("").to_owned(),
                    true,
                )
            },
            "read_clipboard" => d(
                Icon::Copy,
                "Reading the clipboard",
                "Read the clipboard",
                String::new(),
                false,
            ),
            "screenshot" => Described {
                kind: Kind::Desktop,
                ..d(Icon::Camera, "Looking at the screen", "Looked at the screen", String::new(), false)
            },
            "look_at_screen" => Described {
                kind: Kind::Desktop,
                ..d(Icon::Camera, "Looking at the window", "Looked at the window", String::new(), false)
            },
            "zoom_screen" => {
                let target = match (self.num("x"), self.num("y"), self.num("width"), self.num("height")) {
                    (Some(x), Some(y), Some(w), Some(h)) => format!("({x:.0}, {y:.0}) {w:.0}×{h:.0}"),
                    _ => String::new(),
                };
                Described { kind: Kind::Desktop, ..d(Icon::Camera, "Zooming in on", "Zoomed in on", target, false) }
            }
            "list_windows" => Described {
                kind: Kind::Desktop,
                ..d(Icon::AppWindow, "Listing windows", "Listed the windows", String::new(), false)
            },
            "ui_elements" => Described {
                kind: Kind::Desktop,
                ..d(Icon::LayoutList, "Reading the window", "Read the window", String::new(), false)
            },
            "click" | "double_click" => Described {
                kind: Kind::Desktop,
                ..d(
                    Icon::MousePointer,
                    if self.name == "click" { "Clicking" } else { "Double-clicking" },
                    if self.name == "click" { "Clicked" } else { "Double-clicked" },
                    self.arg("target").map(str::to_owned).unwrap_or_else(|| at(self)),
                    false,
                )
            },
            "click_element" => {
                Described { kind: Kind::Desktop, ..d(Icon::MousePointer, "Clicking", "Clicked", mark(self), false) }
            }
            "type_into" => Described {
                kind: Kind::Desktop,
                ..d(
                    Icon::Keyboard,
                    "Typing into",
                    "Typed into",
                    format!("{} “{}”", mark(self), self.arg("text").unwrap_or("")),
                    false,
                )
            },
            "drag" => Described { kind: Kind::Desktop, ..d(Icon::Move, "Dragging", "Dragged", String::new(), false) },
            "scroll" => {
                Described { kind: Kind::Desktop, ..d(Icon::ArrowUpDown, "Scrolling", "Scrolled", at(self), false) }
            }
            "type_text" => Described {
                kind: Kind::Desktop,
                ..d(Icon::Keyboard, "Typing", "Typed", self.arg("text").unwrap_or("").to_owned(), true)
            },
            "key" => Described {
                kind: Kind::Desktop,
                ..d(Icon::Keyboard, "Pressing", "Pressed", self.arg("keys").unwrap_or("").to_owned(), true)
            },
            "open_app" => Described {
                kind: Kind::Desktop,
                ..d(Icon::AppWindow, "Opening", "Opened", self.arg("name").unwrap_or("").to_owned(), false)
            },
            "wait" => d(
                Icon::Hourglass,
                "Waiting",
                "Waited",
                self.num("seconds").map(|s| format!("{s:.0} s")).unwrap_or_default(),
                false,
            ),
            "apply_patch" => {
                let path = self.arg("path").unwrap_or("").to_owned();
                let diff = self.arg("diff").unwrap_or("").to_owned();
                Described {
                    kind: Kind::FileChange { path: path.clone(), diff },
                    ..d(Icon::Pencil, "Patching", "Patched", path, true)
                }
            }
            "str_replace_based_edit_tool" => {
                let cmd = self.arg("command").unwrap_or("edit");
                let path = self.arg("path").unwrap_or("").to_owned();
                let diff = self.arg("diff").unwrap_or("").to_owned();
                if cmd == "view" {
                    d(Icon::FileText, "Viewing", "Viewed", path, true)
                } else {
                    Described {
                        kind: Kind::FileChange { path: path.clone(), diff },
                        ..d(Icon::Pencil, "Editing", "Edited", path, true)
                    }
                }
            }
            "memory" => {
                let cmd = self.arg("command").unwrap_or("view");
                let path = self.arg("path").unwrap_or("/memories");
                d(Icon::NotebookPen, "Updating file memory", "Updated file memory", format!("{cmd} {path}"), false)
            }
            "computer" => Described {
                kind: Kind::Desktop,
                ..d(
                    Icon::MousePointer,
                    "Controlling desktop",
                    "Controlled desktop",
                    self.arg("action").unwrap_or("action").to_owned(),
                    false,
                )
            },
            "mcp_approval" => {
                let srv = self.arg("server_label").unwrap_or("mcp");
                let tool = self.arg("tool_name").unwrap_or("tool");
                Described {
                    kind: Kind::Command,
                    ..d(Icon::Plug, "Calling MCP tool", "Called MCP tool", format!("{srv}/{tool}"), true)
                }
            }
            "list_machines" => d(
                Icon::HardDrive,
                "Listing fleet machines",
                "Listed fleet machines",
                String::new(),
                false,
            ),
            "machine_telemetry" => {
                let target = self
                    .arg("machine")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|m| format!("[{m}] performance & PC life"))
                    .unwrap_or_else(|| "performance & PC life across machines".into());
                d(Icon::Activity, "Checking", "Checked", target, false)
            }
            "machine_run" => {
                let machine = self.arg("machine").unwrap_or("machine");
                let command = self.arg("command").unwrap_or("");
                Described {
                    kind: Kind::Command,
                    ..d(Icon::SquareTerminal, "Running", "Ran", format!("[{machine}] {command}"), true)
                }
            }
            "machine_read_file" => {
                let machine = self.arg("machine").unwrap_or("machine");
                let path = self.arg("path").unwrap_or("");
                d(Icon::FileText, "Reading", "Read", format!("[{machine}] {path}"), true)
            }
            "machine_write_file" => {
                let machine = self.arg("machine").unwrap_or("machine");
                let path = self.arg("path").unwrap_or("");
                let label = format!("[{machine}] {path}");
                let diff = self
                    .arg("diff")
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| crate::diff::unified("", self.arg("content").unwrap_or("")));
                Described {
                    kind: Kind::FileChange { path: label.clone(), diff },
                    ..d(Icon::Pencil, "Writing", "Wrote", label, true)
                }
            }
            "machine_edit_file" => {
                let machine = self.arg("machine").unwrap_or("machine");
                let path = self.arg("path").unwrap_or("");
                let label = format!("[{machine}] {path}");
                let diff = self
                    .arg("diff")
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        crate::diff::unified(self.arg("old").unwrap_or(""), self.arg("new").unwrap_or(""))
                    });
                Described {
                    kind: Kind::FileChange { path: label.clone(), diff },
                    ..d(Icon::Pencil, "Changing", "Changed", label, true)
                }
            }
            "machine_dispatch" => {
                let machine = self.arg("machine").unwrap_or("machine");
                let req = self.arg("request").unwrap_or("");
                Described {
                    kind: Kind::Command,
                    ..d(Icon::Cloud, "Dispatching to", "Dispatched to", format!("[{machine}] {req}"), false)
                }
            }
            "machine_session" => {
                let machine = self.arg("machine").unwrap_or("machine");
                let target = match self.arg("session_id").filter(|s| !s.is_empty()) {
                    Some(sid) => format!("[{machine}] {sid}"),
                    None => format!("[{machine}] sessions"),
                };
                d(Icon::LayoutList, "Inspecting", "Inspected", target, false)
            }
            "list_agents" => {
                d(Icon::Cloud, "Listing available models", "Listed available models", String::new(), false)
            }
            "delegate_task" => {
                let target = self.arg("target").unwrap_or("model");
                let task = self.arg("task").unwrap_or("");
                let label = if task.is_empty() { target.to_owned() } else { format!("{target}: {task}") };
                Described { kind: Kind::Command, ..d(Icon::Cloud, "Delegating to", "Delegated to", label, false) }
            }
            "link_pull_request" => {
                let target = self
                    .num("number")
                    .map(|n| format!("PR #{n}"))
                    .or_else(|| self.arg("url").map(str::to_owned))
                    .unwrap_or_else(|| "PR".into());
                d(Icon::GitPullRequest, "Linking", "Linked", target, false)
            }
            "link_issue" => {
                let target = self
                    .num("number")
                    .map(|n| format!("issue #{n}"))
                    .or_else(|| self.arg("url").map(str::to_owned))
                    .unwrap_or_else(|| "issue".into());
                d(Icon::CircleDot, "Linking", "Linked", target, false)
            }
            // A call the agent couldn't read: the tool it named.
            "invalid" => {
                d(Icon::CircleAlert, "Trying", "Couldn’t use", self.arg("name").unwrap_or("a tool").to_owned(), true)
            }
            other => d(Icon::Wrench, "Using", "Used", other.to_owned(), true),
        }
    }

    /// Whether it only looks: what a run of looking folds into one line
    /// ("Looked at 6 things"). Commands count when the policy let them run
    /// without asking, which it does only for read-only ones. Screenshots,
    /// notes and desktop actions show on their own.
    pub fn looks_only(&self, needs: &Approval) -> bool {
        if *needs != Approval::None {
            return false;
        }
        if self.name == "acp_tool" {
            return acp_is_looks_only(&self.args);
        }
        matches!(
            self.name.as_str(),
            "run_command"
                | "read_file"
                | "system_usage"
                | "load_skill"
                | "recall_memory"
                | "memory_query"
                | "read_clipboard"
                | "list_windows"
                | "ui_elements"
                | "list_machines"
                | "machine_telemetry"
                | "machine_run"
                | "machine_read_file"
                | "machine_session"
                | "list_agents"
                | "link_pull_request"
                | "link_issue"
        )
    }
}

fn acp_mcp_tool_name(title: &str) -> Option<&str> {
    let pos = title.find("mcp_tasuke_")?;
    let rest = &title[pos + "mcp_tasuke_".len()..];
    let len = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(rest.len());
    Some(&rest[..len])
}

fn clean_acp_detail(tool_name: Option<&str>, raw_detail: &str) -> String {
    let trimmed = raw_detail.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with('{')
        && let Ok(v) = serde_json::from_str::<Value>(trimmed)
    {
        let pick = |keys: &[&str]| -> Option<&str> {
            keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()))
        };
        if matches!(
            tool_name,
            Some("machine_run" | "machine_read_file" | "machine_write_file" | "machine_edit_file" | "machine_dispatch" | "machine_session")
        ) {
            let machine = pick(&["machine"]).unwrap_or("peer");
            let arg = pick(&["command", "path", "request", "session_id", "toolSummary"]).unwrap_or("");
            return if arg.is_empty() { format!("[{machine}]") } else { format!("[{machine}] {arg}") };
        }
        if tool_name == Some("delegate_task") {
            let target = pick(&["target"]).unwrap_or("model");
            let task = pick(&["task", "toolSummary"]).unwrap_or("");
            return if task.is_empty() { target.to_owned() } else { format!("{target}: {task}") };
        }
        if tool_name == Some("update_state")
            && let (Some(s), Some(k)) = (pick(&["scope"]), pick(&["key"]))
        {
            return format!("{s}:{k}");
        }
        if let Some(s) = pick(&["query", "sql", "name", "text", "id", "command", "path", "toolSummary"]) {
            return s.to_owned();
        }
    }
    trimmed.to_owned()
}

fn deduplicate_acp_target(title: &str, detail: &str) -> String {
    let t = title.trim();
    let d = detail.trim();
    if d.is_empty() || d == t {
        t.to_owned()
    } else if t.starts_with("File ") || t.is_empty() {
        d.to_owned()
    } else {
        format!("{t}: {d}")
    }
}

fn describe_acp(raw_title: &str, kind: &str, raw_detail: &str) -> Described {
    let make = |icon, doing, done, target: String, code, k| Described {
        icon,
        doing,
        done,
        target,
        code,
        purpose: None,
        kind: k,
    };
    if let Some(tool) = acp_mcp_tool_name(raw_title) {
        let clean = clean_acp_detail(Some(tool), raw_detail);
        return match tool {
            "search_conversations" => {
                make(Icon::Search, "Searching conversations for", "Searched conversations for", clean, false, Kind::Other)
            }
            "recall_memory" => {
                make(Icon::Search, "Searching memory for", "Searched memory for", clean, false, Kind::Other)
            }
            "memory_query" => make(Icon::Search, "Querying memory", "Queried memory", clean, true, Kind::Other),
            "system_usage" => make(
                Icon::Activity,
                "Looking at",
                "Looked at",
                "memory, processes and disks".into(),
                false,
                Kind::Other,
            ),
            "load_skill" => make(Icon::BookOpen, "Reading notes on", "Read notes on", clean, false, Kind::Other),
            "read_clipboard" => make(Icon::Copy, "Reading the clipboard", "Read the clipboard", String::new(), false, Kind::Other),
            "look_at_screen" => {
                make(Icon::Camera, "Looking at the window", "Looked at the window", String::new(), false, Kind::Desktop)
            }
            "zoom_screen" => make(Icon::Camera, "Zooming in on", "Zoomed in on", clean, false, Kind::Desktop),
            "remember" => make(Icon::NotebookPen, "Remembering", "Remembered", clean, false, Kind::Other),
            "forget" => make(Icon::NotebookPen, "Forgetting", "Forgot", clean, false, Kind::Other),
            "tag_memory" => make(Icon::Tag, "Tagging memory", "Tagged memory", clean, false, Kind::Other),
            "update_state" => make(Icon::NotebookPen, "Updating state", "Updated state", clean, false, Kind::Other),
            "memory_exec" => {
                make(Icon::HardDrive, "Updating memory SQL", "Updated memory SQL", clean, true, Kind::Command)
            }
            "list_machines" => {
                make(Icon::HardDrive, "Listing fleet machines", "Listed fleet machines", String::new(), false, Kind::Other)
            }
            "machine_telemetry" => make(
                Icon::Activity,
                "Checking",
                "Checked",
                if clean.is_empty() { "performance & PC life across machines".into() } else { format!("{clean} performance & PC life") },
                false,
                Kind::Other,
            ),
            "machine_run" => make(Icon::SquareTerminal, "Running", "Ran", clean, true, Kind::Command),
            "machine_read_file" => make(Icon::FileText, "Reading", "Read", clean, true, Kind::Other),
            "machine_write_file" => make(Icon::Pencil, "Writing", "Wrote", clean, true, Kind::Other),
            "machine_edit_file" => make(Icon::Pencil, "Changing", "Changed", clean, true, Kind::Other),
            "machine_dispatch" => make(Icon::Cloud, "Dispatching to", "Dispatched to", clean, false, Kind::Command),
            "machine_session" => make(Icon::LayoutList, "Inspecting", "Inspected", clean, false, Kind::Other),
            "list_agents" => {
                make(Icon::Cloud, "Listing available models", "Listed available models", String::new(), false, Kind::Other)
            }
            "delegate_task" => make(Icon::Cloud, "Delegating to", "Delegated to", clean, false, Kind::Command),
            "pr_failed_logs" => make(
                Icon::FileText,
                "Reading failing CI logs",
                "Read failing CI logs",
                clean,
                false,
                Kind::Other,
            ),
            "link_pull_request" => {
                make(Icon::GitPullRequest, "Linking PR", "Linked PR", clean, false, Kind::Other)
            }
            "link_issue" => make(Icon::CircleDot, "Linking issue", "Linked issue", clean, false, Kind::Other),
            other => make(
                Icon::Wrench,
                "Using",
                "Used",
                if clean.is_empty() { other.to_owned() } else { format!("{other}: {clean}") },
                false,
                Kind::Other,
            ),
        };
    }

    let detail = clean_acp_detail(None, raw_detail);
    match kind {
        "execute" => {
            let cmd = if detail.is_empty() || raw_title.len() >= detail.len() { raw_title.trim() } else { detail.trim() };
            let target = if cmd == detail.trim() || detail.is_empty() { cmd.to_owned() } else { deduplicate_acp_target(raw_title, &detail) };
            make(Icon::SquareTerminal, "Running", "Ran", target, true, Kind::Command)
        }
        "read" => {
            let target = if !detail.is_empty() && raw_title.starts_with("File ") {
                detail
            } else {
                deduplicate_acp_target(raw_title.strip_prefix("File ").unwrap_or(raw_title), &detail)
            };
            make(Icon::FileText, "Reading", "Read", target, true, Kind::Other)
        }
        "search" => {
            make(Icon::Search, "Searching", "Searched", deduplicate_acp_target(raw_title, &detail), false, Kind::Other)
        }
        "edit" | "write" => {
            let target = if !detail.is_empty() && raw_title.starts_with("File ") {
                detail
            } else {
                deduplicate_acp_target(raw_title.strip_prefix("File ").unwrap_or(raw_title), &detail)
            };
            make(Icon::Pencil, "Editing", "Edited", target, true, Kind::Other)
        }
        _ => {
            let target = deduplicate_acp_target(raw_title, &detail);
            make(Icon::Cloud, "Running", "Ran", target, !detail.is_empty(), Kind::Other)
        }
    }
}

fn acp_is_looks_only(args: &Value) -> bool {
    if let Some(b) = args.get("read_only").and_then(Value::as_bool) {
        return b;
    }
    let kind = args.get("kind").and_then(Value::as_str).unwrap_or("");
    if matches!(kind, "read" | "search" | "fetch" | "think") {
        return true;
    }
    let title = args.get("title").and_then(Value::as_str).unwrap_or("");
    if let Some(tool) = acp_mcp_tool_name(title) {
        if matches!(
            tool,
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
                | "list_agents"
                | "pr_failed_logs"
                | "link_pull_request"
                | "link_issue"
        ) {
            return true;
        }
        return false;
    }
    #[cfg(feature = "live")]
    if kind == "execute" {
        let detail = args.get("detail").and_then(Value::as_str).unwrap_or("");
        let cmd = if !detail.trim().is_empty() && title.trim().is_empty() { detail } else { title };
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
        return !cmd.trim().is_empty()
            && tasuke_agent::policy::classify_command(cmd, &home) == tasuke_agent::Approval::None;
    }
    false
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn known_tools_are_put_in_words() {
        let c = ToolCall::new("run_command", json!({"command": "wpctl status", "purpose": "See the sound devices"}));
        let d = c.describe();
        assert_eq!((d.done, d.target.as_str(), d.code), ("Ran", "wpctl status", true));
        assert_eq!(d.purpose.as_deref(), Some("See the sound devices"));
        assert_eq!(d.kind, Kind::Command);
        assert_eq!(
            ToolCall::new("run_as_root", json!({"command": "nixos-rebuild switch"})).describe().kind,
            Kind::RootCommand
        );
        let edit = ToolCall::new("edit_file", json!({"path": "/home/u/a.conf", "old": "a = 1\n", "new": "a = 2\n"}))
            .describe();
        let Kind::FileChange { path, diff } = edit.kind else { panic!() };
        assert_eq!(path, "/home/u/a.conf");
        assert!(diff.contains("-a = 1") && diff.contains("+a = 2"), "{diff}");
        // A tool the window doesn't know still shows, by its name.
        assert_eq!(ToolCall::new("frobnicate", json!({})).describe().target, "frobnicate");

        let mrun = ToolCall::new(
            "machine_run",
            json!({"machine": "mini8600", "command": "uptime", "purpose": "check"}),
        )
        .describe();
        assert_eq!(mrun.kind, Kind::Command);
        assert_eq!(mrun.target, "[mini8600] uptime");

        let medit = ToolCall::new(
            "machine_edit_file",
            json!({"machine": "sekka-5090", "path": "/etc/hosts", "old": "a", "new": "b", "diff": "-a\n+b\n"}),
        )
        .describe();
        let Kind::FileChange { path, diff } = medit.kind else { panic!() };
        assert_eq!(path, "[sekka-5090] /etc/hosts");
        assert_eq!(diff, "-a\n+b\n");
    }

    #[test]
    fn acp_tools_describe_cleanly_and_classify_reads_for_folding() {
        let search = ToolCall::new(
            "acp_tool",
            json!({
                "title": "Run mcp_tasuke_search_conversations",
                "kind": "other",
                "detail": r#"{"query":"naming convention","toolSummary":"Search conversations"}"#,
            }),
        );
        let d = search.describe();
        assert_eq!(d.done, "Searched conversations for");
        assert_eq!(d.target, "naming convention");
        assert!(search.looks_only(&Approval::None));

        let mem = ToolCall::new(
            "acp_tool",
            json!({"title": "mcp_tasuke_remember", "kind": "other", "detail": "Uses fish", "read_only": false}),
        );
        assert_eq!(mem.describe().done, "Remembered");
        assert!(!mem.looks_only(&Approval::None));

        let exec = ToolCall::new(
            "acp_tool",
            json!({"title": "ls -la /tmp", "kind": "execute", "detail": "ls -la /tmp", "read_only": true}),
        );
        let ed = exec.describe();
        assert_eq!((ed.done, ed.target.as_str(), ed.code), ("Ran", "ls -la /tmp", true));
        assert!(exec.looks_only(&Approval::None));
        assert!(!exec.looks_only(&Approval::Ask { reason: "confirm".into() }));

        let read = ToolCall::new(
            "acp_tool",
            json!({"title": "File apps/tasuke/src/session.rs", "kind": "read", "detail": "/home/u/session.rs", "read_only": true}),
        );
        let rd = read.describe();
        assert_eq!((rd.done, rd.target.as_str()), ("Read", "/home/u/session.rs"));
        assert!(read.looks_only(&Approval::None));
    }
}

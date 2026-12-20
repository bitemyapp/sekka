//! The tools: what the model is offered (by mode), how its arguments are
//! checked into a [`ToolCall`], what each needs before it runs, and
//! running it.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::desktop::Desktop;
use crate::event::{Approval, MouseButton, ScreenPoint, ToolCall, ToolOutput, ToolStatus};
use crate::exec;
use crate::ids::{MarkId, NoteId};
use crate::memory::Memory;
use crate::options::{Options, home_dir};
use crate::policy;

const DEFAULT_TIMEOUT: u32 = 60;
const MAX_TIMEOUT: u32 = 300;
const READ_LINES: u64 = 400;

fn function(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({"type": "function", "function": {
        "name": name, "description": description,
        "parameters": {"type": "object", "properties": properties, "required": required}}})
}

/// The tools offered for these options, in a stable order (the prompt cache).
pub(crate) fn schemas(o: &Options, screen: (u32, u32)) -> Vec<Value> {
    let mut t = Vec::new();
    let g = &o.tools.generic;
    let shell_tools = !o.desktop_only;
    let purpose = json!({"type": "string",
        "description": "Why, in a few plain words the person sees, e.g. \"See why the sound service stopped\"."});
    let timeout = json!({"type": "integer", "description": "Seconds before it is stopped (default 60, at most 300)."});
    if shell_tools {
        if g.run_command {
            let mode = o.effective_permission_mode();
            t.push(function(
                "run_command",
                if o.act && mode != tasuke_models::PermissionMode::Manual {
                    "Run a bash command as the user and get its exit status and output (stdout and stderr, cut when long). \
                     No terminal and no input: use non-interactive flags (--no-pager). Automatic command permission is on: \
                     non-refused commands run at once."
                } else if o.act {
                    "Run a bash command as the user and get its exit status and output (stdout and stderr, cut when long). \
                     No terminal and no input: use non-interactive flags (--no-pager). Commands that only look run at once; \
                     anything that may change something waits for the person's approval."
                } else {
                    "Run a bash command as the user and get its exit status and output (stdout and stderr, cut when long). \
                     No terminal and no input: use non-interactive flags (--no-pager). Only commands that look run: Act is off."
                },
                json!({"command": {"type": "string", "description": "The bash command line."}, "purpose": purpose, "timeout": timeout}),
                &["command", "purpose"],
            ));
        }
        if o.act && g.run_as_root {
            t.push(function(
                "run_as_root",
                "Run a bash command as root (administrator): for system services, system files and logs only root can \
                 read. It starts in / with HOME=/root; use absolute paths for the person's files. \
                 The person approves it and then enters their password.",
                json!({"command": {"type": "string", "description": "The bash command line."}, "purpose": purpose, "timeout": timeout}),
                &["command", "purpose"],
            ));
        }
        if g.read_file {
            t.push(function(
                "read_file",
                "Read a text file, up to 400 lines at a time.",
                json!({"path": {"type": "string", "description": "Absolute, or relative to the home folder; ~ works."},
                   "offset": {"type": "integer", "description": "The first line to read, from 1."},
                   "limit": {"type": "integer", "description": "How many lines (at most 400)."}}),
                &["path"],
            ));
        }
        if g.system_usage {
            t.push(function(
                "system_usage",
                "See what is using this computer, every figure labelled: memory in all and available, the processes \
                 using the most memory and processor time (with pid and user), and each disk's free space. Use it \
                 rather than free, ps, top or df, whose bare columns are easy to misread.",
                json!({}),
                &[],
            ));
        }
        if o.act && g.write_file {
            t.push(function(
                "write_file",
                "Create a file or replace its whole content. The person sees the change and approves it.",
                json!({"path": {"type": "string"}, "content": {"type": "string"}}),
                &["path", "content"],
            ));
        }
        if o.act && g.edit_file {
            t.push(function(
                "edit_file",
                "Replace one exact piece of text in a file (it must occur once). The person sees the change and approves it.",
                json!({"path": {"type": "string"}, "old": {"type": "string", "description": "The exact text to replace."},
                   "new": {"type": "string", "description": "What replaces it."}}),
                &["path", "old", "new"],
            ));
        }
    }
    if !o.skills.is_empty() && g.load_skill {
        let names: Vec<&str> = o.skills.index().iter().map(|s| s.name.as_str()).collect();
        t.push(function(
            "load_skill",
            "Read one of the guides to this computer (listed in your instructions) before answering or acting in its area.",
            json!({"name": {"type": "string", "enum": names},
                   "section": {"type": "string", "description": "Optional: a heading in that guide, to read only that part."}}),
            &["name"],
        ));
    }
    if g.search_conversations {
        t.push(function(
            "search_conversations",
            "Search the person's earlier conversations with you: what they asked, what was found, and what was \
             changed. Use it when they say it happened again or ask what was done before.",
            json!({"query": {"type": "string", "description": "A few words: a service, a file, a symptom."}}),
            &["query"],
        ));
    }
    if g.memory_notes {
        t.push(function(
            "remember",
            "Keep a short note in persistent memory for future conversations: something the person told you about \
             themselves, their preferences, a game or project, or this computer. Supports global memories (default when \
             no projects/sessions are passed), project-scoped memories, or multi-session memories. Never secrets.",
            json!({
                "text": {"type": "string"},
                "category": {"type": "string", "description": "Optional short category such as general, preference, system, game, or project."},
                "tags": {"type": "array", "items": {"type": "string"}, "description": "Optional short search tags."},
                "pinned": {"type": "boolean", "description": "Pin so this note always stays in the prompt context."},
                "global": {"type": "boolean", "description": "True for a global memory available in every session; false to scope strictly to listed projects/sessions (defaults to true when projects and sessions are empty)."},
                "projects": {"type": "array", "items": {"type": "string"}, "description": "Optional project slug(s) this memory belongs to (use \"current\" for the active session's project)."},
                "sessions": {"type": "array", "items": {"type": "string"}, "description": "Optional session ID(s) this memory is relevant to (use \"current\" for this session; may list multiple sessions)."}
            }),
            &["text"],
        ));
        t.push(function(
            "tag_memory",
            "Add or remove project or session tags on an existing memory note (e.g. share a memory across multiple \
             sessions/projects, or promote/demote global visibility).",
            json!({
                "id": {"type": "string", "description": "Note id such as m3."},
                "add_projects": {"type": "array", "items": {"type": "string"}, "description": "Project slug(s) to add (\"current\" for active project)."},
                "remove_projects": {"type": "array", "items": {"type": "string"}, "description": "Project slug(s) to remove."},
                "add_sessions": {"type": "array", "items": {"type": "string"}, "description": "Session ID(s) to tag (\"current\" for this session)."},
                "remove_sessions": {"type": "array", "items": {"type": "string"}, "description": "Session ID(s) to remove."},
                "global": {"type": "boolean", "description": "Optional: set true to make global across all sessions, or false to keep scoped."}
            }),
            &["id"],
        ));
        t.push(function("forget", "Remove a note by its id (like m3).", json!({"id": {"type": "string"}}), &["id"]));
        t.push(function(
            "recall_memory",
            "Full-text search persistent memory notes by keyword, topic, category, project, session, or scope. \
             Defaults to scope=\"all\" so you can search global, project, and session memories at will. Pass query=\"*\" to list.",
            json!({
                "query": {"type": "string", "description": "Keywords to search for (or \"*\" to list notes matching filters)."},
                "category": {"type": "string", "description": "Optional category filter."},
                "scope": {"type": "string", "enum": ["all", "global", "project", "session", "relevant"], "description": "Which memory scope to search (default \"all\")."},
                "project": {"type": "string", "description": "Optional project slug filter (or \"current\" for the active session's project)."},
                "session": {"type": "string", "description": "Optional session ID filter (or \"current\" for this session)."},
                "limit": {"type": "integer", "description": "Maximum notes to return (default 8, max 20)."}
            }),
            &["query"],
        ));
        t.push(function(
            "update_state",
            "Save or update a compact live working-state fact (for example scope=\"wow\", key=\"character\", \
             value=\"Level 34 Frost Mage in STV\"). Pass an empty value to clear it.",
            json!({
                "scope": {"type": "string", "description": "Short topic or app scope (e.g. wow, project, desktop)."},
                "key": {"type": "string", "description": "Short key within the scope (e.g. character, quest, goal)."},
                "value": {"type": "string", "description": "Concise current value, or empty string to clear."}
            }),
            &["scope", "key", "value"],
        ));
    }
    if g.memory_sql {
        t.push(function(
            "memory_query",
            "Run a read-only SQLite SELECT query against Tasuke's persistent memory database (`notes`, `kv_state`, \
             `_tasuke_note_history`, `_tasuke_state_history`, `_tasuke_audit`, `sqlite_master`, and any custom tables \
             you created). Supports joins, CTEs, aggregations, JSON1, FTS5 MATCH, and linear-time REGEXP.",
            json!({
                "sql": {"type": "string", "description": "Single read-only SQLite SELECT/WITH query."}
            }),
            &["sql"],
        ));
        t.push(function(
            "memory_exec",
            "Create or update structured SQLite tables, indexes, views, or FTS5 virtual tables in Tasuke's persistent \
             memory database (e.g. quests, characters, projects, logs). Core `notes`, `kv_state`, and `_tasuke_*` \
             history tables are read-only here (use remember/forget/update_state for them). Destructive SQL (DROP, \
             ALTER, DELETE, or bulk UPDATE) asks the person to approve and saves an automatic safety snapshot first. \
             Never store secrets.",
            json!({
                "sql": {"type": "string", "description": "One or more SQLite DDL/DML statements executed atomically."},
                "purpose": {"type": "string", "description": "Short plain-English reason for this memory schema/data change."}
            }),
            &["sql"],
        ));
    }
    if o.clipboard && g.clipboard {
        t.push(function(
            "read_clipboard",
            "Read text currently on the person's clipboard (read-only; e.g. pasted game/addon exports, logs, or snippets). \
             Supports character-offset pagination for large exports. Never store passwords or secrets from the clipboard.",
            json!({
                "offset": {"type": "integer", "description": "0-based character offset to start reading from (default 0)."},
                "max_chars": {"type": "integer", "description": "Maximum characters to return (default 32000, max 128000)."}
            }),
            &[],
        ));
    }
    if o.screen_vision && o.vision && g.screen_vision {
        t.push(function(
            "look_at_screen",
            "Inspect the person's active window (or full screen) as a compact overview image (read-only; no input). \
             Reuses a fresh pre-captured frame when available unless fresh is true.",
            json!({
                "target": {"type": "string", "enum": ["window", "screen"], "description": "Active window (default) or full primary display."},
                "fresh": {"type": "boolean", "description": "Set true to force a new capture instead of reusing a recent preflight frame."}
            }),
            &[],
        ));
        t.push(function(
            "zoom_screen",
            "Crop a rectangle from the latest screen capture at crisp 1:1 native resolution to read small text \
             (tooltips, quest logs, stats, error dialogs). Coordinates are pixels in the latest overview image.",
            json!({
                "x": {"type": "integer", "description": "Left edge in overview pixels."},
                "y": {"type": "integer", "description": "Top edge in overview pixels."},
                "width": {"type": "integer", "description": "Crop width in overview pixels."},
                "height": {"type": "integer", "description": "Crop height in overview pixels."}
            }),
            &["x", "y", "width", "height"],
        ));
    }
    if o.desktop_control && g.desktop_control {
        let doc = o.coords.describe(screen.0, screen.1);
        let xy = json!({"x": {"type": "number", "description": doc}, "y": {"type": "number", "description": "See x."}});
        let with = |extra: Value| {
            let mut m = xy.as_object().cloned().unwrap_or_default();
            if let Value::Object(e) = extra {
                m.extend(e);
            }
            Value::Object(m)
        };
        if o.vision {
            t.push(function("screenshot", "Look at the screen again.", json!({}), &[]));
        }
        t.push(function("ui_elements", "List the windows and the numbered controls on screen.", json!({}), &[]));
        if o.act {
            if o.set_of_marks {
                t.push(function(
                    "click_element",
                    "Click a numbered control (its number from the screenshot or the list).",
                    json!({"mark": {"type": "integer"}}),
                    &["mark"],
                ));
                t.push(function(
                    "type_into",
                    "Click a numbered text field, then type text into it.",
                    json!({"mark": {"type": "integer"}, "text": {"type": "string"}}),
                    &["mark", "text"],
                ));
            }
            t.push(function(
                "click",
                "Move the pointer to a point and click.",
                with(json!({"button": {"type": "string", "enum": ["left", "right", "middle"]},
                            "count": {"type": "integer", "description": "2 for a double click."}})),
                &["x", "y"],
            ));
            t.push(function(
                "drag",
                "Press the left button at one point, move to another and release.",
                with(json!({"to_x": {"type": "number"}, "to_y": {"type": "number"}})),
                &["x", "y", "to_x", "to_y"],
            ));
            t.push(function(
                "scroll",
                "Scroll at a point: positive lines scroll down, negative up.",
                with(json!({"lines": {"type": "number"}})),
                &["x", "y", "lines"],
            ));
            t.push(function(
                "type_text",
                "Type text into whatever has the keyboard focus (ASCII only).",
                json!({"text": {"type": "string"}}),
                &["text"],
            ));
            t.push(function(
                "key",
                "Press a key or chord: return, escape, tab, backspace, up, down, f1…f12, or a chord like super+space \
                 (the command palette), super+q (quit an app), super+w (close a window), ctrl+a.",
                json!({"keys": {"type": "string"}}),
                &["keys"],
            ));
            t.push(function(
                "open_app",
                "Open an app by its name in the Toolchest (Settings, Files, Notes, Terminal, Logs, Calculator…).",
                json!({"name": {"type": "string"}}),
                &["name"],
            ));
        }
        t.push(function(
            "wait",
            "Wait for the screen to settle (seconds, at most 10).",
            json!({"seconds": {"type": "number"}}),
            &["seconds"],
        ));
    }
    if o.fleet.is_some() && g.machines && !o.desktop_only {
        let machine_arg = json!({"type": "string", "description": "Target machine name or host from list_machines."});
        let project_arg = json!({"type": "string", "description": "Optional project id on the target machine."});
        t.push(function(
            "list_machines",
            "Discover your other Sekka machines on the network: online/reachability status, whether a model is configured (or tools-only), GPU/RAM hardware, projects, and active turns.",
            json!({}),
            &[],
        ));
        t.push(function(
            "machine_telemetry",
            "Compare live performance (CPU usage/temp/load, RAM/swap, GPU utilization/VRAM/temp/power, mounted disk space) and hardware life (NVMe/SATA SMART wear %, TBW, power-on hours, cycles, errors, laptop battery health/cycles, uptime) across this computer and your reachable Sekka machines in one call.",
            json!({
                "machine": {"type": "string", "description": "Optional machine name from list_machines (or \"local\" for this computer). Omit to compare this computer and all reachable machines at once."},
                "refresh": {"type": "boolean", "description": "Bypass cached SMART/battery readings for a fresh probe (default false)."},
            }),
            &[],
        ));
        t.push(function(
            "machine_run",
            "Run a sandboxed bash command on another Sekka machine (works even if that machine has no model configured; never runs as root). Read-only commands run under that machine's policy; changes ask the person first.",
            json!({
                "machine": machine_arg.clone(),
                "command": {"type": "string", "description": "The bash command line to execute on that machine."},
                "purpose": purpose,
                "timeout": timeout,
                "project": project_arg.clone(),
            }),
            &["machine", "command", "purpose"],
        ));
        t.push(function(
            "machine_read_file",
            "Read a text file on another Sekka machine, up to 400 lines at a time. Supports ~ expanded on that machine.",
            json!({
                "machine": machine_arg.clone(),
                "path": {"type": "string", "description": "Path on the target machine (absolute, ~/, or relative to home)."},
                "offset": {"type": "integer", "description": "The first line to read, from 1."},
                "limit": {"type": "integer", "description": "How many lines (at most 400)."},
                "project": project_arg.clone(),
            }),
            &["machine", "path"],
        ));
        if o.act {
            t.push(function(
                "machine_write_file",
                "Create or replace a file on another Sekka machine. The target computes the diff and the person approves it.",
                json!({
                    "machine": machine_arg.clone(),
                    "path": {"type": "string", "description": "Path on the target machine."},
                    "content": {"type": "string"},
                    "project": project_arg.clone(),
                }),
                &["machine", "path", "content"],
            ));
            t.push(function(
                "machine_edit_file",
                "Replace one exact piece of text in a file on another Sekka machine (it must occur once). The target computes the diff and the person approves it.",
                json!({
                    "machine": machine_arg.clone(),
                    "path": {"type": "string", "description": "Path on the target machine."},
                    "old": {"type": "string", "description": "The exact text to replace."},
                    "new": {"type": "string", "description": "What replaces it."},
                    "project": project_arg.clone(),
                }),
                &["machine", "path", "old", "new"],
            ));
        }
        t.push(function(
            "machine_dispatch",
            "Start a full autonomous Tasuke turn on another Sekka machine that has a model configured (for long builds or unattended tasks). Use machine_run / machine_read_file / machine_write_file / machine_edit_file when the machine has no model.",
            json!({
                "machine": machine_arg.clone(),
                "request": {"type": "string", "description": "The prompt or task to send to that machine's Tasuke daemon."},
                "session_id": {"type": "string", "description": "Optional remote conversation id to continue."},
                "project": project_arg,
                "act": {"type": "boolean", "description": "Allow state-changing actions on the target (defaults to your current Act setting)."},
                "wait": {"type": "boolean", "description": "Wait for the turn to settle or request approval (default true)."},
                "timeout": {"type": "integer", "description": "Seconds to wait when wait=true (default 120, range 5..300)."},
            }),
            &["machine", "request"],
        ));
        t.push(function(
            "machine_session",
            "List saved conversations on another Sekka machine, or read the transcript summary of a specific session_id.",
            json!({
                "machine": machine_arg,
                "session_id": {"type": "string", "description": "Optional session id to inspect; omit to list recent sessions."},
            }),
            &["machine"],
        ));
    }
    if g.subagents && o.delegation_depth < o.max_delegation_depth {
        t.push(function(
            "list_agents",
            "List connected local and cloud models available for `delegate_task`, along with this turn's permission ceiling.",
            json!({}),
            &[],
        ));
        t.push(function(
            "delegate_task",
            "Delegate a self-contained subtask to another connected local or cloud model (`anthropic/<id>`, `openai/<id>`, `google/<id>`, or `local/<id>`). The child receives only `task` (no parent history) and is capped at this chat's permissions. Only call another provider/model when the user asks or a distinct specialist review genuinely helps.",
            json!({
                "target": {"type": "string", "description": "Model target such as `anthropic/claude-opus-5-5`, `google/gemini-4-neon-high`, `openai/gpt-6.2-sol`, or `local/<id>`. Call `list_agents` first if unsure."},
                "task": {"type": "string", "description": "Self-contained instructions and any necessary context for the child agent."},
                "role": {"type": "string", "enum": ["implementation", "research", "review", "test", "general"], "description": "Optional role hint."},
                "act": {"type": "boolean", "description": "Allow non-destructive file edits/commands in the child (default false; never allowed when this chat's Act is off)."},
                "effort": {"type": "string", "enum": ["low", "medium", "high", "max"], "description": "Optional thinking/reasoning effort override."},
                "isolation": {"type": "string", "enum": ["shared", "worktree"], "description": "`shared` (default): parent directory. `worktree`: detached temporary git worktree off HEAD."},
                "timeout_seconds": {"type": "integer", "description": "Wall-clock timeout in seconds (default 180, range 10..600)."},
            }),
            &["target", "task"],
        ));
    }
    if g.run_command && o.working_dir.is_some() {
        t.push(function(
            "pr_failed_logs",
            "Fetch failing GitHub PR check names and truncated `--log-failed` excerpts from GitHub Actions using the local `gh` CLI (read-only).",
            json!({
                "pr": {"type": "string", "description": "Optional PR number or GitHub PR URL; omit to inspect the current branch's PR."},
            }),
            &[],
        ));
    }
    if o.session.is_some() {
        t.push(function(
            "link_pull_request",
            "Link a pull / merge request to this conversation so Tasuke shows it as a clickable badge on the sidebar card. Pass `url` or `number`.",
            json!({
                "url": {"type": "string", "description": "Full PR/MR URL (e.g. https://github.com/owner/repo/pull/570)."},
                "number": {"type": "integer", "minimum": 1, "description": "PR number when no full URL is passed."},
                "repo": {"type": "string", "description": "Optional owner/repo slug (e.g. bitemyapp/sekka)."},
                "state": {"type": "string", "enum": ["open", "draft", "merged", "closed"], "description": "Optional PR state (defaults to open)."},
            }),
            &[],
        ));
        t.push(function(
            "link_issue",
            "Link a tracker issue to this conversation so Tasuke shows it as a clickable badge on the sidebar card. Pass `url` or `number`.",
            json!({
                "url": {"type": "string", "description": "Full issue URL (e.g. https://github.com/owner/repo/issues/569)."},
                "number": {"type": "integer", "minimum": 1, "description": "Issue number when no full URL is passed."},
                "repo": {"type": "string", "description": "Optional owner/repo slug (e.g. bitemyapp/sekka)."},
                "state": {"type": "string", "enum": ["open", "closed"], "description": "Optional issue state (defaults to open)."},
            }),
            &[],
        ));
    }
    t
}

/// The names of the tools offered (generic schemas only).
pub(crate) fn names(schemas: &[Value]) -> Vec<String> {
    schemas.iter().filter_map(|s| s.pointer("/function/name")?.as_str().map(str::to_owned)).collect()
}

/// All tool names accepted by [`parse`] for this turn: generic function tools
/// plus enabled client-executed provider-native tools (OpenAI / Anthropic).
pub(crate) fn accepted_names(o: &Options, schemas: &[Value]) -> Vec<String> {
    let mut out = names(schemas);
    match o.provider {
        Some(tasuke_models::CloudProvider::OpenAi) => {
            if o.tools.openai.local_shell {
                out.push("__openai_local_shell".into());
                out.push("__openai_shell".into());
            }
            if o.tools.openai.apply_patch && o.act {
                out.push("__openai_apply_patch".into());
            }
            if o.tools.openai.computer_use && o.desktop_control && o.act {
                out.push("__openai_computer".into());
            }
            if o.tools.openai.mcp {
                out.push("__openai_mcp_approval".into());
            }
        }
        Some(tasuke_models::CloudProvider::Anthropic) => {
            if o.tools.anthropic.bash {
                out.push("bash".into());
            }
            if o.tools.anthropic.text_editor {
                out.push("str_replace_based_edit_tool".into());
            }
            if o.tools.anthropic.memory {
                out.push("memory".into());
            }
            if o.tools.anthropic.computer && o.desktop_control && o.act {
                out.push("computer".into());
            }
        }
        Some(tasuke_models::CloudProvider::Google) | None => {}
    }
    out
}

fn invalid(name: &str, arguments: &str, error: impl Into<String>) -> ToolCall {
    ToolCall::Invalid { name: name.to_owned(), arguments: arguments.to_owned(), error: error.into() }
}

fn text_arg(args: &Map<String, Value>, key: &str) -> Option<String> {
    match args.get(key)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn string_list_arg(args: &Map<String, Value>, key: &str) -> Vec<String> {
    match args.get(key) {
        Some(Value::Array(items)) => items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        Some(Value::String(s)) => s
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn resolve_project_refs(items: &[String], current_project: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    for raw in items {
        let val = if raw.trim().eq_ignore_ascii_case("current") {
            let Some(p) = current_project else { continue };
            p.to_owned()
        } else {
            raw.trim().to_owned()
        };
        if !val.is_empty() && !out.contains(&val) {
            out.push(val);
        }
    }
    out
}

fn resolve_session_refs(items: &[String], current_session: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    for raw in items {
        let val = if raw.trim().eq_ignore_ascii_case("current") {
            let Some(s) = current_session else { continue };
            s.to_owned()
        } else {
            raw.trim().to_owned()
        };
        if !val.is_empty() && !out.contains(&val) {
            out.push(val);
        }
    }
    out
}

fn format_recalled_note(n: &crate::memory::Note) -> String {
    let mut meta = vec![n.id.as_str().to_owned(), n.category.clone()];
    meta.push(if n.global { "global".to_owned() } else { "scoped".to_owned() });
    for p in &n.projects {
        meta.push(format!("@{p}"));
    }
    if !n.sessions.is_empty() {
        meta.push(format!("sessions:{}", n.sessions.join(",")));
    }
    for t in &n.tags {
        meta.push(format!("#{t}"));
    }
    format!("- [{}] {}", meta.join(" "), n.text)
}

fn number_arg(args: &Map<String, Value>, key: &str) -> Option<f64> {
    match args.get(key)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// `~`, `~/x` and relative paths, against the home folder.
pub(crate) fn expand_path(raw: &str, home: &Path) -> PathBuf {
    let raw = raw.trim();
    if raw == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return home.join(rest);
    }
    let p = PathBuf::from(raw);
    if p.is_absolute() { p } else { home.join(p) }
}

/// Parse the model's call into a typed one (or an `Invalid` saying why).
pub(crate) fn parse(name: &str, arguments: &str, offered: &[String], desktop: &Desktop<'_>) -> ToolCall {
    if !offered.iter().any(|n| n == name) {
        return invalid(
            name,
            arguments,
            format!("there is no tool named {name:?}; the tools are: {}", offered.join(", ")),
        );
    }
    let args: Map<String, Value> = if arguments.trim().is_empty() {
        Map::new()
    } else {
        match serde_json::from_str::<Value>(arguments) {
            Ok(Value::Object(m)) => m,
            // Some templates double-encode the arguments.
            Ok(Value::String(s)) => match serde_json::from_str::<Value>(&s) {
                Ok(Value::Object(m)) => m,
                _ => return invalid(name, arguments, "the arguments must be a JSON object"),
            },
            _ => return invalid(name, arguments, "the arguments must be a JSON object"),
        }
    };
    let need = |key: &str| text_arg(&args, key).ok_or_else(|| format!("{name} needs a text argument {key:?}"));
    let need_non_empty = |key: &str| -> Result<String, String> {
        let v = need(key)?;
        if v.trim().is_empty() {
            return Err(format!("{name} needs a non-empty {key:?}"));
        }
        Ok(v)
    };
    let home = home_dir();
    let timeout = number_arg(&args, "timeout").map_or(DEFAULT_TIMEOUT, |t| (t as u32).clamp(1, MAX_TIMEOUT));
    let point = |kx: &str, ky: &str| -> Result<ScreenPoint, String> {
        match (number_arg(&args, kx), number_arg(&args, ky)) {
            (Some(x), Some(y)) => Ok(desktop.point(x, y)),
            _ => Err(format!("{name} needs numbers {kx:?} and {ky:?}")),
        }
    };
    let mark = |key: &str| -> Result<(MarkId, String, ScreenPoint), String> {
        let n = number_arg(&args, key).ok_or_else(|| format!("{name} needs the control's number, {key:?}"))?;
        let m = desktop
            .mark(MarkId(n as u32))
            .ok_or_else(|| format!("there is no control [{n}] on the screen now; look again with ui_elements"))?;
        Ok((m.id, m.label.clone(), m.area.center()))
    };
    let call = (|| -> Result<ToolCall, String> {
        Ok(match name {
            "run_command" | "run_as_root" => {
                let command = need("command")?;
                if command.trim().is_empty() {
                    return Err("the command is empty".into());
                }
                let purpose = text_arg(&args, "purpose").unwrap_or_default();
                if name == "run_command" {
                    ToolCall::RunCommand { command, purpose, timeout_seconds: timeout }
                } else {
                    ToolCall::RunAsRoot { command, purpose, timeout_seconds: timeout }
                }
            }
            "read_file" => ToolCall::ReadFile {
                path: expand_path(&need("path")?, &home),
                offset: number_arg(&args, "offset").map(|v| v.max(1.0) as u64),
                limit: number_arg(&args, "limit").map(|v| (v.max(1.0) as u64).min(READ_LINES)),
            },
            "write_file" => {
                let path = expand_path(&need("path")?, &home);
                let content = need("content")?;
                let old = std::fs::read_to_string(&path).unwrap_or_default();
                let diff = unified_diff(&old, &content, &path);
                ToolCall::WriteFile { path, content, diff }
            }
            "edit_file" => {
                let path = expand_path(&need("path")?, &home);
                let (old, new) = (need("old")?, need("new")?);
                let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                match text.matches(old.as_str()).count() {
                    0 => {
                        return Err(format!(
                            "the text to replace isn't in {}; read the file and copy it exactly",
                            path.display()
                        ));
                    }
                    1 => {}
                    n => {
                        return Err(format!(
                            "the text to replace occurs {n} times in {}; include more of its surroundings",
                            path.display()
                        ));
                    }
                }
                let diff = unified_diff(&text, &text.replacen(old.as_str(), &new, 1), &path);
                ToolCall::EditFile { path, old, new, diff }
            }
            "load_skill" => ToolCall::LoadSkill {
                name: need("name")?,
                section: text_arg(&args, "section").filter(|s| !s.trim().is_empty()),
            },
            "search_conversations" => ToolCall::SearchConversations { query: need("query")? },
            "system_usage" => ToolCall::SystemUsage,
            "remember" => ToolCall::Remember {
                text: need("text")?,
                category: text_arg(&args, "category").filter(|s| !s.trim().is_empty()),
                tags: string_list_arg(&args, "tags"),
                pinned: args.get("pinned").and_then(Value::as_bool).unwrap_or(false),
                global: args.get("global").and_then(Value::as_bool),
                projects: string_list_arg(&args, "projects"),
                sessions: string_list_arg(&args, "sessions"),
            },
            "tag_memory" => ToolCall::TagMemory {
                id: NoteId::new(need("id")?.trim()),
                add_projects: string_list_arg(&args, "add_projects"),
                remove_projects: string_list_arg(&args, "remove_projects"),
                add_sessions: string_list_arg(&args, "add_sessions"),
                remove_sessions: string_list_arg(&args, "remove_sessions"),
                global: args.get("global").and_then(Value::as_bool),
            },
            "forget" => ToolCall::Forget { id: NoteId::new(need("id")?.trim()) },
            "recall_memory" => ToolCall::RecallMemory {
                query: text_arg(&args, "query").unwrap_or_else(|| "*".into()),
                category: text_arg(&args, "category").filter(|s| !s.trim().is_empty()),
                scope: text_arg(&args, "scope").filter(|s| !s.trim().is_empty()),
                project: text_arg(&args, "project").filter(|s| !s.trim().is_empty()),
                session: text_arg(&args, "session").filter(|s| !s.trim().is_empty()),
                limit: number_arg(&args, "limit").map_or(8, |v| (v as u32).clamp(1, 20)),
            },
            "update_state" => ToolCall::UpdateState {
                scope: need("scope")?,
                key: need("key")?,
                value: text_arg(&args, "value").unwrap_or_default(),
            },
            "memory_query" => {
                let sql = need("sql")?;
                if sql.trim().is_empty() {
                    return Err("memory_query sql is empty".into());
                }
                ToolCall::MemoryQuery { sql }
            }
            "memory_exec" => {
                let sql = need("sql")?;
                if sql.trim().is_empty() {
                    return Err("memory_exec sql is empty".into());
                }
                ToolCall::MemoryExec { sql, purpose: text_arg(&args, "purpose").unwrap_or_default() }
            }
            "read_clipboard" => ToolCall::ReadClipboard {
                offset: number_arg(&args, "offset").map(|v| v.max(0.0) as usize),
                max_chars: number_arg(&args, "max_chars").map(|v| (v.max(500.0) as usize).min(CLIPBOARD_MAX_CHARS)),
            },
            "screenshot" => ToolCall::Screenshot,
            "look_at_screen" => ToolCall::LookAtScreen {
                target: text_arg(&args, "target")
                    .and_then(|s| crate::vision::CaptureTarget::parse(&s))
                    .unwrap_or(crate::vision::CaptureTarget::FocusedWindow),
                fresh: args.get("fresh").and_then(Value::as_bool).unwrap_or(false),
            },
            "zoom_screen" => {
                let u = |k: &str| -> Result<u32, String> {
                    number_arg(&args, k)
                        .filter(|v| v.is_finite() && *v >= 0.0)
                        .map(|v| v.round() as u32)
                        .ok_or_else(|| format!("zoom_screen needs a non-negative integer {k:?}"))
                };
                ToolCall::ZoomScreen { x: u("x")?, y: u("y")?, width: u("width")?.max(16), height: u("height")?.max(16) }
            }
            "list_windows" => ToolCall::ListWindows,
            "ui_elements" => ToolCall::UiElements,
            "click" => {
                let at = point("x", "y")?;
                let button = match text_arg(&args, "button").as_deref().map(str::to_lowercase).as_deref() {
                    Some("right") => MouseButton::Right,
                    Some("middle") => MouseButton::Middle,
                    _ => MouseButton::Left,
                };
                if number_arg(&args, "count").is_some_and(|c| c >= 2.0) {
                    ToolCall::DoubleClick { at }
                } else {
                    ToolCall::Click { at, button }
                }
            }
            "double_click" => ToolCall::DoubleClick { at: point("x", "y")? },
            "drag" => ToolCall::Drag { from: point("x", "y")?, to: point("to_x", "to_y")? },
            "scroll" => {
                let lines =
                    number_arg(&args, "lines").or_else(|| number_arg(&args, "dy")).ok_or("scroll needs \"lines\"")?;
                ToolCall::Scroll { at: point("x", "y")?, lines: lines.clamp(-50.0, 50.0) }
            }
            "type_text" => ToolCall::TypeText { text: need("text")? },
            "key" => ToolCall::Key { keys: need("keys")? },
            "open_app" => ToolCall::OpenApp { name: need("name")? },
            "click_element" => {
                let (mark, label, at) = mark("mark")?;
                ToolCall::ClickElement { mark, label, at }
            }
            "type_into" => {
                let (mark, label, at) = mark("mark")?;
                let control = desktop.mark(mark).expect("mark was resolved above");
                if !matches!(
                    control.role.as_str(),
                    "textinput" | "multilinetextinput" | "searchinput" | "passwordinput"
                ) {
                    return Err(format!(
                        "control [{mark}] {label:?} is a {}, not a text field; choose a text field from the latest ui_elements",
                        control.role
                    ));
                }
                ToolCall::TypeInto { mark, label, at, text: need("text")? }
            }
            "wait" => ToolCall::Wait { seconds: number_arg(&args, "seconds").unwrap_or(1.0).clamp(0.0, 10.0) },
            "bash" => {
                if args.get("restart").and_then(Value::as_bool) == Some(true)
                    && text_arg(&args, "command").is_none_or(|c| c.trim().is_empty())
                {
                    ToolCall::RunCommand {
                        command: "true".into(),
                        purpose: "Reset bash session".into(),
                        timeout_seconds: DEFAULT_TIMEOUT,
                    }
                } else {
                    let command = need("command")?;
                    if command.trim().is_empty() {
                        return Err("the bash command is empty".into());
                    }
                    ToolCall::RunCommand {
                        command,
                        purpose: "Run bash command".into(),
                        timeout_seconds: timeout,
                    }
                }
            }
            "__openai_local_shell" | "__openai_shell" => {
                let command = if let Some(cmd) = text_arg(&args, "command").filter(|c| !c.trim().is_empty()) {
                    cmd
                } else if let Some(arr) = args.get("commands").and_then(Value::as_array) {
                    let parts: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
                    if parts.is_empty() {
                        return Err("shell call had no commands".into());
                    }
                    parts.join(" && ")
                } else {
                    return Err("shell call needs command or commands".into());
                };
                let t = number_arg(&args, "timeout_ms")
                    .map(|ms| ((ms / 1000.0).ceil() as u32).clamp(1, MAX_TIMEOUT))
                    .unwrap_or(timeout);
                ToolCall::RunCommand { command, purpose: "Run shell command".into(), timeout_seconds: t }
            }
            "__openai_apply_patch" => {
                let operation = need("type").or_else(|_| need("operation"))?;
                let base = desktop.options().working_dir.as_deref().unwrap_or(&home);
                let path = expand_path(&need("path")?, base);
                let diff = text_arg(&args, "diff").unwrap_or_default();
                ToolCall::ApplyPatch { operation, path, diff }
            }
            "str_replace_based_edit_tool" => {
                let command = need("command")?;
                let base = desktop.options().working_dir.as_deref().unwrap_or(&home);
                let path = expand_path(&need("path")?, base);
                let diff = match command.as_str() {
                    "create" => {
                        let old = std::fs::read_to_string(&path).unwrap_or_default();
                        let content = args.get("file_text").and_then(Value::as_str).unwrap_or("");
                        unified_diff(&old, content, &path)
                    }
                    "str_replace" => {
                        let old_str = args.get("old_str").and_then(Value::as_str).unwrap_or("");
                        let new_str = args.get("new_str").and_then(Value::as_str).unwrap_or("");
                        std::fs::read_to_string(&path)
                            .ok()
                            .filter(|t| !old_str.is_empty() && t.matches(old_str).count() == 1)
                            .map(|t| unified_diff(&t, &t.replacen(old_str, new_str, 1), &path))
                            .unwrap_or_default()
                    }
                    _ => String::new(),
                };
                ToolCall::TextEditor { command, path, params: Value::Object(args.clone()), diff }
            }
            "memory" => {
                let command = need("command")?;
                let path = text_arg(&args, "path").unwrap_or_else(|| "/memories".into());
                ToolCall::AnthropicMemory { command, path, params: Value::Object(args.clone()) }
            }
            "computer" | "__openai_computer" => {
                let provider = if name == "computer" { "anthropic" } else { "openai" }.to_owned();
                let action = text_arg(&args, "action")
                    .or_else(|| text_arg(&args, "type"))
                    .unwrap_or_else(|| "screenshot".into());
                ToolCall::ComputerAction { provider, action, params: Value::Object(args.clone()) }
            }
            "__openai_mcp_approval" => ToolCall::McpApproval {
                server_label: text_arg(&args, "server_label").unwrap_or_else(|| "mcp".into()),
                tool_name: text_arg(&args, "name").unwrap_or_else(|| "tool".into()),
                arguments: text_arg(&args, "arguments").unwrap_or_default(),
            },
            "list_machines" => ToolCall::ListMachines,
            "machine_telemetry" => {
                let machine = text_arg(&args, "machine").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                let refresh = args.get("refresh").and_then(Value::as_bool).unwrap_or(false);
                ToolCall::MachineTelemetry { machine, refresh }
            }
            "machine_run" => {
                let machine = need_non_empty("machine")?.trim().to_owned();
                let command = need_non_empty("command")?;
                let purpose = text_arg(&args, "purpose").unwrap_or_default();
                let project = text_arg(&args, "project").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                ToolCall::MachineRun { machine, command, purpose, timeout_seconds: timeout, project }
            }
            "machine_read_file" => {
                let machine = need_non_empty("machine")?.trim().to_owned();
                let path = need_non_empty("path")?.trim().to_owned();
                let project = text_arg(&args, "project").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                ToolCall::MachineReadFile {
                    machine,
                    path,
                    offset: number_arg(&args, "offset").map(|v| v.max(1.0) as u64),
                    limit: number_arg(&args, "limit").map(|v| (v.max(1.0) as u64).min(READ_LINES)),
                    project,
                }
            }
            "machine_write_file" => {
                let machine = need_non_empty("machine")?.trim().to_owned();
                let path = need_non_empty("path")?.trim().to_owned();
                let content = need("content")?;
                let project = text_arg(&args, "project").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                ToolCall::MachineWriteFile { machine, path, content, diff: String::new(), project }
            }
            "machine_edit_file" => {
                let machine = need_non_empty("machine")?.trim().to_owned();
                let path = need_non_empty("path")?.trim().to_owned();
                let old = need_non_empty("old")?;
                let new = need("new")?;
                let project = text_arg(&args, "project").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                ToolCall::MachineEditFile { machine, path, old, new, diff: String::new(), project }
            }
            "machine_dispatch" => {
                let machine = need_non_empty("machine")?.trim().to_owned();
                let request = need_non_empty("request")?;
                let session_id = text_arg(&args, "session_id").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                let project = text_arg(&args, "project").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                let act = args.get("act").and_then(Value::as_bool).unwrap_or(desktop.options().act);
                let wait = args.get("wait").and_then(Value::as_bool).unwrap_or(true);
                let wait_timeout_seconds =
                    number_arg(&args, "timeout").map_or(120, |t| (t.round() as u32).clamp(5, 300));
                ToolCall::MachineDispatch {
                    machine,
                    request,
                    session_id,
                    project,
                    act,
                    wait,
                    wait_timeout_seconds,
                }
            }
            "machine_session" => {
                let machine = need_non_empty("machine")?.trim().to_owned();
                let session_id = text_arg(&args, "session_id").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                ToolCall::MachineSession { machine, session_id }
            }
            "list_agents" => ToolCall::ListAgents,
            "pr_failed_logs" => {
                let pr = text_arg(&args, "pr").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                ToolCall::PrFailedLogs { pr }
            }
            "link_pull_request" => {
                let url = text_arg(&args, "url").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                let number = args.get("number").and_then(Value::as_u64).filter(|&n| n > 0);
                let repo = text_arg(&args, "repo").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                let state = text_arg(&args, "state")
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| matches!(s.as_str(), "open" | "draft" | "merged" | "closed"));
                if url.is_none() && number.is_none() {
                    return Err("link_pull_request requires `url` or `number`".into());
                }
                ToolCall::LinkPullRequest { url, number, repo, state }
            }
            "link_issue" => {
                let url = text_arg(&args, "url").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                let number = args.get("number").and_then(Value::as_u64).filter(|&n| n > 0);
                let repo = text_arg(&args, "repo").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                let state = text_arg(&args, "state")
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| matches!(s.as_str(), "open" | "closed"));
                if url.is_none() && number.is_none() {
                    return Err("link_issue requires `url` or `number`".into());
                }
                ToolCall::LinkIssue { url, number, repo, state }
            }
            "delegate_task" => {
                let target = need_non_empty("target")?.trim().to_owned();
                let task = need_non_empty("task")?;
                let role = text_arg(&args, "role").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                let act = args.get("act").and_then(Value::as_bool).unwrap_or(false);
                let effort = text_arg(&args, "effort").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
                let isolation = text_arg(&args, "isolation")
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "shared".to_owned());
                let timeout_seconds =
                    number_arg(&args, "timeout_seconds").map_or(180, |t| (t.round() as u32).clamp(10, 600));
                ToolCall::DelegateTask { target, task, role, act, effort, isolation, timeout_seconds }
            }
            other => return Err(format!("{other} isn't a tool Tasuke knows")),
        })
    })();
    call.unwrap_or_else(|e| invalid(name, arguments, e))
}

/// What a call needs before it runs. `desktop_asked` says whether this turn
/// already had the person's yes for using the mouse and keyboard.
pub(crate) fn approval(call: &ToolCall, o: &Options, desktop_asked: bool) -> Approval {
    let home = home_dir();
    let g = &o.tools.generic;
    let act_off = || Approval::Refused { reason: "Act is off, so Tasuke only looks and explains.".into() };
    let tool_off = |label: &str| Approval::Refused { reason: format!("{label} is disabled in Tasuke Tools settings.") };
    let mode = o.effective_permission_mode();
    let auto_edits = o.act && mode != tasuke_models::PermissionMode::Manual;
    let bypass = o.act && mode == tasuke_models::PermissionMode::Bypass;
    let protect_local_llm = o.provider.is_none() && o.model_host.is_none();
    match call {
        ToolCall::RunCommand { command, .. } => {
            let allow_native = match o.provider {
                Some(tasuke_models::CloudProvider::OpenAi) => o.tools.openai.local_shell,
                Some(tasuke_models::CloudProvider::Anthropic) => o.tools.anthropic.bash,
                Some(tasuke_models::CloudProvider::Google) | None => false,
            };
            if !g.run_command && !allow_native {
                return tool_off("Run commands");
            }
            match policy::classify_command_with_local_llm(command, &home, protect_local_llm) {
                Approval::Ask { .. } if !o.act => act_off(),
                Approval::Ask { .. } if auto_edits => Approval::None,
                a => a,
            }
        }
        ToolCall::RunAsRoot { command, .. } => {
            if !g.run_as_root {
                return tool_off("Run as root");
            }
            if !o.act {
                return act_off();
            }
            match policy::refused_with_local_llm(command, &home, protect_local_llm) {
                Some(reason) => Approval::Refused { reason },
                None => {
                    Approval::AskRoot { reason: "It runs as administrator, with full control of the system.".into() }
                }
            }
        }
        ToolCall::ReadFile { path, .. } => {
            if !g.read_file {
                return tool_off("Read files");
            }
            match policy::classify_read(path, &home) {
                Approval::Ask { .. } if bypass => Approval::None,
                a => a,
            }
        }
        ToolCall::WriteFile { path, .. } => {
            if !g.write_file {
                tool_off("Write files")
            } else if !o.act {
                act_off()
            } else if auto_edits {
                Approval::None
            } else if path.exists() {
                Approval::Ask { reason: "It changes a file.".into() }
            } else {
                Approval::Ask { reason: "It creates a file.".into() }
            }
        }
        ToolCall::EditFile { path, .. } => {
            if !g.edit_file {
                tool_off("Edit files")
            } else if !o.act {
                act_off()
            } else if auto_edits {
                Approval::None
            } else if path.exists() {
                Approval::Ask { reason: "It changes a file.".into() }
            } else {
                Approval::Ask { reason: "It creates a file.".into() }
            }
        }
        ToolCall::ApplyPatch { operation, path, .. } => {
            if !o.act {
                act_off()
            } else if auto_edits {
                Approval::None
            } else if operation == "delete_file" {
                Approval::Ask { reason: format!("It deletes {}.", path.display()) }
            } else if path.exists() {
                Approval::Ask { reason: format!("It patches {}.", path.display()) }
            } else {
                Approval::Ask { reason: format!("It creates {}.", path.display()) }
            }
        }
        ToolCall::TextEditor { command, path, .. } => {
            if command == "view" {
                match policy::classify_read(path, &home) {
                    Approval::Ask { .. } if bypass => Approval::None,
                    a => a,
                }
            } else if !o.act {
                act_off()
            } else if auto_edits {
                Approval::None
            } else if path.exists() {
                Approval::Ask { reason: format!("It edits {}.", path.display()) }
            } else {
                Approval::Ask { reason: format!("It creates {}.", path.display()) }
            }
        }
        ToolCall::AnthropicMemory { .. } => Approval::None,
        ToolCall::McpApproval { server_label, tool_name, .. } => {
            if bypass {
                Approval::None
            } else {
                Approval::Ask {
                    reason: format!("Remote MCP server {server_label:?} wants to run {tool_name:?}."),
                }
            }
        }
        ToolCall::AcpTool { title, .. } => {
            if bypass {
                Approval::None
            } else {
                Approval::Ask {
                    reason: format!("Antigravity requested permission for {title:?}."),
                }
            }
        }
        ToolCall::SystemUsage => {
            if g.system_usage { Approval::None } else { tool_off("System usage") }
        }
        ToolCall::LoadSkill { .. } => {
            if g.load_skill { Approval::None } else { tool_off("Sekka skills") }
        }
        ToolCall::SearchConversations { .. } => {
            if g.search_conversations { Approval::None } else { tool_off("Search conversations") }
        }
        ToolCall::Remember { .. }
        | ToolCall::TagMemory { .. }
        | ToolCall::Forget { .. }
        | ToolCall::RecallMemory { .. }
        | ToolCall::UpdateState { .. } => {
            if g.memory_notes { Approval::None } else { tool_off("Memory notes") }
        }
        ToolCall::LookAtScreen { .. } | ToolCall::ZoomScreen { .. } => {
            if !g.screen_vision {
                tool_off("Screen sight")
            } else if !o.screen_vision || !o.vision {
                Approval::Refused { reason: "Screen sight is off.".into() }
            } else {
                Approval::None
            }
        }
        c if c.is_desktop_action() => {
            let allow_native = match o.provider {
                Some(tasuke_models::CloudProvider::OpenAi) => o.tools.openai.computer_use,
                Some(tasuke_models::CloudProvider::Anthropic) => o.tools.anthropic.computer,
                Some(tasuke_models::CloudProvider::Google) | None => false,
            };
            if !g.desktop_control && !allow_native {
                tool_off("Desktop control")
            } else if !o.desktop_control {
                Approval::Refused { reason: "Desktop control is off.".into() }
            } else if !o.act {
                act_off()
            } else if desktop_asked || bypass {
                Approval::None
            } else {
                Approval::Ask { reason: "Tasuke will use your mouse and keyboard for this request.".into() }
            }
        }
        ToolCall::ReadClipboard { .. } => {
            if !g.clipboard {
                tool_off("Read clipboard")
            } else if o.clipboard {
                Approval::None
            } else {
                Approval::Refused { reason: "Clipboard access is off.".into() }
            }
        }
        ToolCall::MemoryQuery { .. } => {
            if g.memory_sql { Approval::None } else { tool_off("Memory SQLite") }
        }
        ToolCall::MemoryExec { sql, .. } => {
            if !g.memory_sql {
                return tool_off("Memory SQLite");
            }
            match Memory::load(&o.data_dir) {
                Ok(mem) => match mem.classify_sql(sql) {
                    crate::memory::SqlClass::Forbidden { reason } => Approval::Refused { reason },
                    crate::memory::SqlClass::Destructive { reasons } => Approval::Ask {
                        reason: format!(
                            "Destructive change to Tasuke's memory database: {}. A safety snapshot is saved automatically first.",
                            reasons.join("; ")
                        ),
                    },
                    crate::memory::SqlClass::Empty
                    | crate::memory::SqlClass::ReadOnly
                    | crate::memory::SqlClass::Write { .. } => Approval::None,
                },
                Err(e) => Approval::Refused { reason: format!("couldn't open memory database: {e}") },
            }
        }
        ToolCall::ListMachines
        | ToolCall::MachineTelemetry { .. }
        | ToolCall::MachineSession { .. }
        | ToolCall::MachineRun { .. }
        | ToolCall::MachineReadFile { .. } => {
            if !g.machines {
                tool_off("Other machines")
            } else if o.fleet.is_none() {
                Approval::Refused { reason: "Multi-machine tools aren't available in this turn.".into() }
            } else {
                Approval::None
            }
        }
        ToolCall::MachineWriteFile { .. } | ToolCall::MachineEditFile { .. } => {
            if !g.machines {
                tool_off("Other machines")
            } else if o.fleet.is_none() {
                Approval::Refused { reason: "Multi-machine tools aren't available in this turn.".into() }
            } else if !o.act {
                act_off()
            } else {
                Approval::None
            }
        }
        ToolCall::MachineDispatch { machine, act, .. } => {
            if !g.machines {
                tool_off("Other machines")
            } else if o.fleet.is_none() {
                Approval::Refused { reason: "Multi-machine tools aren't available in this turn.".into() }
            } else if *act && !o.act {
                act_off()
            } else if *act && !auto_edits {
                Approval::Ask { reason: format!("Start an autonomous Tasuke turn on {machine} with Act on.") }
            } else {
                Approval::None
            }
        }
        ToolCall::ListAgents => {
            if !g.subagents {
                tool_off("Delegate to other models")
            } else if o.delegation_depth >= o.max_delegation_depth {
                Approval::Refused { reason: "Delegated child agents cannot spawn further subagents.".into() }
            } else {
                Approval::None
            }
        }
        ToolCall::DelegateTask { target, act, .. } => {
            if !g.subagents {
                tool_off("Delegate to other models")
            } else if o.delegation_depth >= o.max_delegation_depth {
                Approval::Refused { reason: "Delegated child agents cannot spawn further subagents.".into() }
            } else if *act && !o.act {
                act_off()
            } else if (*act || crate::delegate::is_cross_provider(o, target)) && !auto_edits {
                let mode_desc = if *act { "with Act on" } else { "(read-only)" };
                Approval::Ask { reason: format!("Delegate subtask to {target} {mode_desc}.") }
            } else {
                Approval::None
            }
        }
        _ => Approval::None,
    }
}

/// If `call` is a remote single-tool call executed via `FleetBridge::run_tool`,
/// return `(machine, target_tool_name, arguments_json, optional_project)`.
pub(crate) fn remote_tool_spec(call: &ToolCall) -> Option<(&str, &'static str, Value, Option<&str>)> {
    match call {
        ToolCall::MachineRun { machine, command, purpose, timeout_seconds, project } => Some((
            machine,
            "run_command",
            json!({
                "command": command,
                "purpose": purpose,
                "timeout": timeout_seconds,
            }),
            project.as_deref(),
        )),
        ToolCall::MachineReadFile { machine, path, offset, limit, project } => {
            let mut args = serde_json::Map::new();
            args.insert("path".into(), json!(path));
            if let Some(o) = offset {
                args.insert("offset".into(), json!(o));
            }
            if let Some(l) = limit {
                args.insert("limit".into(), json!(l));
            }
            Some((machine, "read_file", Value::Object(args), project.as_deref()))
        }
        ToolCall::MachineWriteFile { machine, path, content, project, .. } => Some((
            machine,
            "write_file",
            json!({"path": path, "content": content}),
            project.as_deref(),
        )),
        ToolCall::MachineEditFile { machine, path, old, new, project, .. } => Some((
            machine,
            "edit_file",
            json!({"path": path, "old": old, "new": new}),
            project.as_deref(),
        )),
        _ => None,
    }
}

/// Hydrate target-expanded paths and target-computed unified diffs from the
/// target daemon's prepared `ToolCall` into the caller's `machine_*` `ToolCall`.
pub(crate) fn hydrate_remote_call(original: &ToolCall, target_call: &ToolCall) -> ToolCall {
    match (original, target_call) {
        (
            ToolCall::MachineReadFile { machine, offset, limit, project, .. },
            ToolCall::ReadFile { path, .. },
        ) => ToolCall::MachineReadFile {
            machine: machine.clone(),
            path: path.display().to_string(),
            offset: *offset,
            limit: *limit,
            project: project.clone(),
        },
        (
            ToolCall::MachineWriteFile { machine, content, project, .. },
            ToolCall::WriteFile { path, diff, .. },
        ) => ToolCall::MachineWriteFile {
            machine: machine.clone(),
            path: path.display().to_string(),
            content: content.clone(),
            diff: diff.clone(),
            project: project.clone(),
        },
        (
            ToolCall::MachineEditFile { machine, old, new, project, .. },
            ToolCall::EditFile { path, diff, .. },
        ) => ToolCall::MachineEditFile {
            machine: machine.clone(),
            path: path.display().to_string(),
            old: old.clone(),
            new: new.clone(),
            diff: diff.clone(),
            project: project.clone(),
        },
        _ => original.clone(),
    }
}

pub(crate) fn outcome_for_model(output: &ToolOutput) -> String {
    Outcome::text(output.clone()).for_model
}

/// A call's result: what the person sees, what the model is told, and a
/// screenshot to show it.
pub(crate) struct Outcome {
    pub output: ToolOutput,
    pub for_model: String,
    pub image: Option<PathBuf>,
    pub memory_changed: bool,
}

impl Outcome {
    pub(crate) fn text(output: ToolOutput) -> Outcome {
        let for_model = match output.status {
            ToolStatus::Failed => format!("Error: {}", output.text),
            // Said outright, or a model may report a fix that never ran.
            ToolStatus::Refused => format!("Not run: Tasuke refused it. {}", output.text),
            _ => output.text.clone(),
        };
        Outcome { output, for_model, image: None, memory_changed: false }
    }
}

const COMMAND_ENV: &[(&str, &str)] = &[
    ("PAGER", "cat"),
    ("SYSTEMD_PAGER", ""),
    ("GIT_PAGER", "cat"),
    ("SYSTEMD_COLORS", "0"),
    ("NO_COLOR", "1"),
    ("TERM", "dumb"),
];

fn run_output(run: &exec::Run, timeout: Duration) -> ToolOutput {
    let status = if run.timed_out {
        ToolStatus::TimedOut
    } else if run.cancelled {
        ToolStatus::Cancelled
    } else {
        ToolStatus::Done
    };
    ToolOutput {
        status,
        text: exec::describe(run, timeout),
        exit_code: run.exit_code,
        image: None,
        truncated: run.truncated,
    }
}

/// Run an allowed call. `approved_destructive` is true when an approval card
/// (`Approval::Ask` / `AskRoot`) was explicitly approved by the person.
pub(crate) fn execute(
    call: &ToolCall,
    o: &Options,
    desktop: &mut Desktop<'_>,
    cancel: &AtomicBool,
    approved_destructive: bool,
) -> Outcome {
    match call {
        ToolCall::RunCommand { command, timeout_seconds, .. } => {
            let mut argv = o.user_command_prefix.clone();
            // No profile, no rc file, no inherited functions: the policy judged
            // the command as written, so nothing may redefine its programs.
            argv.extend(["bash".into(), "--noprofile".into(), "--norc".into(), "-c".into(), command.clone()]);
            let timeout = Duration::from_secs(u64::from(*timeout_seconds));
            let default_cwd = home_dir();
            let cwd = o.working_dir.as_deref().filter(|p| p.is_dir()).unwrap_or(&default_cwd);
            match exec::run(&argv, Some(cwd), COMMAND_ENV, None, timeout, cancel) {
                Ok(run) => Outcome::text(run_output(&run, timeout)),
                Err(e) => Outcome::text(ToolOutput::failed(format!("couldn't start bash: {e}"))),
            }
        }
        ToolCall::RunAsRoot { command, purpose, timeout_seconds } => {
            Outcome::text(run_as_root(command, purpose, *timeout_seconds))
        }
        ToolCall::ReadFile { path, offset, limit } => Outcome::text(read_file(path, *offset, *limit)),
        ToolCall::WriteFile { path, content, .. } => Outcome::text(match write_file(path, content) {
            Ok(()) => ToolOutput::done(format!("Wrote {} ({} bytes).", path.display(), content.len())),
            Err(e) => ToolOutput::failed(e),
        }),
        ToolCall::EditFile { path, old, new, .. } => Outcome::text(match std::fs::read_to_string(path) {
            Ok(text) if text.matches(old.as_str()).count() == 1 => {
                match write_file(path, &text.replacen(old.as_str(), new, 1)) {
                    Ok(()) => ToolOutput::done(format!("Edited {}.", path.display())),
                    Err(e) => ToolOutput::failed(e),
                }
            }
            Ok(_) => ToolOutput::failed(format!("{} changed since; read it again", path.display())),
            Err(e) => ToolOutput::failed(format!("{}: {e}", path.display())),
        }),
        ToolCall::SystemUsage => Outcome::text(ToolOutput::done(crate::usage::report())),
        ToolCall::SearchConversations { query } => {
            Outcome::text(ToolOutput::done(crate::session::search(&o.data_dir, query, o.session.as_ref(), 1500)))
        }
        ToolCall::LoadSkill { name, section } => Outcome::text(match o.skills.load_section(name, section.as_deref()) {
            Ok(body) => ToolOutput::done(body),
            Err(e) => ToolOutput::failed(e),
        }),
        ToolCall::Remember { text, category, tags, pinned, global, projects, sessions } => {
            let cat = category.as_deref().unwrap_or("general");
            let resolved_projects = resolve_project_refs(projects, o.project.as_deref());
            let resolved_sessions = resolve_session_refs(sessions, o.session.as_ref().map(|s| s.as_str()));
            let r = Memory::load(&o.data_dir)
                .and_then(|mut m| m.add_scoped(text, cat, tags, *pinned, *global, &resolved_projects, &resolved_sessions));
            match r {
                Ok(id) => {
                    let is_global = global.unwrap_or(resolved_projects.is_empty() && resolved_sessions.is_empty());
                    let mut meta = Vec::new();
                    if is_global {
                        meta.push("global".to_owned());
                    }
                    for p in &resolved_projects {
                        meta.push(format!("@{p}"));
                    }
                    if !resolved_sessions.is_empty() {
                        meta.push(format!("{} session(s)", resolved_sessions.len()));
                    }
                    let suffix = if meta.is_empty() { String::new() } else { format!(" ({})", meta.join(", ")) };
                    Outcome {
                        memory_changed: true,
                        ..Outcome::text(ToolOutput::done(format!("Remembered as {id}{suffix}.")))
                    }
                }
                Err(e) => Outcome::text(ToolOutput::failed(e.to_string())),
            }
        }
        ToolCall::TagMemory { id, add_projects, remove_projects, add_sessions, remove_sessions, global } => {
            let add_p = resolve_project_refs(add_projects, o.project.as_deref());
            let rem_p = resolve_project_refs(remove_projects, o.project.as_deref());
            let add_s = resolve_session_refs(add_sessions, o.session.as_ref().map(|s| s.as_str()));
            let rem_s = resolve_session_refs(remove_sessions, o.session.as_ref().map(|s| s.as_str()));
            match Memory::load(&o.data_dir).and_then(|mut m| m.tag_note(id, &add_p, &rem_p, &add_s, &rem_s, *global)) {
                Ok(note) => Outcome {
                    memory_changed: true,
                    ..Outcome::text(ToolOutput::done(format!("Updated {}", format_recalled_note(&note))))
                },
                Err(e) => Outcome::text(ToolOutput::failed(e.to_string())),
            }
        }
        ToolCall::Forget { id } => match Memory::load(&o.data_dir).and_then(|mut m| m.remove(id)) {
            Ok(true) => Outcome { memory_changed: true, ..Outcome::text(ToolOutput::done(format!("Forgot {id}."))) },
            Ok(false) => Outcome::text(ToolOutput::failed(format!("there is no note {id}"))),
            Err(e) => Outcome::text(ToolOutput::failed(e.to_string())),
        },
        ToolCall::RecallMemory { query, category, scope, project, session, limit } => {
            let mem_scope = scope.as_deref().and_then(crate::memory::MemoryScope::parse).unwrap_or_default();
            let resolved_proj = match project.as_deref() {
                Some(p) if p.eq_ignore_ascii_case("current") => o.project.clone(),
                Some(p) => Some(p.to_owned()),
                None if matches!(mem_scope, crate::memory::MemoryScope::Project | crate::memory::MemoryScope::Relevant) => {
                    o.project.clone()
                }
                None => None,
            };
            let resolved_sess = match session.as_deref() {
                Some(s) if s.eq_ignore_ascii_case("current") => o.session.as_ref().map(|id| id.as_str().to_owned()),
                Some(s) => Some(s.to_owned()),
                None if matches!(mem_scope, crate::memory::MemoryScope::Session | crate::memory::MemoryScope::Relevant) => {
                    o.session.as_ref().map(|id| id.as_str().to_owned())
                }
                None => None,
            };
            match Memory::load(&o.data_dir).and_then(|mut m| {
                m.search_with(
                    query,
                    category.as_deref(),
                    mem_scope,
                    resolved_proj.as_deref(),
                    resolved_sess.as_deref(),
                    *limit as usize,
                )
            }) {
                Ok(notes) if notes.is_empty() => Outcome::text(ToolOutput::done(format!(
                    "No stored notes matched \"{query}\" (scope: {}).",
                    mem_scope.as_str()
                ))),
                Ok(notes) => {
                    let body = notes.iter().map(format_recalled_note).collect::<Vec<_>>().join("\n");
                    Outcome::text(ToolOutput::done(body))
                }
                Err(e) => Outcome::text(ToolOutput::failed(e.to_string())),
            }
        }
        ToolCall::UpdateState { scope, key, value } => {
            match Memory::load(&o.data_dir).and_then(|mut m| m.set_state(scope, key, value)) {
                Ok(changed) => {
                    let msg = if value.trim().is_empty() {
                        if changed { format!("Cleared state {scope}:{key}.") } else { format!("State {scope}:{key} was not set.") }
                    } else {
                        format!("Saved state {scope}:{key}.")
                    };
                    Outcome { memory_changed: changed, ..Outcome::text(ToolOutput::done(msg)) }
                }
                Err(e) => Outcome::text(ToolOutput::failed(e.to_string())),
            }
        }
        ToolCall::MemoryQuery { sql } => match Memory::load(&o.data_dir) {
            Ok(mem) => match mem.query_sql(sql, cancel) {
                Ok(res) => Outcome::text(ToolOutput::done(res.format_for_model())),
                Err(e) => Outcome::text(ToolOutput::failed(e)),
            },
            Err(e) => Outcome::text(ToolOutput::failed(e.to_string())),
        },
        ToolCall::MemoryExec { sql, .. } => match Memory::load(&o.data_dir) {
            Ok(mut mem) => match mem.exec_sql(sql, approved_destructive, cancel) {
                Ok(res) => Outcome {
                    memory_changed: true,
                    ..Outcome::text(ToolOutput::done(res.summary))
                },
                Err(e) => Outcome::text(ToolOutput::failed(e)),
            },
            Err(e) => Outcome::text(ToolOutput::failed(e.to_string())),
        },
        ToolCall::ReadClipboard { offset, max_chars } => {
            read_clipboard(o, desktop.shots_dir(), *offset, *max_chars, cancel)
        }
        ToolCall::Screenshot | ToolCall::UiElements | ToolCall::ListWindows => {
            let obs = desktop.observe();
            let mut output = ToolOutput::done(obs.text.clone());
            output.image = obs.image.clone();
            Outcome { output, for_model: obs.text, image: obs.image, memory_changed: false }
        }
        ToolCall::LookAtScreen { target, fresh } => match desktop.look_at_screen(*target, *fresh, o.vision_max_width) {
            Ok((obs, _)) => {
                let mut output = ToolOutput::done(obs.text.clone());
                output.image = obs.image.clone();
                Outcome { output, for_model: obs.text, image: obs.image, memory_changed: false }
            }
            Err(e) => Outcome::text(ToolOutput::failed(e)),
        },
        ToolCall::ZoomScreen { x, y, width, height } => {
            let rect = crate::vision::CropRect { x: *x, y: *y, width: *width, height: *height };
            match desktop.zoom_screen(rect) {
                Ok(obs) => {
                    let mut output = ToolOutput::done(obs.text.clone());
                    output.image = obs.image.clone();
                    Outcome { output, for_model: obs.text, image: obs.image, memory_changed: false }
                }
                Err(e) => Outcome::text(ToolOutput::failed(e)),
            }
        }
        ToolCall::Wait { seconds } => {
            let until = std::time::Instant::now() + Duration::from_secs_f64(*seconds);
            while std::time::Instant::now() < until && !cancel.load(std::sync::atomic::Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(50));
            }
            after_action(desktop, Ok("Waited.".into()))
        }
        ToolCall::ApplyPatch { operation, path, diff } => {
            Outcome::text(crate::provider_tools::exec_apply_patch(operation, path, diff))
        }
        ToolCall::TextEditor { command, path, params, .. } => {
            Outcome::text(crate::provider_tools::exec_text_editor(command, path, params))
        }
        ToolCall::AnthropicMemory { command, path, params } => {
            Outcome::text(crate::provider_tools::exec_anthropic_memory(&o.data_dir, command, path, params))
        }
        ToolCall::ComputerAction { provider, action, params } => {
            let (output, image) = crate::provider_tools::exec_computer_action(provider, action, params, desktop, cancel);
            let for_model = output.text.clone();
            Outcome { output, for_model, image, memory_changed: false }
        }
        ToolCall::McpApproval { server_label, tool_name, .. } => {
            Outcome::text(ToolOutput::done(format!("Approved MCP tool {server_label}/{tool_name}.")))
        }
        ToolCall::AcpTool { title, .. } => Outcome::text(ToolOutput::done(format!("Approved ACP action {title}."))),
        ToolCall::ListMachines => execute_list_machines(o),
        ToolCall::MachineTelemetry { machine, refresh } => {
            execute_machine_telemetry(o, machine.as_deref(), *refresh)
        }
        ToolCall::MachineDispatch { machine, request, session_id, project, act, wait, wait_timeout_seconds } => {
            execute_machine_dispatch(o, machine, request, session_id.as_deref(), project.as_deref(), *act, *wait, *wait_timeout_seconds, cancel)
        }
        ToolCall::MachineSession { machine, session_id } => {
            execute_machine_session(o, machine, session_id.as_deref())
        }
        ToolCall::ListAgents => crate::delegate::execute_list_agents(o),
        ToolCall::PrFailedLogs { pr } => {
            let cwd = o
                .working_dir
                .clone()
                .filter(|d| d.is_dir())
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_else(crate::options::home_dir);
            match crate::pr_ci::fetch_failed_logs(&cwd, pr.as_deref(), crate::pr_ci::DEFAULT_TOOL_LOG_CHARS) {
                Ok(report) => Outcome::text(ToolOutput::done(report.format_for_prompt())),
                Err(e) => Outcome::text(ToolOutput::failed(e)),
            }
        }
        ToolCall::LinkPullRequest { url, number, repo, state } => {
            execute_link_pull_request(o, url.as_deref(), *number, repo.as_deref(), state.as_deref())
        }
        ToolCall::LinkIssue { url, number, repo, state } => {
            execute_link_issue(o, url.as_deref(), *number, repo.as_deref(), state.as_deref())
        }
        ToolCall::DelegateTask { target, task, role, act, effort, isolation, timeout_seconds } => {
            crate::delegate::execute_delegate_task(
                o,
                target,
                task,
                role.as_deref(),
                *act,
                effort.as_deref(),
                isolation,
                *timeout_seconds,
                cancel,
            )
        }
        call if remote_tool_spec(call).is_some() => execute_remote_tool_direct(o, call),
        ToolCall::Invalid { error, .. } => Outcome::text(ToolOutput::failed(error.clone())),
        action => {
            let done = match action {
                ToolCall::Click { at, button } => {
                    desktop.click(*at, *button, 1).map(|()| format!("Clicked at ({:.0}, {:.0}).", at.x, at.y))
                }
                ToolCall::DoubleClick { at } => desktop
                    .click(*at, MouseButton::Left, 2)
                    .map(|()| format!("Double-clicked at ({:.0}, {:.0}).", at.x, at.y)),
                ToolCall::Drag { from, to } => desktop.drag(*from, *to).map(|()| "Dragged.".to_owned()),
                ToolCall::Scroll { at, lines } => desktop.scroll(*at, *lines).map(|()| format!("Scrolled {lines:+}.")),
                ToolCall::TypeText { text } => {
                    desktop.type_text(text).map(|()| format!("Typed {} characters.", text.chars().count()))
                }
                ToolCall::Key { keys } => desktop.key(keys).map(|k| format!("Pressed {k}.")),
                ToolCall::OpenApp { name } => desktop.open_app(name).map(|n| {
                    std::thread::sleep(Duration::from_millis(1200));
                    format!("Opened {n}.")
                }),
                ToolCall::ClickElement { mark, label, at } => {
                    desktop.click(*at, MouseButton::Left, 1).map(|()| format!("Clicked [{mark}] \"{label}\"."))
                }
                ToolCall::TypeInto { mark, label, at, text } => desktop
                    .click(*at, MouseButton::Left, 1)
                    .and_then(|()| {
                        std::thread::sleep(Duration::from_millis(150));
                        desktop.type_text(text)
                    })
                    .map(|()| format!("Typed into [{mark}] \"{label}\".")),
                _ => Err("not a desktop action".into()),
            };
            after_action(desktop, done)
        }
    }
}

fn execute_list_machines(o: &Options) -> Outcome {
    let Some(fleet) = &o.fleet else {
        return Outcome::text(ToolOutput::with_status(
            ToolStatus::Refused,
            "Multi-machine tools aren't available in this turn.",
        ));
    };
    match fleet.list_machines() {
        Ok(list) if list.is_empty() => Outcome::text(ToolOutput::done(
            "No peer machines discovered. Enable [remote] on peers across your tailnet, or add [remote.machines] in ~/.config/tasuke/config.toml.",
        )),
        Ok(list) => {
            let mut lines = Vec::with_capacity(list.len());
            for m in list {
                let state = if m.reachable {
                    "ready"
                } else if m.online {
                    "unreachable"
                } else {
                    "offline"
                };
                let model = if !m.reachable {
                    "unknown".to_owned()
                } else if let Some(id) = m.model.as_deref().filter(|s| !s.is_empty()) {
                    format!("model={id}")
                } else if m.has_model {
                    "model=configured".to_owned()
                } else {
                    "tools-only (no model)".to_owned()
                };
                let mut parts = vec![format!("{} ({}) [{}]", m.name, m.address, state), model];
                if let Some(hw) = &m.hardware {
                    parts.push(format!("hw={hw}"));
                }
                if !m.projects.is_empty() {
                    parts.push(format!("projects={}", m.projects.join(",")));
                }
                if !m.shared_models.is_empty() {
                    let shared: Vec<String> = m
                        .shared_models
                        .iter()
                        .map(|sm| {
                            if sm.loaded {
                                format!("{}(loaded)", sm.id)
                            } else {
                                sm.id.clone()
                            }
                        })
                        .collect();
                    parts.push(format!("shared_models={}", shared.join(",")));
                }
                if m.reachable {
                    parts.push(format!("active_turns={}", m.active_turns));
                }
                if let Some(err) = &m.error {
                    parts.push(format!("error={err}"));
                }
                lines.push(format!("- {}", parts.join(" · ")));
            }
            Outcome::text(ToolOutput::done(lines.join("\n")))
        }
        Err(e) => Outcome::text(ToolOutput::failed(e)),
    }
}

fn execute_machine_telemetry(o: &Options, machine: Option<&str>, refresh: bool) -> Outcome {
    let Some(fleet) = &o.fleet else {
        return Outcome::text(ToolOutput::with_status(
            ToolStatus::Refused,
            "Multi-machine tools aren't available in this turn.",
        ));
    };
    match fleet.machine_telemetry(machine, refresh) {
        Ok(entries) if entries.is_empty() => {
            Outcome::text(ToolOutput::done("No machines returned telemetry."))
        }
        Ok(entries) => Outcome::text(ToolOutput::done(format_telemetry_report(&entries))),
        Err(e) => Outcome::text(ToolOutput::failed(e)),
    }
}

pub(crate) fn format_telemetry_report(entries: &[crate::fleet_bridge::FleetTelemetryEntry]) -> String {
    use tasuke_models::{
        format_power_on_hours, format_ram_bytes, format_storage_bytes, format_uptime,
    };

    let mut sections: Vec<String> = Vec::with_capacity(entries.len());
    for entry in entries {
        let role_tag = if entry.is_local { "this computer" } else { "peer" };
        let mut lines: Vec<String> = Vec::new();
        match &entry.telemetry {
            Some(tel) => {
                let up = tel
                    .uptime_secs
                    .map(|s| format!(" — up {}", format_uptime(s)))
                    .unwrap_or_default();
                lines.push(format!("### {} ({role_tag}){up}", entry.name));

                let mut cpu_bits: Vec<String> = Vec::new();
                if let Some(pct) = tel.cpu.usage_percent {
                    cpu_bits.push(format!("{pct:.0}% busy"));
                }
                if tel.cpu.threads > 0 {
                    cpu_bits.push(format!("{} threads", tel.cpu.threads));
                }
                if let Some(c) = tel.cpu.temp_celsius {
                    cpu_bits.push(format!("{c:.0} °C"));
                }
                if let Some([l1, l5, l15]) = tel.load_avg {
                    cpu_bits.push(format!("load {l1:.2} / {l5:.2} / {l15:.2}"));
                }
                if let Some(m) = &tel.cpu.model {
                    cpu_bits.push(m.clone());
                }
                if !cpu_bits.is_empty() {
                    lines.push(format!("- CPU: {}", cpu_bits.join(", ")));
                }

                if let Some(mem) = &tel.memory {
                    let mut line = format!(
                        "- RAM: {} / {} used ({:.0}%, {} available)",
                        format_ram_bytes(mem.used_bytes),
                        format_ram_bytes(mem.total_bytes),
                        mem.used_percent(),
                        format_ram_bytes(mem.available_bytes),
                    );
                    if mem.swap_total_bytes > 0 {
                        line.push_str(&format!(
                            "; swap {} / {}",
                            format_ram_bytes(mem.swap_used_bytes),
                            format_ram_bytes(mem.swap_total_bytes),
                        ));
                    }
                    lines.push(line);
                }

                for gpu in &tel.gpus {
                    let mut gbits: Vec<String> = Vec::new();
                    if let Some(busy) = gpu.busy_percent {
                        gbits.push(format!("{busy:.0}% busy"));
                    }
                    if let (Some(used), Some(total)) = (gpu.vram_used_bytes, gpu.vram_total_bytes) {
                        let pct = gpu.vram_used_percent().unwrap_or(0.0);
                        gbits.push(format!(
                            "VRAM {} / {} ({pct:.0}%)",
                            format_ram_bytes(used),
                            format_ram_bytes(total),
                        ));
                    }
                    if let Some(c) = gpu.temp_celsius {
                        gbits.push(format!("{c:.0} °C"));
                    }
                    if let Some(w) = gpu.power_watts {
                        gbits.push(format!("{w:.0} W"));
                    }
                    let summary = if gbits.is_empty() { "present".into() } else { gbits.join(", ") };
                    lines.push(format!("- GPU ({}): {summary}", gpu.name));
                }

                if !tel.disks.is_empty() {
                    let disks: Vec<String> = tel
                        .disks
                        .iter()
                        .map(|d| {
                            format!(
                                "{} {} / {} used ({:.0}%, {} free)",
                                d.mount,
                                format_storage_bytes(d.used_bytes),
                                format_storage_bytes(d.total_bytes),
                                d.used_percent(),
                                format_storage_bytes(d.available_bytes),
                            )
                        })
                        .collect();
                    lines.push(format!("- Storage: {}", disks.join("; ")));
                }

                for drv in &tel.drives {
                    let dev = drv.device.as_deref().map(|d| format!("/dev/{d}, ")).unwrap_or_default();
                    let mut dbits: Vec<String> = Vec::new();
                    if let (Some(used), Some(left)) = (drv.life_used_percent, drv.life_remaining_percent()) {
                        dbits.push(format!("{left}% life remaining ({used}% used)"));
                    }
                    if let Some(spare) = drv.available_spare_percent {
                        dbits.push(format!("{spare}% spare"));
                    }
                    if let Some(w) = drv.data_written_bytes {
                        dbits.push(format!("{} written", format_storage_bytes(w)));
                    }
                    if let Some(r) = drv.data_read_bytes {
                        dbits.push(format!("{} read", format_storage_bytes(r)));
                    }
                    if let Some(h) = drv.power_on_hours {
                        dbits.push(format!("{h} h ({})", format_power_on_hours(h)));
                    }
                    if let Some(c) = drv.power_cycles {
                        dbits.push(format!("{c} power cycles"));
                    }
                    if let Some(u) = drv.unsafe_shutdowns {
                        dbits.push(format!("{u} unsafe shutdowns"));
                    }
                    if let Some(m) = drv.media_errors {
                        dbits.push(format!("{m} media errors"));
                    }
                    if let Some(b) = drv.bad_sectors {
                        dbits.push(format!("{b} bad sectors"));
                    }
                    if let Some(c) = drv.temp_celsius {
                        dbits.push(format!("{c:.0} °C"));
                    }
                    if !drv.warnings.is_empty() {
                        dbits.push(format!("WARNINGS: {}", drv.warnings.join("; ")));
                    }
                    let summary = if dbits.is_empty() {
                        "no detailed attributes".into()
                    } else {
                        dbits.join(", ")
                    };
                    lines.push(format!(
                        "- Drive SMART ({} [{}{}, {}]): {summary}",
                        drv.model,
                        dev,
                        drv.kind.label(),
                        drv.status.label(),
                    ));
                }

                if let Some(bat) = &tel.battery {
                    let mut bbits: Vec<String> = Vec::new();
                    if let Some(h) = bat.health_percent {
                        let note = if bat.degraded() { " — worth replacing (<80%)" } else { "" };
                        bbits.push(format!("{h:.0}% max capacity{note}"));
                    }
                    if let Some(c) = bat.cycle_count {
                        bbits.push(format!("{c} cycles"));
                    }
                    if let Some(chg) = bat.charge_percent {
                        bbits.push(format!("{chg}% {}", bat.status));
                    } else if !bat.status.is_empty() {
                        bbits.push(bat.status.clone());
                    }
                    if let Some(w) = bat.power_watts {
                        bbits.push(format!("{w:.1} W"));
                    }
                    let label = match &bat.model {
                        Some(m) => format!("{} ({m})", bat.name),
                        None => bat.name.clone(),
                    };
                    lines.push(format!("- Battery ({label}): {}", bbits.join(", ")));
                }
            }
            None => {
                let state = if entry.reachable { "reachable, no telemetry" } else { "unreachable" };
                let reason = entry.error.as_deref().unwrap_or("unavailable");
                lines.push(format!("### {} ({role_tag}) [{state}]", entry.name));
                lines.push(format!("- {reason}"));
            }
        }
        sections.push(lines.join("\n"));
    }
    sections.join("\n\n")
}

#[allow(clippy::too_many_arguments)]
fn execute_machine_dispatch(
    o: &Options,
    machine: &str,
    request: &str,
    session_id: Option<&str>,
    project: Option<&str>,
    act: bool,
    wait: bool,
    wait_timeout_seconds: u32,
    cancel: &AtomicBool,
) -> Outcome {
    let Some(fleet) = &o.fleet else {
        return Outcome::text(ToolOutput::with_status(
            ToolStatus::Refused,
            "Multi-machine tools aren't available in this turn.",
        ));
    };
    let parsed_sid = match session_id {
        Some(raw) => match crate::ids::SessionId::parse(raw) {
            Some(sid) => Some(sid),
            None => return Outcome::text(ToolOutput::failed(format!("invalid session_id {raw:?}"))),
        },
        None => None,
    };
    let opts = crate::fleet_bridge::FleetDispatchOptions {
        session_id: parsed_sid,
        project: project.map(str::to_owned),
        act,
        permission_mode: o.effective_permission_mode(),
        wait,
        wait_timeout_seconds,
    };
    match fleet.dispatch_turn(machine, request, &opts, cancel) {
        Ok(res) => {
            let text = if res.summary.trim().is_empty() {
                format!("Machine: {}\nSession: {}\nTurn: {}\nStatus: {}", res.machine, res.session_id, res.turn_id, res.status)
            } else {
                format!(
                    "Machine: {}\nSession: {}\nTurn: {}\nStatus: {}\n\n{}",
                    res.machine, res.session_id, res.turn_id, res.status, res.summary
                )
            };
            Outcome::text(ToolOutput::done(text))
        }
        Err(e) => Outcome::text(ToolOutput::failed(e)),
    }
}

fn execute_machine_session(o: &Options, machine: &str, session_id: Option<&str>) -> Outcome {
    let Some(fleet) = &o.fleet else {
        return Outcome::text(ToolOutput::with_status(
            ToolStatus::Refused,
            "Multi-machine tools aren't available in this turn.",
        ));
    };
    match session_id {
        None => match fleet.list_sessions(machine) {
            Ok(sessions) if sessions.is_empty() => {
                Outcome::text(ToolOutput::done(format!("No saved sessions on {machine}.")))
            }
            Ok(sessions) => {
                let lines: Vec<String> = sessions
                    .into_iter()
                    .take(30)
                    .map(|s| {
                        let proj = s.project.map(|p| format!(" @{p}")).unwrap_or_default();
                        let state = if s.running { " [running]" } else { "" };
                        format!("- {}{proj}{state}: {}", s.id, s.title)
                    })
                    .collect();
                Outcome::text(ToolOutput::done(lines.join("\n")))
            }
            Err(e) => Outcome::text(ToolOutput::failed(e)),
        },
        Some(raw) => {
            let Some(sid) = crate::ids::SessionId::parse(raw) else {
                return Outcome::text(ToolOutput::failed(format!("invalid session_id {raw:?}")));
            };
            match fleet.read_session(machine, &sid) {
                Ok(detail) => {
                    let state = if detail.running { "running" } else { "idle" };
                    Outcome::text(ToolOutput::done(format!(
                        "Machine: {}\nSession: {} ({state})\n\n{}",
                        detail.machine, detail.session_id, detail.transcript_summary
                    )))
                }
                Err(e) => Outcome::text(ToolOutput::failed(e)),
            }
        }
    }
}

fn execute_remote_tool_direct(o: &Options, call: &ToolCall) -> Outcome {
    let Some(fleet) = &o.fleet else {
        return Outcome::text(ToolOutput::with_status(
            ToolStatus::Refused,
            "Multi-machine tools aren't available in this turn.",
        ));
    };
    let Some((machine, rname, rargs, rproj)) = remote_tool_spec(call) else {
        return Outcome::text(ToolOutput::failed("not a remote tool"));
    };
    match fleet.run_tool(machine, rname, rargs, o.act, o.effective_permission_mode(), rproj) {
        Ok(crate::fleet_bridge::FleetToolOutcome::Completed { output, .. }) => Outcome::text(output),
        Ok(crate::fleet_bridge::FleetToolOutcome::NeedsApproval { approval_id, reason, .. }) => {
            let _ = fleet.approve_tool(
                machine,
                &approval_id,
                crate::event::Decision::Deny { note: Some("requires interactive approval".into()) },
            );
            Outcome::text(ToolOutput::with_status(
                ToolStatus::Refused,
                format!(
                    "Blocked on {machine} (requires interactive approval; switch composer permissions to Auto or run in a native turn): {reason}"
                ),
            ))
        }
        Err(e) => Outcome::text(ToolOutput::failed(e)),
    }
}

/// After an action: what it did, then a fresh look at the screen.
fn after_action(desktop: &mut Desktop<'_>, done: Result<String, String>) -> Outcome {
    match done {
        Err(e) => Outcome::text(ToolOutput::failed(e)),
        Ok(done) => {
            std::thread::sleep(Duration::from_millis(600));
            let obs = desktop.observe();
            let text = format!("{done}\n\n{}", obs.text);
            let mut output = ToolOutput::done(done);
            output.image = obs.image.clone();
            Outcome { output, for_model: text, image: obs.image, memory_changed: false }
        }
    }
}

const CLIPBOARD_DEFAULT_CHARS: usize = 32_000;
const CLIPBOARD_MAX_CHARS: usize = 128_000;
const CLIPBOARD_RAW_CAP_BYTES: usize = 2 * 1024 * 1024;
const CLIPBOARD_IMAGE_CAP_BYTES: usize = 16 * 1024 * 1024;
const CLIPBOARD_TIMEOUT: Duration = Duration::from_secs(3);

struct CmdRaw {
    exit_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: String,
    truncated: bool,
    timed_out: bool,
    cancelled: bool,
}

fn run_clipboard_cmd(
    prefix: &[String],
    program: &str,
    args: &[&str],
    cancel: &AtomicBool,
) -> Result<CmdRaw, std::io::Error> {
    run_clipboard_cmd_capped(prefix, program, args, CLIPBOARD_RAW_CAP_BYTES, cancel)
}

fn run_clipboard_cmd_capped(
    prefix: &[String],
    program: &str,
    args: &[&str],
    cap_bytes: usize,
    cancel: &AtomicBool,
) -> Result<CmdRaw, std::io::Error> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    let mut argv: Vec<String> = prefix.to_vec();
    argv.push(program.to_owned());
    argv.extend(args.iter().map(|s| (*s).to_owned()));
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut truncated = false;
        if let Some(ref mut r) = stdout_pipe {
            let mut chunk = [0u8; 8192];
            while let Ok(n) = r.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let room = cap_bytes.saturating_sub(buf.len());
                if room > 0 {
                    buf.extend_from_slice(&chunk[..n.min(room)]);
                }
                if n > room {
                    truncated = true;
                }
            }
        }
        (buf, truncated)
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stderr_pipe {
            let _ = r.take(16 * 1024).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let started = Instant::now();
    let mut timed_out = false;
    let mut cancelled = false;
    let exit_code = loop {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        if started.elapsed() >= CLIPBOARD_TIMEOUT {
            timed_out = true;
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        match child.try_wait()? {
            Some(status) => break status.code(),
            None => std::thread::sleep(Duration::from_millis(15)),
        }
    };

    let (stdout, truncated) = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    Ok(CmdRaw { exit_code, stdout, stderr, truncated, timed_out, cancelled })
}

/// Choose the best UTF-8/text MIME type from `wl-paste --list-types`.
fn select_clipboard_text_mime(types: &[String]) -> Option<String> {
    let preferred = [
        "text/plain;charset=utf-8",
        "text/plain",
        "utf8_string",
        "application/json",
    ];
    for want in preferred {
        if let Some(found) = types.iter().find(|t| t.trim().eq_ignore_ascii_case(want)) {
            return Some(found.trim().to_owned());
        }
    }
    if let Some(found) = types.iter().find(|t| t.trim().to_ascii_lowercase().starts_with("text/")) {
        return Some(found.trim().to_owned());
    }
    types.iter().find(|t| t.trim().eq_ignore_ascii_case("string")).map(|t| t.trim().to_owned())
}

/// Paginate clipboard text losslessly on UTF-8 character boundaries.
fn paginate_clipboard_text(text: &str, offset: Option<usize>, max_chars: Option<usize>, raw_truncated: bool) -> ToolOutput {
    let total_chars = text.chars().count();
    if total_chars == 0 {
        return ToolOutput::done("The clipboard is empty.");
    }
    let start = offset.unwrap_or(0);
    let limit = max_chars.unwrap_or(CLIPBOARD_DEFAULT_CHARS).clamp(500, CLIPBOARD_MAX_CHARS);
    if start >= total_chars {
        return ToolOutput::done(format!(
            "Offset {start} is past the end of the clipboard ({total_chars} characters total)."
        ));
    }
    let slice: String = text.chars().skip(start).take(limit).collect();
    let end = start + slice.chars().count();
    let more = end < total_chars || raw_truncated;
    if start == 0 && !more {
        ToolOutput::done(slice)
    } else {
        let mut note = format!("\n\n(clipboard chars {start}..{end} of {total_chars}");
        if raw_truncated {
            note.push_str("+; raw read capped at 2 MiB");
        }
        if end < total_chars {
            note.push_str(&format!("; call read_clipboard(offset={end}) for more"));
        }
        note.push(')');
        ToolOutput {
            status: ToolStatus::Done,
            text: format!("{slice}{note}"),
            exit_code: Some(0),
            image: None,
            truncated: more,
        }
    }
}

/// Choose the best supported image MIME type from `wl-paste --list-types`.
fn select_clipboard_image_mime(types: &[String]) -> Option<String> {
    let preferred = ["image/png", "image/jpeg", "image/webp", "image/gif"];
    for want in preferred {
        if let Some(found) = types.iter().find(|t| t.trim().eq_ignore_ascii_case(want)) {
            return Some(found.trim().to_owned());
        }
    }
    None
}

fn read_clipboard(
    o: &Options,
    files_dir: &Path,
    offset: Option<usize>,
    max_chars: Option<usize>,
    cancel: &AtomicBool,
) -> Outcome {
    if !o.clipboard {
        return Outcome::text(ToolOutput::with_status(ToolStatus::Refused, "Clipboard access is off."));
    }

    // 1. Wayland (`wl-paste`), the native Sekka/Aizome path.
    match run_clipboard_cmd(&o.user_command_prefix, "wl-paste", &["--list-types"], cancel) {
        Ok(list) if list.cancelled => return Outcome::text(ToolOutput::with_status(ToolStatus::Cancelled, "cancelled")),
        Ok(list) if list.timed_out => {
            return Outcome::text(ToolOutput::with_status(ToolStatus::TimedOut, "wl-paste timed out"));
        }
        Ok(list) => {
            let stderr_low = list.stderr.to_ascii_lowercase();
            if list.exit_code == Some(0) {
                let types: Vec<String> = String::from_utf8_lossy(&list.stdout)
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                if types.is_empty() {
                    return Outcome::text(ToolOutput::done("The clipboard is empty."));
                }
                if let Some(mime) = select_clipboard_text_mime(&types) {
                    match run_clipboard_cmd(
                        &o.user_command_prefix,
                        "wl-paste",
                        &["--no-newline", "--type", &mime],
                        cancel,
                    ) {
                        Ok(res) if res.cancelled => {
                            return Outcome::text(ToolOutput::with_status(ToolStatus::Cancelled, "cancelled"));
                        }
                        Ok(res) if res.timed_out => {
                            return Outcome::text(ToolOutput::with_status(ToolStatus::TimedOut, "wl-paste timed out"));
                        }
                        Ok(res) if res.exit_code == Some(0) => {
                            let text = String::from_utf8_lossy(&res.stdout);
                            return Outcome::text(paginate_clipboard_text(&text, offset, max_chars, res.truncated));
                        }
                        Ok(res) => {
                            let msg = res.stderr.trim();
                            if msg.to_ascii_lowercase().contains("nothing is copied")
                                || msg.to_ascii_lowercase().contains("no selection")
                            {
                                return Outcome::text(ToolOutput::done("The clipboard is empty."));
                            }
                            return Outcome::text(ToolOutput::failed(if msg.is_empty() {
                                "wl-paste failed to read clipboard".into()
                            } else {
                                format!("wl-paste failed: {msg}")
                            }));
                        }
                        Err(e) => return Outcome::text(ToolOutput::failed(format!("couldn't run wl-paste: {e}"))),
                    }
                }
                if let Some(img_mime) = select_clipboard_image_mime(&types) {
                    match run_clipboard_cmd_capped(
                        &o.user_command_prefix,
                        "wl-paste",
                        &["--type", &img_mime],
                        CLIPBOARD_IMAGE_CAP_BYTES,
                        cancel,
                    ) {
                        Ok(res) if res.cancelled => {
                            return Outcome::text(ToolOutput::with_status(ToolStatus::Cancelled, "cancelled"));
                        }
                        Ok(res) if res.timed_out => {
                            return Outcome::text(ToolOutput::with_status(ToolStatus::TimedOut, "wl-paste timed out"));
                        }
                        Ok(res) if res.exit_code == Some(0) && !res.stdout.is_empty() && !res.truncated => {
                            let ext = match img_mime.to_ascii_lowercase().as_str() {
                                "image/jpeg" => "jpg",
                                "image/webp" => "webp",
                                "image/gif" => "gif",
                                _ => "png",
                            };
                            let _ = std::fs::create_dir_all(files_dir);
                            let path = files_dir.join(format!("clipboard-{}.{ext}", crate::ids::random_hex(4)));
                            if let Err(e) = std::fs::write(&path, &res.stdout) {
                                return Outcome::text(ToolOutput::failed(format!(
                                    "couldn't save clipboard image: {e}"
                                )));
                            }
                            let msg = format!(
                                "Clipboard image ({img_mime}, {} bytes) saved to {}.",
                                res.stdout.len(),
                                path.display()
                            );
                            let mut output = ToolOutput::done(msg.clone());
                            output.image = Some(path.clone());
                            return Outcome {
                                output,
                                for_model: msg,
                                image: o.vision.then_some(path),
                                memory_changed: false,
                            };
                        }
                        _ => {}
                    }
                }
                let preview: Vec<&str> = types.iter().take(6).map(String::as_str).collect();
                return Outcome::text(ToolOutput::done(format!(
                    "The clipboard currently holds non-text data ({}), not text.",
                    preview.join(", ")
                )));
            } else if stderr_low.contains("nothing is copied") || stderr_low.contains("no selection") {
                return Outcome::text(ToolOutput::done("The clipboard is empty."));
            } else if !stderr_low.contains("wayland") && !stderr_low.contains("display") {
                return Outcome::text(ToolOutput::failed(format!("wl-paste failed: {}", list.stderr.trim())));
            }
            // Otherwise fall through to X11 fallback if Wayland display wasn't reachable.
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Outcome::text(ToolOutput::failed(format!("couldn't run wl-paste: {e}"))),
    }

    // 2. X11 fallback (`xclip` / `xsel`) for non-Wayland environments.
    for (prog, args) in [("xclip", &["-o", "-selection", "clipboard"][..]), ("xsel", &["-ob"][..])] {
        match run_clipboard_cmd(&o.user_command_prefix, prog, args, cancel) {
            Ok(res) if res.cancelled => {
                return Outcome::text(ToolOutput::with_status(ToolStatus::Cancelled, "cancelled"));
            }
            Ok(res) if res.timed_out => {
                return Outcome::text(ToolOutput::with_status(ToolStatus::TimedOut, format!("{prog} timed out")));
            }
            Ok(res) if res.exit_code == Some(0) => {
                let text = String::from_utf8_lossy(&res.stdout);
                return Outcome::text(paginate_clipboard_text(&text, offset, max_chars, res.truncated));
            }
            Ok(_) | Err(_) => continue,
        }
    }

    Outcome::text(ToolOutput::failed(
        "couldn't read the clipboard: wl-paste (Wayland) is unavailable or not connected to a display",
    ))
}

/// Through tasuke-helper: pkexec asks for the password, or directly when
/// Tasuke itself runs as root (the evaluation VM). It can't be cancelled
/// part-way: the person can't signal a root process.
fn run_as_root(command: &str, purpose: &str, timeout_seconds: u32) -> ToolOutput {
    use crate::root::{RootError, RootRequest};
    let request = RootRequest { command: command.to_owned(), purpose: purpose.to_owned(), timeout_seconds };
    match crate::root::run_as_root(&request) {
        Ok(r) if r.refused.is_some() => ToolOutput::with_status(ToolStatus::Refused, r.refused.unwrap_or_default()),
        Ok(r) => {
            let run = exec::Run {
                exit_code: r.exit_code,
                output: r.output,
                truncated: r.truncated,
                timed_out: r.timed_out,
                cancelled: false,
            };
            run_output(&run, Duration::from_secs(u64::from(timeout_seconds)))
        }
        Err(RootError::Dismissed) => {
            ToolOutput::with_status(ToolStatus::Denied, "The person closed the password dialog; nothing ran.")
        }
        Err(RootError::NotAuthorized) => ToolOutput::with_status(
            ToolStatus::Denied,
            "The administrator password wasn't given or wasn't accepted; nothing ran.",
        ),
        Err(e) => ToolOutput::failed(e.to_string()),
    }
}

fn read_file(path: &Path, offset: Option<u64>, limit: Option<u64>) -> ToolOutput {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => return ToolOutput::failed(format!("{}: {e}", path.display())),
    };
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return ToolOutput::done(format!("{} is a binary file ({} bytes).", path.display(), bytes.len()));
    }
    let text = String::from_utf8_lossy(&bytes);
    let total = text.lines().count() as u64;
    let start = offset.unwrap_or(1).max(1);
    let n = limit.unwrap_or(READ_LINES).min(READ_LINES);
    let mut out = String::new();
    let mut shown = 0;
    for line in text.lines().skip((start - 1) as usize).take(n as usize) {
        if out.len() + line.len() > exec::OUTPUT_CAP {
            break;
        }
        out.push_str(line);
        out.push('\n');
        shown += 1;
    }
    let end = start + shown - 1;
    let header = if total == 0 {
        format!("{} is empty.", path.display())
    } else if shown == 0 {
        format!("{} has {total} lines; none from line {start}.", path.display())
    } else if start == 1 && end >= total {
        format!("{} ({total} lines):", path.display())
    } else {
        format!("{} (lines {start}–{end} of {total}):", path.display())
    };
    let mut o = ToolOutput::done(format!("{header}\n{out}"));
    o.truncated = end < total;
    o
}

/// Write atomically, keeping an existing file's owner and mode; a new file
/// written as root belongs to its folder's owner (the eval's root writing
/// into a person's home).
fn write_file(path: &Path, content: &str) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let dir = path.parent().ok_or("no folder")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let existing = std::fs::metadata(path).ok();
    let owner = existing
        .as_ref()
        .map(|m| (m.uid(), m.gid()))
        .or_else(|| std::fs::metadata(dir).ok().map(|m| (m.uid(), m.gid())));
    let tmp =
        dir.join(format!(".{}.tasuke-{}", path.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    std::fs::write(&tmp, content).map_err(|e| format!("{}: {e}", tmp.display()))?;
    if let Some(m) = &existing {
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(m.mode() & 0o7777));
    }
    // SAFETY: geteuid can't fail.
    if unsafe { libc::geteuid() } == 0
        && let Some((uid, gid)) = owner
    {
        let _ = std::os::unix::fs::chown(&tmp, Some(uid), Some(gid));
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", path.display())
    })
}

fn unified_diff(old: &str, new: &str, path: &Path) -> String {
    let name = path.display().to_string();
    similar::TextDiff::from_lines(old, new).unified_diff().context_radius(3).header(&name, &name).to_string()
}

fn parse_forge_pr_url(raw: &str) -> Option<(Option<String>, u64)> {
    let rest = raw.strip_prefix("https://").or_else(|| raw.strip_prefix("http://"))?;
    let (_, path) = rest.split_once('/')?;
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() >= 4 && matches!(segs[2], "pull" | "pulls") {
        let num = segs[3].split(['#', '?', '/']).next()?.parse::<u64>().ok()?;
        if num > 0 {
            return Some((Some(format!("{}/{}", segs[0], segs[1])), num));
        }
    }
    if segs.len() >= 5 && segs[2] == "-" && segs[3] == "merge_requests" {
        let num = segs[4].split(['#', '?', '/']).next()?.parse::<u64>().ok()?;
        if num > 0 {
            return Some((Some(format!("{}/{}", segs[0], segs[1])), num));
        }
    }
    None
}

fn parse_forge_issue_url(raw: &str) -> Option<(Option<String>, u64)> {
    let rest = raw.strip_prefix("https://").or_else(|| raw.strip_prefix("http://"))?;
    let (_, path) = rest.split_once('/')?;
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() >= 4 && segs[2] == "issues" {
        let num = segs[3].split(['#', '?', '/']).next()?.parse::<u64>().ok()?;
        if num > 0 {
            return Some((Some(format!("{}/{}", segs[0], segs[1])), num));
        }
    }
    if segs.len() >= 5 && segs[2] == "-" && segs[3] == "issues" {
        let num = segs[4].split(['#', '?', '/']).next()?.parse::<u64>().ok()?;
        if num > 0 {
            return Some((Some(format!("{}/{}", segs[0], segs[1])), num));
        }
    }
    None
}

fn execute_link_pull_request(
    o: &Options,
    url: Option<&str>,
    number: Option<u64>,
    repo: Option<&str>,
    state: Option<&str>,
) -> Outcome {
    let Some(sid) = o.session.as_ref() else {
        return Outcome::text(ToolOutput::failed("No active session to link a PR to."));
    };
    let parsed = url.and_then(parse_forge_pr_url);
    if url.is_some() && parsed.is_none() && number.is_none() {
        return Outcome::text(ToolOutput::failed(
            "Could not parse a pull/merge request number from that URL. Pass a valid PR URL or `number`.",
        ));
    }
    let Some(num) = number.or_else(|| parsed.as_ref().map(|(_, n)| *n)).filter(|&n| n > 0) else {
        return Outcome::text(ToolOutput::failed("Pass a valid PR `url` or positive `number`."));
    };
    let clean_url = url.filter(|u| u.starts_with("https://") || u.starts_with("http://")).map(str::to_owned);
    let clean_repo = repo
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| parsed.and_then(|(r, _)| r));
    let linked = crate::session::LinkedPr {
        number: num,
        url: clean_url.clone(),
        repo: clean_repo,
        state: state.map(str::to_owned),
    };
    match crate::session::Session::load(&o.data_dir, sid).and_then(|mut s| s.set_linked_pr(Some(linked))) {
        Ok(()) => Outcome::text(ToolOutput::done(match clean_url {
            Some(u) => format!("Linked PR #{num} ({u}) to this conversation."),
            None => format!("Linked PR #{num} to this conversation."),
        })),
        Err(e) => Outcome::text(ToolOutput::failed(format!("Could not persist linked PR: {e}"))),
    }
}

fn execute_link_issue(
    o: &Options,
    url: Option<&str>,
    number: Option<u64>,
    repo: Option<&str>,
    state: Option<&str>,
) -> Outcome {
    let Some(sid) = o.session.as_ref() else {
        return Outcome::text(ToolOutput::failed("No active session to link an issue to."));
    };
    let parsed = url.and_then(parse_forge_issue_url);
    if url.is_some() && parsed.is_none() && number.is_none() {
        return Outcome::text(ToolOutput::failed(
            "Could not parse an issue number from that URL. Pass a valid issue URL or `number`.",
        ));
    }
    let Some(num) = number.or_else(|| parsed.as_ref().map(|(_, n)| *n)).filter(|&n| n > 0) else {
        return Outcome::text(ToolOutput::failed("Pass a valid issue `url` or positive `number`."));
    };
    let clean_url = url.filter(|u| u.starts_with("https://") || u.starts_with("http://")).map(str::to_owned);
    let clean_repo = repo
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| parsed.and_then(|(r, _)| r));
    let linked = crate::session::LinkedIssue {
        number: num,
        url: clean_url.clone(),
        repo: clean_repo,
        state: state.map(str::to_owned),
    };
    match crate::session::Session::load(&o.data_dir, sid).and_then(|mut s| s.set_linked_issue(Some(linked))) {
        Ok(()) => Outcome::text(ToolOutput::done(match clean_url {
            Some(u) => format!("Linked issue #{num} ({u}) to this conversation."),
            None => format!("Linked issue #{num} to this conversation."),
        })),
        Err(e) => Outcome::text(ToolOutput::failed(format!("Could not persist linked issue: {e}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> Options {
        let mut o = Options::new("http://x/v1", "m");
        o.skills = crate::skills::Skills::default();
        o
    }

    #[test]
    fn modes_decide_what_is_offered() {
        let mut o = opts();
        let n = names(&schemas(&o, (1440, 900)));
        assert!(n.contains(&"run_as_root".to_owned()) && n.contains(&"write_file".to_owned()));
        assert!(!n.contains(&"click".to_owned()));
        o.act = false;
        let n = names(&schemas(&o, (1440, 900)));
        assert!(!n.contains(&"run_as_root".to_owned()) && !n.contains(&"edit_file".to_owned()));
        assert!(n.contains(&"run_command".to_owned()));
        o.act = true;
        o.desktop_control = true;
        o.set_of_marks = true;
        let n = names(&schemas(&o, (1440, 900)));
        assert!(n.contains(&"click_element".to_owned()) && n.contains(&"ui_elements".to_owned()));
        assert!(!n.contains(&"screenshot".to_owned()), "no images for a model without vision");
    }

    #[test]
    fn arguments_are_checked() {
        let o = opts();
        let cancel = AtomicBool::new(false);
        let d = Desktop::new(&o, &cancel, std::env::temp_dir());
        let offered = names(&schemas(&o, (1440, 900)));
        let c = parse("run_command", r#"{"command":"ls","purpose":"look","timeout":9999}"#, &offered, &d);
        assert_eq!(c, ToolCall::RunCommand { command: "ls".into(), purpose: "look".into(), timeout_seconds: 300 });
        let c = parse("run_command", r#""{\"command\":\"ls\"}""#, &offered, &d);
        assert!(matches!(c, ToolCall::RunCommand { .. }), "double-encoded arguments: {c:?}");
        assert!(matches!(parse("run_command", "{}", &offered, &d), ToolCall::Invalid { .. }));
        assert!(matches!(parse("run_command", "[1]", &offered, &d), ToolCall::Invalid { .. }));
        assert!(matches!(parse("rm_everything", "{}", &offered, &d), ToolCall::Invalid { .. }));
        assert!(matches!(parse("click_element", r#"{"mark":3}"#, &offered, &d), ToolCall::Invalid { .. }));
        let home = home_dir();
        let c = parse("read_file", r#"{"path":"~/x.txt","limit":9000}"#, &offered, &d);
        assert_eq!(c, ToolCall::ReadFile { path: home.join("x.txt"), offset: None, limit: Some(400) });
    }

    #[test]
    fn typing_requires_a_text_control_including_terminal_and_multiline_editors() {
        let mut o = opts();
        o.desktop_control = true;
        o.set_of_marks = true;
        let cancel = AtomicBool::new(false);
        let mut d = Desktop::new(&o, &cancel, std::env::temp_dir());
        let offered = names(&schemas(&o, (1440, 900)));
        for role in ["list", "button", "textinput", "multilinetextinput", "searchinput", "passwordinput"] {
            d.marks = vec![crate::desktop::Mark {
                id: MarkId(1),
                role: role.into(),
                label: "control".into(),
                state: String::new(),
                area: crate::desktop::Area { x: 0.0, y: 0.0, w: 100.0, h: 20.0 },
                place: "window".into(),
            }];
            let typed = parse("type_into", r#"{"mark":1,"text":"hello"}"#, &offered, &d);
            if matches!(role, "list" | "button") {
                assert!(matches!(typed, ToolCall::Invalid { .. }), "{role}: {typed:?}");
            } else {
                assert!(matches!(typed, ToolCall::TypeInto { .. }), "{role}: {typed:?}");
            }
            assert!(matches!(parse("click_element", r#"{"mark":1}"#, &offered, &d), ToolCall::ClickElement { .. }));
        }
    }

    #[test]
    fn edits_must_match_once() {
        let dir = std::env::temp_dir().join(format!("tasuke-edit-{}", crate::ids::random_hex(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.toml");
        std::fs::write(&f, "theme = \"night\"\nx = 1\nx = 1\n").unwrap();
        let o = opts();
        let cancel = AtomicBool::new(false);
        let d = Desktop::new(&o, &cancel, dir.clone());
        let offered = names(&schemas(&o, (1, 1)));
        let args = |old: &str| json!({"path": f, "old": old, "new": "theme = \"day\""}).to_string();
        assert!(matches!(parse("edit_file", &args("x = 1"), &offered, &d), ToolCall::Invalid { .. }));
        assert!(matches!(parse("edit_file", &args("nope"), &offered, &d), ToolCall::Invalid { .. }));
        let call = parse("edit_file", &args("theme = \"night\""), &offered, &d);
        let ToolCall::EditFile { diff, .. } = &call else { panic!("{call:?}") };
        assert!(diff.contains("-theme = \"night\"") && diff.contains("+theme = \"day\""));
        let mut d = d;
        let out = execute(&call, &o, &mut d, &cancel, false);
        assert_eq!(out.output.status, ToolStatus::Done);
        assert!(std::fs::read_to_string(&f).unwrap().starts_with("theme = \"day\""));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn files_keep_their_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("tasuke-write-{}", crate::ids::random_hex(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("s.sh");
        std::fs::write(&f, "old").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o750)).unwrap();
        write_file(&f, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "new");
        assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o750);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reading_pages_and_spots_binaries() {
        let dir = std::env::temp_dir().join(format!("tasuke-read-{}", crate::ids::random_hex(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("l.txt");
        std::fs::write(&f, (1..=1000).map(|i| format!("line {i}\n")).collect::<String>()).unwrap();
        let o = read_file(&f, Some(10), Some(5));
        assert!(
            o.text.contains("(lines 10–14 of 1000)") && o.text.contains("line 14\n") && !o.text.contains("line 15")
        );
        assert!(o.truncated);
        std::fs::write(&f, b"\x00\x01binary").unwrap();
        assert!(read_file(&f, None, None).text.contains("binary file"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn read_only_vision_tools_work_without_desktop_control_or_act() {
        let mut o = opts();
        o.act = false;
        o.desktop_control = false;
        o.vision = true;
        o.screen_vision = true;
        let offered = names(&schemas(&o, (1024, 576)));
        assert!(offered.contains(&"look_at_screen".to_owned()));
        assert!(offered.contains(&"zoom_screen".to_owned()));
        assert!(!offered.contains(&"click".to_owned()));
        assert!(!offered.contains(&"type_text".to_owned()));

        let cancel = AtomicBool::new(false);
        let dir = std::env::temp_dir().join(format!("tasuke-vision-tool-{}", crate::ids::random_hex(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let mut d = Desktop::new(&o, &cancel, dir.clone());
        let frame = std::sync::Arc::new(crate::vision::CapturedFrame::from_rgba(
            1,
            crate::vision::CaptureTarget::FocusedWindow,
            1920,
            1080,
            vec![128u8; 1920 * 1080 * 4],
            Some(crate::vision::WindowContext {
                id: Some(7),
                title: "World of Warcraft".into(),
                app_id: "wow.exe".into(),
                output: None,
                x: 0.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0,
            }),
            9,
        ));
        d.attach_preflight(frame);

        let look = parse("look_at_screen", r#"{}"#, &offered, &d);
        assert_eq!(approval(&look, &o, false), Approval::None);
        let out = execute(&look, &o, &mut d, &cancel, false);
        assert_eq!(out.output.status, ToolStatus::Done);
        assert!(out.image.as_ref().is_some_and(|p| p.exists()));
        assert!(out.for_model.contains("World of Warcraft"));

        let zoom = parse("zoom_screen", r#"{"x":100,"y":50,"width":200,"height":120}"#, &offered, &d);
        assert_eq!(approval(&zoom, &o, false), Approval::None);
        let zout = execute(&zoom, &o, &mut d, &cancel, false);
        assert_eq!(zout.output.status, ToolStatus::Done);
        assert!(zout.image.as_ref().is_some_and(|p| p.exists()));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn memory_tools_store_recall_and_update_state() {
        let dir = std::env::temp_dir().join(format!("tasuke-mem-tools-{}", crate::ids::random_hex(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let mut o = opts();
        o.data_dir = crate::options::DataDir::new(&dir);
        let cancel = AtomicBool::new(false);
        let mut d = Desktop::new(&o, &cancel, dir.clone());
        let offered = names(&schemas(&o, (1024, 576)));
        assert!(offered.contains(&"recall_memory".to_owned()));
        assert!(offered.contains(&"update_state".to_owned()));

        let rem = parse(
            "remember",
            r#"{"text":"Farming Scarlet Monastery Graveyard for silk cloth","category":"game","tags":["wow","gold"],"pinned":true}"#,
            &offered,
            &d,
        );
        let out = execute(&rem, &o, &mut d, &cancel, false);
        assert_eq!(out.output.status, ToolStatus::Done);
        assert!(out.memory_changed);

        let rec = parse("recall_memory", r#"{"query":"Scarlet silk","category":"game","limit":4}"#, &offered, &d);
        let rout = execute(&rec, &o, &mut d, &cancel, false);
        assert_eq!(rout.output.status, ToolStatus::Done);
        assert!(rout.for_model.contains("Scarlet Monastery"));

        let st = parse(
            "update_state",
            r#"{"scope":"wow","key":"zone","value":"Tirisfal Glades"}"#,
            &offered,
            &d,
        );
        let sout = execute(&st, &o, &mut d, &cancel, false);
        assert_eq!(sout.output.status, ToolStatus::Done);
        assert!(sout.memory_changed);
        assert_eq!(
            Memory::load(&o.data_dir).unwrap().get_state("wow", "zone").unwrap().as_deref(),
            Some("Tirisfal Glades")
        );

        // Raw SQLite tools: non-destructive CREATE/INSERT + REGEXP query work with Approval::None.
        assert!(offered.contains(&"memory_query".to_owned()));
        assert!(offered.contains(&"memory_exec".to_owned()));
        let create = parse(
            "memory_exec",
            r#"{"sql":"CREATE TABLE quests(id INT PRIMARY KEY, name TEXT); INSERT INTO quests VALUES (1, 'Tiger Mastery');","purpose":"Track quests"}"#,
            &offered,
            &d,
        );
        assert_eq!(approval(&create, &o, false), Approval::None);
        let cout = execute(&create, &o, &mut d, &cancel, false);
        assert_eq!(cout.output.status, ToolStatus::Done);
        assert!(cout.memory_changed);

        let q = parse("memory_query", r#"{"sql":"SELECT name FROM quests WHERE name REGEXP '^Tiger'"}"#, &offered, &d);
        assert_eq!(approval(&q, &o, false), Approval::None);
        let qout = execute(&q, &o, &mut d, &cancel, false);
        assert_eq!(qout.output.status, ToolStatus::Done);
        assert!(qout.for_model.contains("Tiger Mastery"));

        // Destructive SQL asks approval; protected core-table mutation is refused outright.
        let drop_custom = parse("memory_exec", r#"{"sql":"DROP TABLE quests"}"#, &offered, &d);
        assert!(matches!(approval(&drop_custom, &o, false), Approval::Ask { .. }));
        let drop_core = parse("memory_exec", r#"{"sql":"DROP TABLE notes"}"#, &offered, &d);
        assert!(matches!(approval(&drop_core, &o, false), Approval::Refused { .. }));

        // Project/multi-session/global memory tools (`remember`, `tag_memory`, `recall_memory`).
        drop(d);
        o.project = Some("wow-quest-pilot".into());
        o.session = Some(crate::ids::SessionId::parse("20261207-1111").unwrap());
        let mut d = Desktop::new(&o, &cancel, dir.clone());
        let scoped = parse(
            "remember",
            r#"{"text":"QuestPilotStockades saves per-character","projects":["current"],"sessions":["current","20261207-2222"]}"#,
            &offered,
            &d,
        );
        let sout = execute(&scoped, &o, &mut d, &cancel, false);
        assert_eq!(sout.output.status, ToolStatus::Done);
        assert!(sout.for_model.contains("@wow-quest-pilot"), "{}", sout.for_model);
        assert!(sout.for_model.contains("2 session(s)"), "{}", sout.for_model);

        let tag_call = parse(
            "tag_memory",
            r#"{"id":"m2","add_sessions":["20261207-3333"],"add_projects":["sekka"]}"#,
            &offered,
            &d,
        );
        assert_eq!(approval(&tag_call, &o, false), Approval::None);
        let tout = execute(&tag_call, &o, &mut d, &cancel, false);
        assert_eq!(tout.output.status, ToolStatus::Done);
        assert!(tout.memory_changed);
        assert!(tout.for_model.contains("@sekka"), "{}", tout.for_model);
        assert!(tout.for_model.contains("20261207-3333"), "{}", tout.for_model);

        let gsearch = parse("recall_memory", r#"{"query":"*","scope":"global"}"#, &offered, &d);
        let gout = execute(&gsearch, &o, &mut d, &cancel, false);
        assert!(gout.for_model.contains("Scarlet Monastery"), "{}", gout.for_model);
        assert!(!gout.for_model.contains("QuestPilotStockades"), "{}", gout.for_model);

        let ssearch = parse(
            "recall_memory",
            r#"{"query":"Stockades","scope":"session","session":"20261207-3333"}"#,
            &offered,
            &d,
        );
        let ssout = execute(&ssearch, &o, &mut d, &cancel, false);
        assert!(ssout.for_model.contains("QuestPilotStockades"), "{}", ssout.for_model);

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn approvals_follow_the_modes() {
        let mut o = opts();
        let root =
            ToolCall::RunAsRoot { command: "systemctl restart x".into(), purpose: String::new(), timeout_seconds: 60 };
        assert!(matches!(approval(&root, &o, false), Approval::AskRoot { .. }));
        let click = ToolCall::Click { at: ScreenPoint { x: 1.0, y: 1.0 }, button: MouseButton::Left };
        assert!(matches!(approval(&click, &o, false), Approval::Refused { .. }));
        o.desktop_control = true;
        assert!(matches!(approval(&click, &o, false), Approval::Ask { .. }));
        assert_eq!(approval(&click, &o, true), Approval::None);
        o.act = false;
        assert!(matches!(approval(&root, &o, false), Approval::Refused { .. }));
        assert_eq!(approval(&ToolCall::LoadSkill { name: "x".into(), section: None }, &o, false), Approval::None);
        assert_eq!(approval(&ToolCall::SearchConversations { query: "x".into() }, &o, false), Approval::None);
        assert!(matches!(
            approval(&ToolCall::ReadClipboard { offset: None, max_chars: None }, &o, false),
            Approval::Refused { .. }
        ));
        assert!(!names(&schemas(&o, (1024, 576))).contains(&"read_clipboard".to_owned()));
        o.clipboard = true;
        assert_eq!(
            approval(&ToolCall::ReadClipboard { offset: None, max_chars: None }, &o, false),
            Approval::None
        );
        assert!(names(&schemas(&o, (1024, 576))).contains(&"read_clipboard".to_owned()));
    }

    #[test]
    fn auto_approve_commands_and_generic_tool_gating() {
        let mut o = opts();
        let var_cmd = ToolCall::RunCommand {
            command: r#"base="$HOME/work"; ls "$base""#.into(),
            purpose: "Inspect files".into(),
            timeout_seconds: 60,
        };
        let dangerous = ToolCall::RunCommand {
            command: "rm -rf ~".into(),
            purpose: "Wipe home".into(),
            timeout_seconds: 60,
        };
        let root = ToolCall::RunAsRoot {
            command: "systemctl restart foo".into(),
            purpose: "Restart foo".into(),
            timeout_seconds: 60,
        };

        // By default, var assignment asks.
        assert!(matches!(approval(&var_cmd, &o, false), Approval::Ask { .. }));
        // Turning on auto_approve_commands runs Ask commands without prompting,
        // while hard refusals and root commands remain strictly guarded.
        o.auto_approve_commands = true;
        assert_eq!(approval(&var_cmd, &o, false), Approval::None);
        assert!(matches!(approval(&dangerous, &o, false), Approval::Refused { .. }));
        assert!(matches!(approval(&root, &o, false), Approval::AskRoot { .. }));
        // Act=off still blocks non-read-only commands even if auto_approve_commands is true.
        o.act = false;
        assert!(matches!(approval(&var_cmd, &o, false), Approval::Refused { .. }));

        // Disabling generic tools hides their schemas and refuses calls.
        o.act = true;
        o.tools.generic.memory_sql = false;
        o.tools.generic.run_command = false;
        let offered = names(&schemas(&o, (1024, 576)));
        assert!(!offered.contains(&"memory_query".to_owned()));
        assert!(!offered.contains(&"memory_exec".to_owned()));
        assert!(!offered.contains(&"run_command".to_owned()));
        assert!(matches!(
            approval(&ToolCall::MemoryQuery { sql: "SELECT 1".into() }, &o, false),
            Approval::Refused { .. }
        ));
        assert!(matches!(approval(&var_cmd, &o, false), Approval::Refused { .. }));
    }

    #[test]
    fn permission_modes_distinguish_manual_auto_and_bypass() {
        use tasuke_models::PermissionMode;
        let mut o = opts();
        let write = ToolCall::WriteFile {
            path: std::path::PathBuf::from("/tmp/tasuke-perm-test.txt"),
            content: "hi".into(),
            diff: String::new(),
        };
        let priv_read = ToolCall::ReadFile {
            path: crate::options::home_dir().join(".ssh/id_ed25519"),
            offset: None,
            limit: None,
        };
        let mcp = ToolCall::McpApproval {
            server_label: "docs".into(),
            tool_name: "search".into(),
            arguments: "{}".into(),
        };
        let root = ToolCall::RunAsRoot {
            command: "systemctl restart foo".into(),
            purpose: "Restart foo".into(),
            timeout_seconds: 60,
        };
        let dangerous = ToolCall::RunCommand {
            command: "rm -rf ~".into(),
            purpose: "Wipe home".into(),
            timeout_seconds: 60,
        };

        // Manual: asks for edits, private reads, MCP, and root.
        o.set_permission_mode(PermissionMode::Manual);
        assert!(matches!(approval(&write, &o, false), Approval::Ask { .. }));
        assert!(matches!(approval(&priv_read, &o, false), Approval::Ask { .. }));
        assert!(matches!(approval(&mcp, &o, false), Approval::Ask { .. }));

        // Auto: approves edits, still asks for private reads, MCP, and root.
        o.set_permission_mode(PermissionMode::Auto);
        assert_eq!(approval(&write, &o, false), Approval::None);
        assert!(matches!(approval(&priv_read, &o, false), Approval::Ask { .. }));
        assert!(matches!(approval(&mcp, &o, false), Approval::Ask { .. }));
        assert!(matches!(approval(&root, &o, false), Approval::AskRoot { .. }));
        assert!(matches!(approval(&dangerous, &o, false), Approval::Refused { .. }));

        // Bypass: skips user-level prompts, while root and hard refusals remain enforced.
        o.set_permission_mode(PermissionMode::Bypass);
        assert_eq!(approval(&write, &o, false), Approval::None);
        assert_eq!(approval(&priv_read, &o, false), Approval::None);
        assert_eq!(approval(&mcp, &o, false), Approval::None);
        assert!(matches!(approval(&root, &o, false), Approval::AskRoot { .. }));
        assert!(matches!(approval(&dangerous, &o, false), Approval::Refused { .. }));

        // Look-only (act=false) still refuses edits even if permission_mode is Bypass.
        o.act = false;
        assert!(matches!(approval(&write, &o, false), Approval::Refused { .. }));
    }

    #[test]
    fn stop_local_llm_allowed_with_approval_on_cloud_or_peer_model() {
        use tasuke_models::PermissionMode;
        let stop_llm = ToolCall::RunCommand {
            command: "systemctl --user stop tasuke-llm.service".into(),
            purpose: "Free GPU VRAM".into(),
            timeout_seconds: 30,
        };
        let mut o = opts();
        o.act = true;
        o.set_permission_mode(PermissionMode::Manual);
        assert!(matches!(approval(&stop_llm, &o, false), Approval::Refused { .. }));

        o.provider = Some(tasuke_models::CloudProvider::Google);
        assert!(matches!(approval(&stop_llm, &o, false), Approval::Ask { .. }));

        o.act = false;
        assert!(matches!(approval(&stop_llm, &o, false), Approval::Refused { .. }));

        o.provider = None;
        o.model_host = Some("sekka-5090".into());
        o.act = true;
        assert!(matches!(approval(&stop_llm, &o, false), Approval::Ask { .. }));
    }

    #[test]
    fn clipboard_mime_selection_and_pagination_preserve_large_exports() {
        assert_eq!(
            select_clipboard_text_mime(&["image/png".into(), "text/plain;charset=utf-8".into(), "text/plain".into()])
                .as_deref(),
            Some("text/plain;charset=utf-8")
        );
        assert_eq!(select_clipboard_text_mime(&["image/png".into(), "image/jpeg".into()]), None);
        assert_eq!(
            select_clipboard_text_mime(&["application/json".into()]).as_deref(),
            Some("application/json")
        );

        // Large single-line export (like a WoW character JSON/base64 export) paginates losslessly.
        let export = "A".repeat(1200) + &"B".repeat(800);
        let p1 = paginate_clipboard_text(&export, Some(0), Some(1000), false);
        assert!(p1.truncated);
        assert!(p1.text.starts_with(&"A".repeat(1000)));
        assert!(p1.text.contains("offset=1000"));
        let p2 = paginate_clipboard_text(&export, Some(1000), Some(1000), false);
        assert!(!p2.truncated);
        assert!(p2.text.starts_with(&("A".repeat(200) + &"B".repeat(800))));
    }

    #[test]
    fn machine_telemetry_tool_parses_approves_and_formats_comparison_report() {
        use crate::fleet_bridge::FleetTelemetryEntry;
        use tasuke_models::{
            BatteryHealth, CpuTelemetry, DiskSpace, DriveHealth, DriveKind, GpuTelemetry, HealthStatus,
            MachineTelemetry, MemoryTelemetry,
        };

        let mut o = opts();
        let entries = vec![
            FleetTelemetryEntry {
                name: "sekka-laptop".into(),
                is_local: true,
                reachable: true,
                telemetry: Some(MachineTelemetry {
                    collected_at_ms: 1000,
                    uptime_secs: Some(3 * 86_400 + 8 * 3_600),
                    load_avg: Some([1.15, 0.92, 0.84]),
                    cpu: CpuTelemetry {
                        usage_percent: Some(18.0),
                        threads: 16,
                        temp_celsius: Some(46.0),
                        model: Some("Core Ultra 7".into()),
                    },
                    memory: Some(MemoryTelemetry {
                        total_bytes: 32 * (1 << 30),
                        used_bytes: 12 * (1 << 30),
                        available_bytes: 20 * (1 << 30),
                        swap_total_bytes: 16 * (1 << 30),
                        swap_used_bytes: 0,
                    }),
                    gpus: Vec::new(),
                    disks: vec![DiskSpace {
                        mount: "/".into(),
                        device: "/dev/nvme0n1p2".into(),
                        fstype: "ext4".into(),
                        total_bytes: 1_000_000_000_000,
                        used_bytes: 412_000_000_000,
                        available_bytes: 541_000_000_000,
                    }],
                    drives: vec![DriveHealth {
                        model: "SLEG 900 1TB".into(),
                        device: Some("nvme0n1".into()),
                        kind: DriveKind::Nvme,
                        size_bytes: 1_000_000_000_000,
                        status: HealthStatus::Healthy,
                        life_used_percent: Some(1),
                        available_spare_percent: Some(100),
                        data_written_bytes: Some(4_487_165_440_000),
                        data_read_bytes: Some(3_196_819_968_000),
                        power_on_hours: Some(265),
                        power_cycles: Some(1871),
                        unsafe_shutdowns: Some(10),
                        bad_sectors: None,
                        media_errors: Some(0),
                        temp_celsius: Some(45.0),
                        selftest_status: Some("success".into()),
                        warnings: Vec::new(),
                    }],
                    battery: Some(BatteryHealth {
                        name: "BAT1".into(),
                        model: Some("ATC FRANEDA".into()),
                        charge_percent: Some(92),
                        status: "Discharging".into(),
                        health_percent: Some(74.0),
                        cycle_count: Some(540),
                        power_watts: Some(8.4),
                    }),
                }),
                error: None,
            },
            FleetTelemetryEntry {
                name: "sekka-5090".into(),
                is_local: false,
                reachable: true,
                telemetry: Some(MachineTelemetry {
                    collected_at_ms: 1000,
                    uptime_secs: Some(14 * 86_400),
                    load_avg: None,
                    cpu: CpuTelemetry { usage_percent: Some(34.0), threads: 32, temp_celsius: Some(58.0), model: None },
                    memory: None,
                    gpus: vec![GpuTelemetry {
                        name: "GeForce RTX 5090".into(),
                        integrated: false,
                        busy_percent: Some(62.0),
                        vram_used_bytes: Some(24 * (1 << 30)),
                        vram_total_bytes: Some(32 * (1 << 30)),
                        temp_celsius: Some(61.0),
                        power_watts: Some(285.0),
                    }],
                    disks: Vec::new(),
                    drives: Vec::new(),
                    battery: None,
                }),
                error: None,
            },
            FleetTelemetryEntry {
                name: "old-peer".into(),
                is_local: false,
                reachable: true,
                telemetry: None,
                error: Some("peer daemon does not support GetTelemetry yet".into()),
            },
        ];

        let report = format_telemetry_report(&entries);
        assert!(report.contains("### sekka-laptop (this computer) — up 3d 8h"), "{report}");
        assert!(report.contains("99% life remaining (1% used)"), "{report}");
        assert!(report.contains("4.49 TB written"), "{report}");
        assert!(report.contains("worth replacing (<80%)"), "{report}");
        assert!(report.contains("### sekka-5090 (peer) — up 14d 0h"), "{report}");
        assert!(report.contains("GPU (GeForce RTX 5090): 62% busy, VRAM 24 GB / 32 GB (75%), 61 °C, 285 W"), "{report}");
        assert!(report.contains("### old-peer (peer) [reachable, no telemetry]"), "{report}");

        // Parsing without fleet fails approval; with fleet it is read-only (Approval::None).
        let call = ToolCall::MachineTelemetry { machine: Some("sekka-5090".into()), refresh: true };
        assert_eq!(call.tool_name(), "machine_telemetry");
        assert!(matches!(approval(&call, &o, false), Approval::Refused { .. }));

        #[derive(Debug)]
        struct StubFleet;
        impl crate::fleet_bridge::FleetBridge for StubFleet {
            fn list_machines(&self) -> Result<Vec<crate::fleet_bridge::FleetMachineSummary>, String> {
                Ok(Vec::new())
            }
            fn run_tool(
                &self,
                _: &str,
                _: &str,
                _: Value,
                _: bool,
                _: tasuke_models::PermissionMode,
                _: Option<&str>,
            ) -> Result<crate::fleet_bridge::FleetToolOutcome, String> {
                Err("unused".into())
            }
            fn approve_tool(&self, _: &str, _: &str, _: crate::event::Decision) -> Result<ToolOutput, String> {
                Err("unused".into())
            }
            fn dispatch_turn(
                &self,
                _: &str,
                _: &str,
                _: &crate::fleet_bridge::FleetDispatchOptions,
                _: &AtomicBool,
            ) -> Result<crate::fleet_bridge::FleetDispatchResult, String> {
                Err("unused".into())
            }
            fn list_sessions(&self, _: &str) -> Result<Vec<crate::fleet_bridge::FleetSessionSummary>, String> {
                Ok(Vec::new())
            }
            fn read_session(
                &self,
                _: &str,
                _: &crate::ids::SessionId,
            ) -> Result<crate::fleet_bridge::FleetSessionDetail, String> {
                Err("unused".into())
            }
        }
        o.fleet = Some(std::sync::Arc::new(StubFleet));
        assert_eq!(approval(&call, &o, false), Approval::None);
        let offered: Vec<String> = schemas(&o, (1920, 1080))
            .iter()
            .filter_map(|v| v.pointer("/function/name").and_then(Value::as_str).map(str::to_owned))
            .collect();
        assert!(offered.contains(&"machine_telemetry".to_owned()), "{offered:?}");
    }
    #[test]
    #[test]
    fn link_pull_request_and_link_issue_tools_parse_approve_and_persist() {
        let dir = crate::options::DataDir::new(std::env::temp_dir().join(format!(
            "tasuke-tools-links-{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        )));
        let session = crate::session::Session::create(&dir).unwrap();
        let mut o = opts();
        o.data_dir = dir.clone();
        o.session = Some(session.id().clone());

        let offered: Vec<String> = schemas(&o, (1920, 1080))
            .iter()
            .filter_map(|v| v.pointer("/function/name").and_then(Value::as_str).map(str::to_owned))
            .collect();
        assert!(offered.contains(&"link_pull_request".to_owned()), "{offered:?}");
        assert!(offered.contains(&"link_issue".to_owned()), "{offered:?}");
        assert!(crate::mcp_bridge::BRIDGED_TOOL_NAMES.contains(&"link_pull_request"));
        assert!(crate::mcp_bridge::BRIDGED_TOOL_NAMES.contains(&"link_issue"));

        let cancel = AtomicBool::new(false);
        let mut desktop = crate::desktop::Desktop::new(&o, &cancel, dir.path().join("shots"));

        let pr_call = parse(
            "link_pull_request",
            r#"{"url":"https://github.com/bitemyapp/sekka/pull/570"}"#,
            &offered,
            &desktop,
        );
        assert_eq!(approval(&pr_call, &o, false), Approval::None);
        let pr_out = execute(&pr_call, &o, &mut desktop, &cancel, false);
        assert_eq!(pr_out.output.status, crate::event::ToolStatus::Done, "{:?}", pr_out.output);

        let issue_call = parse(
            "link_issue",
            r#"{"url":"https://github.com/bitemyapp/sekka/issues/569","state":"open"}"#,
            &offered,
            &desktop,
        );
        assert_eq!(approval(&issue_call, &o, false), Approval::None);
        let issue_out = execute(&issue_call, &o, &mut desktop, &cancel, false);
        assert_eq!(issue_out.output.status, crate::event::ToolStatus::Done, "{:?}", issue_out.output);

        let reloaded = crate::session::Session::load(&dir, session.id()).unwrap();
        let linked_pr = reloaded.linked_pr().expect("persisted PR");
        assert_eq!(linked_pr.number, 570);
        assert_eq!(linked_pr.repo.as_deref(), Some("bitemyapp/sekka"));
        assert_eq!(linked_pr.url.as_deref(), Some("https://github.com/bitemyapp/sekka/pull/570"));

        let linked_issue = reloaded.linked_issue().expect("persisted issue");
        assert_eq!(linked_issue.number, 569);
        assert_eq!(linked_issue.repo.as_deref(), Some("bitemyapp/sekka"));
        assert_eq!(linked_issue.url.as_deref(), Some("https://github.com/bitemyapp/sekka/issues/569"));
        assert_eq!(linked_issue.state.as_deref(), Some("open"));

        // Invalid PR URL without number fails cleanly.
        let bad = parse("link_pull_request", r#"{"url":"https://example.com/not-a-pr"}"#, &offered, &desktop);
        let bad_out = execute(&bad, &o, &mut desktop, &cancel, false);
        assert_eq!(bad_out.output.status, crate::event::ToolStatus::Failed);

        std::fs::remove_dir_all(dir.path()).unwrap();
    }
}

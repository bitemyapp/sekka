//! Configurable exposure of Tasuke's generic tools and cloud provider-specific
//! built-in tools (OpenAI Responses API & Anthropic Messages API).
//!
//! Persisted under `[tools]` in `~/.config/tasuke/config.toml` and shared
//! across `tasuke-agent`, `tasuke-daemon`, `tasuke-cli`, and `aizome-tasuke`.

use serde::{Deserialize, Serialize};

fn yes() -> bool {
    true
}

fn default_search_context() -> String {
    "medium".to_owned()
}

fn default_container_memory() -> String {
    "4g".to_owned()
}

fn default_auto() -> String {
    "auto".to_owned()
}

fn default_tool_search_mode() -> String {
    "bm25".to_owned()
}

fn default_mcp_approval() -> String {
    "always".to_owned()
}

/// Static descriptor for a toggleable tool in settings / CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    /// Short badge such as `"Server"`, `"Local"`, `"Requires Act"`, etc.
    pub badge: &'static str,
}

/// Complete tool-exposure configuration across generic, OpenAI, and Anthropic
/// backends.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolsConfig {
    pub generic: GenericToolsConfig,
    pub openai: OpenAiToolsConfig,
    pub anthropic: AnthropicToolsConfig,
}

/// Generic first-party Tasuke tools offered across local and cloud backends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GenericToolsConfig {
    #[serde(default = "yes")]
    pub run_command: bool,
    #[serde(default = "yes")]
    pub run_as_root: bool,
    #[serde(default = "yes")]
    pub read_file: bool,
    #[serde(default = "yes")]
    pub write_file: bool,
    #[serde(default = "yes")]
    pub edit_file: bool,
    #[serde(default = "yes")]
    pub system_usage: bool,
    #[serde(default = "yes")]
    pub load_skill: bool,
    #[serde(default = "yes")]
    pub search_conversations: bool,
    /// `remember`, `tag_memory`, `forget`, `recall_memory`, and `update_state`.
    #[serde(default = "yes")]
    pub memory_notes: bool,
    /// `memory_query` and `memory_exec` (sandboxed SQLite access).
    #[serde(default = "yes")]
    pub memory_sql: bool,
    /// `read_clipboard` (still gated by the per-session Clipboard toggle).
    #[serde(default = "yes")]
    pub clipboard: bool,
    /// `look_at_screen` and `zoom_screen` (gated by Screen sight).
    #[serde(default = "yes")]
    pub screen_vision: bool,
    /// `screenshot`, `ui_elements`, mouse/keyboard actions (gated by Desktop).
    #[serde(default = "yes")]
    pub desktop_control: bool,
    /// Fleet tools (`list_machines`, `machine_run`, `machine_read_file`,
    /// `machine_write_file`, `machine_edit_file`, `machine_dispatch`, `machine_session`).
    #[serde(default = "yes")]
    pub machines: bool,
    /// Local cross-model delegation tools (`list_agents`, `delegate_task`).
    #[serde(default = "yes")]
    pub subagents: bool,
}

impl Default for GenericToolsConfig {
    fn default() -> GenericToolsConfig {
        GenericToolsConfig {
            run_command: true,
            run_as_root: true,
            read_file: true,
            write_file: true,
            edit_file: true,
            system_usage: true,
            load_skill: true,
            search_conversations: true,
            memory_notes: true,
            memory_sql: true,
            clipboard: true,
            screen_vision: true,
            desktop_control: true,
            machines: true,
            subagents: true,
        }
    }
}

pub const GENERIC_TOOL_SPECS: &[ToolSpec] = &[
    ToolSpec {
        id: "run_command",
        label: "Run commands",
        description: "Run bash commands as your user (read-only runs immediately; changes ask unless Auto-run is on).",
        badge: "Local",
    },
    ToolSpec {
        id: "run_as_root",
        label: "Run as administrator",
        description: "Run administrator commands when needed (always asks for your approval and password).",
        badge: "Requires Act",
    },
    ToolSpec {
        id: "read_file",
        label: "Read files",
        description: "Read local text files up to 400 lines at a time (sensitive paths still ask).",
        badge: "Local",
    },
    ToolSpec {
        id: "write_file",
        label: "Write files",
        description: "Create new files or replace an existing file's content after approval.",
        badge: "Requires Act",
    },
    ToolSpec {
        id: "edit_file",
        label: "Edit files",
        description: "Make targeted search-and-replace edits to existing files after approval.",
        badge: "Requires Act",
    },
    ToolSpec {
        id: "system_usage",
        label: "System usage",
        description: "Inspect labelled CPU, memory, top processes, and mounted disk free space.",
        badge: "Local",
    },
    ToolSpec {
        id: "load_skill",
        label: "Sekka skills",
        description: "Load built-in Sekka and Aizome system guides before answering OS questions.",
        badge: "Local",
    },
    ToolSpec {
        id: "search_conversations",
        label: "Search conversations",
        description: "Search earlier Tasuke conversations for what was asked and done.",
        badge: "Local",
    },
    ToolSpec {
        id: "memory_notes",
        label: "Memory notes & state",
        description: "Save, tag, search, and clear persistent notes and live working state.",
        badge: "Local",
    },
    ToolSpec {
        id: "memory_sql",
        label: "Memory tables",
        description: "Store and query custom structured tables inside Tasuke's local memory store.",
        badge: "Local",
    },
    ToolSpec {
        id: "clipboard",
        label: "Read clipboard",
        description: "Read text from your clipboard when a conversation's Clipboard toggle is on.",
        badge: "Per-chat toggle",
    },
    ToolSpec {
        id: "screen_vision",
        label: "Screen sight",
        description: "Look at your screen or zoom in on details when Screen sight is on.",
        badge: "Per-chat toggle",
    },
    ToolSpec {
        id: "desktop_control",
        label: "Desktop control",
        description: "Click, type, and manage windows when a conversation's Desktop toggle is on.",
        badge: "Per-chat toggle",
    },
    ToolSpec {
        id: "machines",
        label: "Other machines",
        description: "Discover your other Sekka machines, run sandboxed commands or file edits there, and dispatch turns.",
        badge: "Fleet",
    },
    ToolSpec {
        id: "subagents",
        label: "Delegate to other models",
        description: "Discover connected models and delegate isolated subtasks to another local or cloud model (capped at this chat's permissions).",
        badge: "Multi-agent",
    },
];

impl GenericToolsConfig {
    pub fn get(&self, id: &str) -> Option<bool> {
        Some(match id {
            "run_command" => self.run_command,
            "run_as_root" => self.run_as_root,
            "read_file" => self.read_file,
            "write_file" => self.write_file,
            "edit_file" => self.edit_file,
            "system_usage" => self.system_usage,
            "load_skill" => self.load_skill,
            "search_conversations" => self.search_conversations,
            "memory_notes" => self.memory_notes,
            "memory_sql" => self.memory_sql,
            "clipboard" => self.clipboard,
            "screen_vision" => self.screen_vision,
            "desktop_control" => self.desktop_control,
            "machines" => self.machines,
            "subagents" => self.subagents,
            _ => return None,
        })
    }

    pub fn set(&mut self, id: &str, on: bool) -> bool {
        match id {
            "run_command" => self.run_command = on,
            "run_as_root" => self.run_as_root = on,
            "read_file" => self.read_file = on,
            "write_file" => self.write_file = on,
            "edit_file" => self.edit_file = on,
            "system_usage" => self.system_usage = on,
            "load_skill" => self.load_skill = on,
            "search_conversations" => self.search_conversations = on,
            "memory_notes" => self.memory_notes = on,
            "memory_sql" => self.memory_sql = on,
            "clipboard" => self.clipboard = on,
            "screen_vision" => self.screen_vision = on,
            "desktop_control" => self.desktop_control = on,
            "machines" => self.machines = on,
            "subagents" => self.subagents = on,
            _ => return false,
        }
        true
    }

    pub fn enabled_count(&self) -> usize {
        GENERIC_TOOL_SPECS.iter().filter(|s| self.get(s.id).unwrap_or(false)).count()
    }
}

/// A remote Model Context Protocol (MCP) server passed directly to OpenAI
/// (`tools: [{"type": "mcp", ...}]`) or Anthropic (`mcp_servers` + `mcp_toolset`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpServerConfig {
    pub label: String,
    pub url: String,
    /// Legacy inline bearer token (still honored on read; new saves store
    /// bearer tokens in the desktop keyring and set `token_in_keyring = true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization_token: Option<String>,
    /// True when the bearer token is stored in the desktop keyring under
    /// `(application=tasuke, kind=mcp_token, provider, server=label)`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub token_in_keyring: bool,
    /// OpenAI `require_approval`: `"always"` (default) or `"never"`.
    #[serde(default = "default_mcp_approval")]
    pub require_approval: String,
    /// Optional allowlist of tool names exposed by this MCP server.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
}

impl McpServerConfig {
    /// Whether any bearer token is configured (in keyring or legacy config).
    pub fn has_token(&self) -> bool {
        self.token_in_keyring
            || self.authorization_token.as_deref().is_some_and(|t| !t.trim().is_empty())
    }

    /// Resolve the bearer token at turn time (keyring first, legacy plaintext fallback).
    pub fn resolve_token(&self, provider: crate::CloudProvider) -> Option<String> {
        if self.token_in_keyring
            && let Some(tok) = crate::secrets::lookup_mcp_token(provider, self.label.trim())
        {
            return Some(tok);
        }
        self.authorization_token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
    }
}

/// OpenAI Responses API built-in tools (`POST /v1/responses`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenAiToolsConfig {
    /// Server-side live web search (`{"type": "web_search"}`).
    #[serde(default = "yes")]
    pub web_search: bool,
    /// `"low"`, `"medium"` (default), or `"high"`.
    #[serde(default = "default_search_context")]
    pub web_search_context_size: String,
    /// Optional domain allowlist for OpenAI `web_search`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub web_search_allowed_domains: Vec<String>,
    /// Server-side Python sandbox (`{"type": "code_interpreter", "container": ...}`).
    #[serde(default)]
    pub code_interpreter: bool,
    /// Container memory limit: `"1g"`, `"4g"` (default), `"16g"`, or `"64g"`.
    #[serde(default = "default_container_memory")]
    pub code_interpreter_memory: String,
    /// Server-side image generation (`{"type": "image_generation"}`).
    #[serde(default)]
    pub image_generation: bool,
    /// `"auto"`, `"low"`, `"medium"`, or `"high"`.
    #[serde(default = "default_auto")]
    pub image_generation_quality: String,
    /// `"auto"`, `"1024x1024"`, `"1024x1536"`, or `"1536x1024"`.
    #[serde(default = "default_auto")]
    pub image_generation_size: String,
    /// Server-side Vector Store search (`{"type": "file_search"}`).
    #[serde(default)]
    pub file_search: bool,
    /// OpenAI Vector Store IDs (`vs_...`) queried by `file_search`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_search_vector_store_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_search_max_results: Option<u32>,
    /// OpenAI hosted container shell (`{"type": "shell", "environment": {"type": "container_auto"}}`).
    #[serde(default)]
    pub hosted_shell: bool,
    /// OpenAI native local shell (`{"type": "local_shell"}`), executed locally through Tasuke's command policy.
    #[serde(default)]
    pub local_shell: bool,
    /// OpenAI native diff patcher (`{"type": "apply_patch"}`), executed locally with approval.
    #[serde(default)]
    pub apply_patch: bool,
    /// OpenAI native computer-use tool (`{"type": "computer_use_preview"}`), bound to Tasuke's Desktop when on.
    #[serde(default)]
    pub computer_use: bool,
    /// Remote MCP connectors (`{"type": "mcp", ...}`).
    #[serde(default)]
    pub mcp: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<McpServerConfig>,
}

impl Default for OpenAiToolsConfig {
    fn default() -> OpenAiToolsConfig {
        OpenAiToolsConfig {
            web_search: true,
            web_search_context_size: default_search_context(),
            web_search_allowed_domains: Vec::new(),
            code_interpreter: false,
            code_interpreter_memory: default_container_memory(),
            image_generation: false,
            image_generation_quality: default_auto(),
            image_generation_size: default_auto(),
            file_search: false,
            file_search_vector_store_ids: Vec::new(),
            file_search_max_results: None,
            hosted_shell: false,
            local_shell: false,
            apply_patch: false,
            computer_use: false,
            mcp: false,
            mcp_servers: Vec::new(),
        }
    }
}

pub const OPENAI_TOOL_SPECS: &[ToolSpec] = &[
    ToolSpec {
        id: "web_search",
        label: "Web search",
        description: "OpenAI server-side web search with real-time results and source citations.",
        badge: "Server",
    },
    ToolSpec {
        id: "code_interpreter",
        label: "Code interpreter",
        description: "Run Python in OpenAI's hosted sandbox container for calculations and data analysis.",
        badge: "Server",
    },
    ToolSpec {
        id: "image_generation",
        label: "Image generation",
        description: "Generate or edit images directly in the response and save them to the conversation.",
        badge: "Server",
    },
    ToolSpec {
        id: "file_search",
        label: "File search",
        description: "Query your OpenAI Vector Stores (configure one or more vs_... store IDs below).",
        badge: "Server",
    },
    ToolSpec {
        id: "hosted_shell",
        label: "Hosted container shell",
        description: "Run shell commands inside an OpenAI-managed cloud container.",
        badge: "Server",
    },
    ToolSpec {
        id: "local_shell",
        label: "Local shell (OpenAI native)",
        description: "Let GPT run local commands using OpenAI's built-in shell tool under Tasuke's command policy.",
        badge: "Local",
    },
    ToolSpec {
        id: "apply_patch",
        label: "Structured file patching",
        description: "Let GPT edit local files with structured diffs after your approval.",
        badge: "Requires Act",
    },
    ToolSpec {
        id: "computer_use",
        label: "Computer use (OpenAI native)",
        description: "Connect GPT's built-in screen and input tool to Tasuke's Desktop when Desktop is on.",
        badge: "Requires Desktop",
    },
    ToolSpec {
        id: "mcp",
        label: "Remote MCP servers",
        description: "Connect OpenAI directly to remote Model Context Protocol servers listed below.",
        badge: "Server",
    },
];

/// Whether `model` supports Claude 4.6+ / 5+ server tool versions (`20260120` / `20260209`).
pub fn anthropic_supports_2026_tools(model: &str) -> bool {
    let tail = model.trim_start_matches("claude-");
    ["opus-4-6", "opus-4-7", "opus-4-8", "sonnet-4-6"].iter().any(|m| tail.starts_with(m))
        || tail.split('-').nth(1).and_then(|v| v.parse::<u32>().ok()).is_some_and(|major| major >= 5)
}

/// Among provider built-ins, ChatGPT plan usage accepts only web search.
/// Tasuke's own function tools travel separately. Restrict API models only
/// for known exceptions, including dated snapshots.
pub fn openai_tool_supported(model: &str, subscription: bool, id: &str) -> bool {
    if subscription && id != "web_search" {
        return false;
    }
    // https://developers.openai.com/api/docs/models/gpt-5.4-nano
    !(id == "computer_use" && (model == "gpt-5.4-nano" || model.starts_with("gpt-5.4-nano-")))
}

impl OpenAiToolsConfig {
    /// Leave persisted preferences intact so switching back restores them.
    pub fn for_model(&self, model: &str, subscription: bool) -> std::borrow::Cow<'_, Self> {
        let mut effective = std::borrow::Cow::Borrowed(self);
        for spec in OPENAI_TOOL_SPECS {
            if self.get(spec.id) == Some(true) && !openai_tool_supported(model, subscription, spec.id) {
                effective.to_mut().set(spec.id, false);
            }
        }
        effective
    }

    pub fn get(&self, id: &str) -> Option<bool> {
        Some(match id {
            "web_search" => self.web_search,
            "code_interpreter" => self.code_interpreter,
            "image_generation" => self.image_generation,
            "file_search" => self.file_search,
            "hosted_shell" => self.hosted_shell,
            "local_shell" => self.local_shell,
            "apply_patch" => self.apply_patch,
            "computer_use" => self.computer_use,
            "mcp" => self.mcp,
            _ => return None,
        })
    }

    pub fn set(&mut self, id: &str, on: bool) -> bool {
        match id {
            "web_search" => self.web_search = on,
            "code_interpreter" => self.code_interpreter = on,
            "image_generation" => self.image_generation = on,
            "file_search" => self.file_search = on,
            "hosted_shell" => self.hosted_shell = on,
            "local_shell" => self.local_shell = on,
            "apply_patch" => self.apply_patch = on,
            "computer_use" => self.computer_use = on,
            "mcp" => self.mcp = on,
            _ => return false,
        }
        true
    }

    pub fn enabled_count(&self) -> usize {
        OPENAI_TOOL_SPECS.iter().filter(|s| self.get(s.id).unwrap_or(false)).count()
    }
}

/// Anthropic Messages API built-in tools (`POST /v1/messages`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnthropicToolsConfig {
    /// Server-side live web search (`web_search_20250305` / `web_search_20260209`).
    #[serde(default = "yes")]
    pub web_search: bool,
    /// Server-side URL & PDF fetch (`web_fetch_20250910` / `web_fetch_20260209`).
    #[serde(default = "yes")]
    pub web_fetch: bool,
    /// Use Claude 4.6+/5+ dynamic filtering (`web_search_20260209` / `web_fetch_20260209` +
    /// `code-execution-web-tools-2026-02-09` beta) to filter results in a sandbox.
    #[serde(default)]
    pub dynamic_web_filtering: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_max_uses: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub web_allowed_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub web_blocked_domains: Vec<String>,
    /// Server-side Python/Bash sandbox (`code_execution_20260120` / `code_execution_20250825`).
    #[serde(default)]
    pub code_execution: bool,
    /// Server-side tool discovery (`tool_search_tool_bm25_20251119` or `regex`).
    #[serde(default)]
    pub tool_search: bool,
    /// `"bm25"` (default) or `"regex"`.
    #[serde(default = "default_tool_search_mode")]
    pub tool_search_mode: String,
    /// Anthropic native client bash (`bash_20250124`), executed locally under Tasuke's command policy.
    #[serde(default)]
    pub bash: bool,
    /// Anthropic native client text editor (`text_editor_20250728`), executed locally.
    #[serde(default)]
    pub text_editor: bool,
    /// Anthropic native client memory tool (`memory_20250818`), confined under `<data_dir>/anthropic-memories/`.
    #[serde(default)]
    pub memory: bool,
    /// Anthropic native computer use (`computer_20251124`), bound to Tasuke's Desktop when on.
    #[serde(default)]
    pub computer: bool,
    /// Remote Anthropic MCP connector (`mcp_servers` + `mcp_toolset` + `mcp-client-2025-11-20`).
    #[serde(default)]
    pub mcp: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<McpServerConfig>,
}

impl Default for AnthropicToolsConfig {
    fn default() -> AnthropicToolsConfig {
        AnthropicToolsConfig {
            web_search: true,
            web_fetch: true,
            dynamic_web_filtering: false,
            web_max_uses: None,
            web_allowed_domains: Vec::new(),
            web_blocked_domains: Vec::new(),
            code_execution: false,
            tool_search: false,
            tool_search_mode: default_tool_search_mode(),
            bash: false,
            text_editor: false,
            memory: false,
            computer: false,
            mcp: false,
            mcp_servers: Vec::new(),
        }
    }
}

pub const ANTHROPIC_TOOL_SPECS: &[ToolSpec] = &[
    ToolSpec {
        id: "web_search",
        label: "Web search",
        description: "Anthropic server-side web search with grounded inline citations.",
        badge: "Server",
    },
    ToolSpec {
        id: "web_fetch",
        label: "Web fetch",
        description: "Fetch and read full webpages or PDFs on Anthropic's servers.",
        badge: "Server",
    },
    ToolSpec {
        id: "dynamic_web_filtering",
        label: "Dynamic web filtering",
        description: "Filter web search and fetched pages in Claude's cloud sandbox before reading them, reducing token use.",
        badge: "Beta",
    },
    ToolSpec {
        id: "code_execution",
        label: "Code execution",
        description: "Run Python and shell scripts inside Anthropic's hosted sandbox.",
        badge: "Server",
    },
    ToolSpec {
        id: "tool_search",
        label: "Tool search",
        description: "Search across large MCP and tool catalogs automatically instead of loading every tool upfront.",
        badge: "Server",
    },
    ToolSpec {
        id: "bash",
        label: "Local shell (Claude native)",
        description: "Let Claude run local commands using its built-in shell tool under Tasuke's command policy.",
        badge: "Local",
    },
    ToolSpec {
        id: "text_editor",
        label: "Text editor (Claude native)",
        description: "Let Claude view, create, and edit local text files using its built-in editor tool.",
        badge: "Local",
    },
    ToolSpec {
        id: "memory",
        label: "File memory (Claude native)",
        description: "Give Claude a private local notes folder stored inside Tasuke's data directory.",
        badge: "Local",
    },
    ToolSpec {
        id: "computer",
        label: "Computer use (Claude native)",
        description: "Connect Claude's built-in screen and input tool to Tasuke's Desktop when Desktop is on.",
        badge: "Requires Desktop",
    },
    ToolSpec {
        id: "mcp",
        label: "Remote MCP servers",
        description: "Connect Claude directly to remote MCP servers via Anthropic's MCP connector.",
        badge: "Server",
    },
];

impl AnthropicToolsConfig {
    pub fn get(&self, id: &str) -> Option<bool> {
        Some(match id {
            "web_search" => self.web_search,
            "web_fetch" => self.web_fetch,
            "dynamic_web_filtering" => self.dynamic_web_filtering,
            "code_execution" => self.code_execution,
            "tool_search" => self.tool_search,
            "bash" => self.bash,
            "text_editor" => self.text_editor,
            "memory" => self.memory,
            "computer" => self.computer,
            "mcp" => self.mcp,
            _ => return None,
        })
    }

    pub fn set(&mut self, id: &str, on: bool) -> bool {
        match id {
            "web_search" => self.web_search = on,
            "web_fetch" => self.web_fetch = on,
            "dynamic_web_filtering" => self.dynamic_web_filtering = on,
            "code_execution" => self.code_execution = on,
            "tool_search" => self.tool_search = on,
            "bash" => self.bash = on,
            "text_editor" => self.text_editor = on,
            "memory" => self.memory = on,
            "computer" => self.computer = on,
            "mcp" => self.mcp = on,
            _ => return false,
        }
        true
    }

    pub fn enabled_count(&self) -> usize {
        ANTHROPIC_TOOL_SPECS.iter().filter(|s| self.get(s.id).unwrap_or(false)).count()
    }
}

impl ToolsConfig {
    /// Reset all tool toggles and options back to defaults while preserving
    /// any user-configured remote MCP servers (and their keyring tokens).
    pub fn reset_defaults_keeping_mcp(&mut self) {
        let openai_mcp = std::mem::take(&mut self.openai.mcp_servers);
        let openai_mcp_on = self.openai.mcp;
        let anthropic_mcp = std::mem::take(&mut self.anthropic.mcp_servers);
        let anthropic_mcp_on = self.anthropic.mcp;
        *self = ToolsConfig::default();
        self.openai.mcp_servers = openai_mcp;
        if !self.openai.mcp_servers.is_empty() {
            self.openai.mcp = openai_mcp_on;
        }
        self.anthropic.mcp_servers = anthropic_mcp;
        if !self.anthropic.mcp_servers.is_empty() {
            self.anthropic.mcp = anthropic_mcp_on;
        }
    }
}

/// Split a comma/newline-separated string into trimmed, deduplicated tokens.
pub fn parse_csv_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split([',', '\n']) {
        let s = part.trim();
        if !s.is_empty() && !out.iter().any(|x| x == s) {
            out.push(s.to_owned());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_changes_preserve_choices_and_never_enable_disabled_tools() {
        let saved =
            OpenAiToolsConfig { image_generation: true, computer_use: true, web_search: false, ..Default::default() };
        assert_eq!(saved.for_model("gpt-6.3-astra", true).enabled_count(), 0);
        for model in ["gpt-5.4-nano", "gpt-5.4-nano-2026-03-17"] {
            let nano = saved.for_model(model, false);
            assert!(!nano.computer_use);
            assert!(nano.image_generation);
        }
        let restored = saved.for_model("gpt-6.3-astra", false);
        assert!(restored.computer_use && restored.image_generation && !restored.web_search);
    }

    #[test]
    fn defaults_enable_generic_tools_and_cloud_web_search() {
        let cfg = ToolsConfig::default();
        assert_eq!(cfg.generic.enabled_count(), GENERIC_TOOL_SPECS.len());
        assert!(cfg.openai.web_search);
        assert!(!cfg.openai.code_interpreter);
        assert!(cfg.anthropic.web_search);
        assert!(cfg.anthropic.web_fetch);
        assert!(!cfg.anthropic.code_execution);
    }

    #[test]
    fn toml_round_trip_and_setters() {
        let mut cfg = ToolsConfig::default();
        assert!(cfg.generic.set("memory_sql", false));
        assert!(cfg.openai.set("code_interpreter", true));
        assert!(cfg.anthropic.set("code_execution", true));
        cfg.openai.mcp = true;
        cfg.openai.mcp_servers.push(McpServerConfig {
            label: "github".into(),
            url: "https://mcp.example.com".into(),
            authorization_token: None,
            token_in_keyring: false,
            require_approval: "never".into(),
            allowed_tools: vec!["search_code".into()],
        });
        let raw = toml::to_string_pretty(&cfg).unwrap();
        let parsed: ToolsConfig = toml::from_str(&raw).unwrap();
        assert_eq!(parsed, cfg);
        assert_eq!(parsed.generic.get("memory_sql"), Some(false));
        assert_eq!(parsed.openai.get("code_interpreter"), Some(true));
        assert_eq!(parsed.anthropic.get("code_execution"), Some(true));
    }

    #[test]
    fn reset_defaults_keeps_configured_mcp_servers() {
        let mut cfg = ToolsConfig::default();
        cfg.generic.memory_sql = false;
        cfg.openai.code_interpreter = true;
        cfg.openai.mcp = true;
        cfg.openai.mcp_servers.push(McpServerConfig {
            label: "docs".into(),
            url: "https://mcp.example.com".into(),
            authorization_token: None,
            token_in_keyring: true,
            require_approval: "always".into(),
            allowed_tools: Vec::new(),
        });
        cfg.reset_defaults_keeping_mcp();
        assert!(cfg.generic.memory_sql);
        assert!(!cfg.openai.code_interpreter);
        assert!(cfg.openai.mcp);
        assert_eq!(cfg.openai.mcp_servers.len(), 1);
        assert!(cfg.openai.mcp_servers[0].token_in_keyring);
    }
}

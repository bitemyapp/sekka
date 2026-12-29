//! Settings (`~/.config/tasuke/config.toml`) and where Tasuke keeps things
//! (XDG base directories).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::recommend::Preferences;
use crate::tools_config::ToolsConfig;
use crate::units::{ContextTokens, ModelId, Port};

/// Where things live. [`Paths::from_env`] follows the XDG base directory
/// specification; tests build one under a temporary directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paths {
    /// `$XDG_CONFIG_HOME/tasuke`
    pub config_dir: PathBuf,
    /// `$XDG_DATA_HOME/tasuke`
    pub data_dir: PathBuf,
    /// `$XDG_RUNTIME_DIR/tasuke` (falls back to the data directory).
    pub runtime_dir: PathBuf,
}

impl Paths {
    pub fn from_env() -> Paths {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
        let xdg = |var: &str, fallback: &str| {
            std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(fallback))
        };
        let data_dir = xdg("XDG_DATA_HOME", ".local/share").join("tasuke");
        let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .map(|p| p.join("tasuke"))
            .unwrap_or_else(|| data_dir.join("run"));
        Paths { config_dir: xdg("XDG_CONFIG_HOME", ".config").join("tasuke"), data_dir, runtime_dir }
    }

    /// Everything under one directory (tests, `--root`).
    pub fn under(root: &Path) -> Paths {
        Paths { config_dir: root.join("config"), data_dir: root.join("data"), runtime_dir: root.join("run") }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    /// `~/.config/tasuke/chatgpt-auth.json` (0600): Sign in with ChatGPT
    /// dynamic client registration, host ID, and OAuth tokens.
    pub fn chatgpt_auth_file(&self) -> PathBuf {
        self.config_dir.join("chatgpt-auth.json")
    }

    /// `~/.config/tasuke/chatgpt-auth.lock`: cross-process lock serializing
    /// rotating refresh-token exchanges between GUI, CLI, and `tasuke-daemon`.
    pub fn chatgpt_auth_lock(&self) -> PathBuf {
        self.config_dir.join("chatgpt-auth.lock")
    }

    /// `~/.config/tasuke/claude-cli.json` (0600): explicit opt-in link
    /// marker recording that the person chose to drive the unmodified local
    /// `claude` CLI from Tasuke. Stores no tokens or secrets.
    pub fn claude_cli_link_file(&self) -> PathBuf {
        self.config_dir.join("claude-cli.json")
    }

    /// `~/.local/share/tasuke/limits.json` (0600): passively observed provider
    /// rate-limit and subscription quota windows, keyed per account.
    pub fn limits_file(&self) -> PathBuf {
        self.data_dir.join("limits.json")
    }

    /// `~/.local/share/tasuke/models`
    pub fn models_dir(&self) -> PathBuf {
        self.data_dir.join("models")
    }

    /// The router's presets, `~/.local/share/tasuke/models.ini`.
    pub fn presets_file(&self) -> PathBuf {
        self.data_dir.join("models.ini")
    }

    /// `$XDG_RUNTIME_DIR/tasuke/api-key`, written by the unit's ExecStartPre.
    pub fn api_key_file(&self) -> PathBuf {
        self.runtime_dir.join("api-key")
    }

    /// `$XDG_RUNTIME_DIR/tasuke/agent.sock`, served by `tasuke-daemon`.
    pub fn daemon_socket(&self) -> PathBuf {
        self.runtime_dir.join("agent.sock")
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.data_dir.join("sessions")
    }

    /// `~/.local/share/tasuke/antigravity/gemini`: isolated `--gemini-dir` owned
    /// solely by the unmodified `antigravity acp` binary. Tasuke never reads
    /// credentials from this directory.
    pub fn antigravity_gemini_dir(&self) -> PathBuf {
        self.data_dir.join("antigravity").join("gemini")
    }
}

/// `config.toml`. Unknown tables and keys are kept when it is saved again,
/// so the window, the agent and the CLI can each own their part.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub model: ModelConfig,
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub agent: AgentConfig,
    #[serde(default)]
    pub tools: ToolsConfig,
    #[serde(default)]
    pub recommend: Preferences,
    #[serde(flatten)]
    pub other: toml::Table,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingEffort {
    Off,
    Low,
    Medium,
    High,
    XHigh,
}

impl ThinkingEffort {
    pub fn as_str(self) -> &'static str {
        match self {
            ThinkingEffort::Off => "off",
            ThinkingEffort::Low => "low",
            ThinkingEffort::Medium => "medium",
            ThinkingEffort::High => "high",
            ThinkingEffort::XHigh => "xhigh",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ThinkingEffort::Off => "Off",
            ThinkingEffort::Low => "Low",
            ThinkingEffort::Medium => "Medium",
            ThinkingEffort::High => "High",
            ThinkingEffort::XHigh => "XHigh",
        }
    }

    pub fn parse(s: &str) -> Option<ThinkingEffort> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" => Some(ThinkingEffort::Off),
            "low" => Some(ThinkingEffort::Low),
            "medium" | "med" => Some(ThinkingEffort::Medium),
            "high" => Some(ThinkingEffort::High),
            "xhigh" | "max" => Some(ThinkingEffort::XHigh),
            _ => None,
        }
    }
}

/// A local model served by a peer machine across the tailnet.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SharedModelInfo {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub loaded: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelConfig {
    /// The model the assistant uses (`tasuke use ID`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<ModelId>,
    /// Set when `id` is a cloud model: whose. Absent, it's a catalog model
    /// run here (or on `host` across the tailnet).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<crate::cloud::CloudProvider>,
    /// Peer machine hosting this local model across the tailnet (e.g. "sekka-5090").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Override the catalog's default context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextTokens>,
    /// Preferred thinking / reasoning effort (`off`, `low`, `medium`, `high`, `xhigh`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<ThinkingEffort>,
    #[serde(flatten)]
    pub other: toml::Table,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ServerConfig {
    #[serde(default = "default_port")]
    pub port: Port,
    /// Unload the model after this long without requests (0: never).
    #[serde(default = "default_idle_minutes")]
    pub idle_minutes: u32,
    /// The llama-server to run in `--foreground` mode (the unit has its own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llama_server: Option<PathBuf>,
    #[serde(flatten)]
    pub other: toml::Table,
}

pub const DEFAULT_PORT: Port = Port(8737);
pub const DEFAULT_IDLE_MINUTES: u32 = 10;

fn default_port() -> Port {
    DEFAULT_PORT
}

fn default_idle_minutes() -> u32 {
    DEFAULT_IDLE_MINUTES
}

impl Default for ServerConfig {
    fn default() -> ServerConfig {
        ServerConfig {
            port: DEFAULT_PORT,
            idle_minutes: DEFAULT_IDLE_MINUTES,
            llama_server: None,
            other: toml::Table::new(),
        }
    }
}

/// Default approval policy for agent tool calls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// Ask before commands (outside the read-only allowlist), file edits, and other actions.
    #[default]
    Manual,
    /// Approve file edits and safe user commands automatically; ask before private reads,
    /// remote MCP calls, desktop control, and irreversible actions.
    Auto,
    /// Skip all user-level approval prompts (hard safety refusals, administrator password
    /// prompts, and passive wake-word safeguards still apply).
    Bypass,
}

impl PermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            PermissionMode::Manual => "manual",
            PermissionMode::Auto => "auto",
            PermissionMode::Bypass => "bypass",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PermissionMode::Manual => "Manual approve",
            PermissionMode::Auto => "Auto",
            PermissionMode::Bypass => "Bypass permissions",
        }
    }

    pub fn parse(s: &str) -> Option<PermissionMode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "manual" | "manual-approve" | "manual_approve" | "ask" | "default" | "off" => {
                Some(PermissionMode::Manual)
            }
            "auto" | "auto-approve" | "auto_approve" | "auto-run" | "on" => Some(PermissionMode::Auto),
            "bypass" | "bypass-permissions" | "bypass_permissions" | "by-pass" | "by-pass-permissions" | "full" => {
                Some(PermissionMode::Bypass)
            }
            _ => None,
        }
    }

    pub fn index(self) -> usize {
        match self {
            PermissionMode::Manual => 0,
            PermissionMode::Auto => 1,
            PermissionMode::Bypass => 2,
        }
    }

    pub fn from_index(i: usize) -> PermissionMode {
        match i {
            1 => PermissionMode::Auto,
            2 => PermissionMode::Bypass,
            _ => PermissionMode::Manual,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentConfig {
    #[serde(default = "yes")]
    pub act: bool,
    #[serde(default)]
    pub auto_approve_commands: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default)]
    pub desktop_control: bool,
    #[serde(default)]
    pub clipboard: bool,
    #[serde(flatten)]
    pub other: toml::Table,
}

impl AgentConfig {
    /// Effective permission mode, falling back to legacy `auto_approve_commands`
    /// when `permission_mode` is omitted in older `config.toml` files.
    pub fn effective_permission_mode(&self) -> PermissionMode {
        if let Some(m) = self.permission_mode {
            m
        } else if self.auto_approve_commands {
            PermissionMode::Auto
        } else {
            PermissionMode::Manual
        }
    }

    /// Update `permission_mode` and keep legacy `auto_approve_commands` in sync.
    pub fn set_permission_mode(&mut self, mode: PermissionMode) {
        self.permission_mode = Some(mode);
        self.auto_approve_commands = mode != PermissionMode::Manual;
    }
}

fn yes() -> bool {
    true
}

impl Default for AgentConfig {
    fn default() -> AgentConfig {
        AgentConfig {
            act: true,
            auto_approve_commands: false,
            permission_mode: None,
            desktop_control: false,
            clipboard: false,
            other: toml::Table::new(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("{path}: {source}")]
    Parse { path: PathBuf, source: toml::de::Error },
}

impl Config {
    /// `config.toml` under `paths`, or the defaults when there is none.
    pub fn load(paths: &Paths) -> Result<Config, ConfigError> {
        Config::load_from(&paths.config_file())
    }

    pub fn load_from(path: &Path) -> Result<Config, ConfigError> {
        match fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|source| ConfigError::Parse { path: path.to_owned(), source }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
            Err(source) => Err(ConfigError::Io { path: path.to_owned(), source }),
        }
    }

    pub fn save(&self, paths: &Paths) -> Result<(), ConfigError> {
        self.save_to(&paths.config_file())
    }

    /// Atomically (a temporary file renamed over the old one).
    pub fn save_to(&self, path: &Path) -> Result<(), ConfigError> {
        let io_err = |source| ConfigError::Io { path: path.to_owned(), source };
        let text = toml::to_string_pretty(self).expect("config serializes");
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(io_err)?;
        }
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, text).map_err(io_err)?;
        fs::rename(&tmp, path).map_err(io_err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_round_trip_keep_unknown_keys() {
        let dir = tempdir("config");
        let path = dir.join("config.toml");
        fs::write(
            &path,
            "[model]\nid = \"gemma-4-31b\"\nfuture = 1\n[agent]\nact = false\n[window]\nwidth = 900\n\
             [recommend]\nexclude_lineage = [\"Alibaba\"]\n",
        )
        .unwrap();
        let mut c = Config::load_from(&path).unwrap();
        assert_eq!(c.model.id, Some(ModelId::from("gemma-4-31b")));
        assert_eq!(c.server.port, DEFAULT_PORT);
        assert!(!c.agent.act);
        assert_eq!(c.recommend.exclude_lineage, ["Alibaba"]);
        c.model.context = Some(ContextTokens::k(64));
        c.model.effort = Some(ThinkingEffort::High);
        c.save_to(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("future = 1"), "{text}");
        assert!(text.contains("width = 900"), "{text}");
        assert!(text.contains("effort = \"high\""), "{text}");
        let again = Config::load_from(&path).unwrap();
        assert_eq!(again, c);
        assert_eq!(again.model.effort, Some(ThinkingEffort::High));
    }

    #[test]
    fn missing_file_is_defaults() {
        let c = Config::load_from(Path::new("/nonexistent/tasuke/config.toml")).unwrap();
        assert_eq!(c, Config::default());
        assert!(c.agent.act);
    }

    pub(crate) fn tempdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tasuke-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
}

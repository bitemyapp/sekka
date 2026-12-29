//! How a turn runs: the model server, the modes, the limits, and where
//! Tasuke keeps its files.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use tasuke_models::{CloudProvider, PermissionMode, ThinkingEffort, ToolsConfig};

use crate::ids::{StepBudget, Tokens};
use crate::provider::Wire;
use crate::skills::Skills;
use crate::vision::{CapturedFrame, DEFAULT_OVERVIEW_WIDTH, VisionBuffer, VisionPolicy};

/// The model server's port when the user unit runs it (DESIGN.md).
pub const DEFAULT_PORT: u16 = 8737;

/// How a vision model gives screen points (models.toml's `coords`): each
/// answers in its own convention whatever the prompt says.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Coords {
    /// Pixels of the screenshot it was shown.
    #[default]
    Pixel,
    /// 0–1000 across each axis (Qwen-VL, Holo).
    Norm1000,
    /// 0–1 across each axis (Nemotron Bolt).
    Norm1,
    /// Measured per axis (`grounding.py`): the screenshot's pixel is
    /// `scale · value + offset`. The model is asked for pixels. Gemma 4 12B,
    /// for one, answers x in a 0–1000 frame and y in pixels.
    Affine { x: Axis, y: Axis },
}

/// One axis of an affine coordinate mapping.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Axis {
    pub scale: f64,
    pub offset: f64,
}

impl Coords {
    /// `pixel`, `norm1000`, `norm1`, or `affine:XSCALE,XOFFSET,YSCALE,YOFFSET`.
    pub fn parse(s: &str) -> Option<Coords> {
        match s.trim() {
            "pixel" | "pixels" => Some(Coords::Pixel),
            "norm1000" => Some(Coords::Norm1000),
            "norm1" => Some(Coords::Norm1),
            other => {
                let v: Vec<f64> =
                    other.strip_prefix("affine:")?.split(',').map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
                let [xs, xo, ys, yo] = v[..] else { return None };
                Some(Coords::Affine { x: Axis { scale: xs, offset: xo }, y: Axis { scale: ys, offset: yo } })
            }
        }
    }

    /// The point a model gave, in pixels of the image it was shown (`w`×`h`).
    pub fn to_image(self, x: f64, y: f64, w: f64, h: f64) -> (f64, f64) {
        match self {
            Coords::Pixel => (x, y),
            Coords::Norm1000 => (x * w / 1000.0, y * h / 1000.0),
            Coords::Norm1 => (x * w, y * h),
            Coords::Affine { x: ax, y: ay } => (ax.scale * x + ax.offset, ay.scale * y + ay.offset),
        }
    }

    /// What the tools' schemas tell the model about x and y.
    pub fn describe(self, w: u32, h: u32) -> String {
        match self {
            Coords::Norm1000 => {
                "x and y from 0 to 1000 across the screenshot's width and height (0,0 top left, 1000,1000 bottom right)"
                    .into()
            }
            Coords::Norm1 => {
                "x and y from 0 to 1 across the screenshot's width and height (0,0 top left, 1,1 bottom right)".into()
            }
            Coords::Pixel | Coords::Affine { .. } => {
                format!("x and y in pixels of the latest screenshot, 0,0 top left; it is {w}×{h}")
            }
        }
    }
}

impl<'de> Deserialize<'de> for Coords {
    /// models.toml's forms: `coords = "norm1000"` or `coords = { x = [a, b], y = [c, d] }`.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Coords, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Form {
            Name(String),
            Affine { x: [f64; 2], y: [f64; 2] },
        }
        match Form::deserialize(d)? {
            Form::Name(n) => Coords::parse(&n).ok_or_else(|| serde::de::Error::custom(format!("unknown coords {n:?}"))),
            Form::Affine { x, y } => {
                Ok(Coords::Affine { x: Axis { scale: x[0], offset: x[1] }, y: Axis { scale: y[0], offset: y[1] } })
            }
        }
    }
}

/// `~/.local/share/tasuke` (or `$XDG_DATA_HOME/tasuke`): conversations and memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataDir(PathBuf);

impl DataDir {
    pub fn new(path: impl Into<PathBuf>) -> DataDir {
        DataDir(path.into())
    }

    /// The user's: `$TASUKE_DATA_DIR`, else `$XDG_DATA_HOME/tasuke`, else `~/.local/share/tasuke`.
    pub fn user() -> DataDir {
        if let Some(d) = std::env::var_os("TASUKE_DATA_DIR").filter(|v| !v.is_empty()) {
            return DataDir(PathBuf::from(d));
        }
        if let Some(d) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return DataDir(PathBuf::from(d).join("tasuke"));
        }
        DataDir(home_dir().join(".local/share/tasuke"))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn sessions(&self) -> PathBuf {
        self.0.join("sessions")
    }

    pub fn memory_file(&self) -> PathBuf {
        self.0.join("memory.toml")
    }

    pub fn memory_db(&self) -> PathBuf {
        self.0.join("memory.db")
    }

    pub fn memory_backups(&self) -> PathBuf {
        self.0.join("memory-backups")
    }
}

pub(crate) fn home_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(h);
    }
    // SAFETY: getpwuid returns a pointer into static storage or null; it is
    // read at once, on this thread.
    unsafe {
        let pw = libc::getpwuid(libc::geteuid());
        if !pw.is_null() && !(*pw).pw_dir.is_null() {
            let dir = std::ffi::CStr::from_ptr((*pw).pw_dir);
            return PathBuf::from(std::ffi::OsStr::from_encoded_bytes_unchecked(dir.to_bytes()));
        }
    }
    PathBuf::from("/")
}

/// Everything a turn needs to know. [`Options::new`] has DESIGN.md's
/// defaults; [`Options::from_config`] reads the user's settings.
#[derive(Clone, Debug)]
pub struct Options {
    /// When off, Tasuke only inspects and explains: state-changing tools
    /// are not offered to the model at all.
    pub act: bool,
    /// Legacy flag kept in sync with `permission_mode != PermissionMode::Manual`.
    pub auto_approve_commands: bool,
    /// Approval policy for agent tool calls (`Manual`, `Auto`, or `Bypass`).
    pub permission_mode: PermissionMode,
    /// Which generic and backend-specific (OpenAI / Anthropic) tools are
    /// exposed to the agent.
    pub tools: ToolsConfig,
    /// The desktop tools (screenshot, clicks, keys): off until the person turns it on.
    pub desktop_control: bool,
    /// Read-only screen vision (`look_at_screen`, `zoom_screen`), decoupled from
    /// mouse/keyboard input so voice/gaming mode can see the screen safely.
    pub screen_vision: bool,
    /// Read-only clipboard access (`read_clipboard`): off by default for privacy.
    pub clipboard: bool,
    /// How aggressively read-only vision attaches screenshots to a turn.
    pub vision_policy: VisionPolicy,
    /// Maximum width in pixels for read-only overview JPEGs (default 1024).
    pub vision_max_width: u32,
    /// True when the response will be spoken aloud via text-to-speech: keeps
    /// replies concise, natural, and free of raw markdown tables or verbatim URLs.
    pub tts_output: bool,
    /// Optional shared preflight buffer (owned by `tasuke-daemon`).
    pub vision_buffer: Option<Arc<VisionBuffer>>,
    /// Optional frame already captured in RAM when speech started.
    pub preflight_frame: Option<Arc<CapturedFrame>>,
    /// Photos or other files attached by the person to this turn.
    pub attachments: Vec<crate::chat::Attachment>,
    /// The OpenAI-compatible endpoint, ending in `/v1` (a cloud provider's
    /// API root for a cloud model).
    pub base_url: String,
    /// The model id the server knows (router mode loads it on demand).
    pub model: String,
    pub api_key: Option<String>,
    /// True when authenticating via OpenAI "Sign in with ChatGPT" plan usage
    /// OAuth rather than a developer API key (omits unsupported Responses fields
    /// such as `max_output_tokens`).
    pub subscription_auth: bool,
    /// Set by [`Options::resolve_key`] when refreshing a saved ChatGPT
    /// subscription failed (e.g. expired refresh token), so the turn surfaces
    /// an actionable sign-in error.
    pub auth_error: Option<String>,
    /// Test/explicit override for whether `CloudProvider::Anthropic` routes to
    /// the local Claude Code CLI wrapper (`Some(true)`) or Console HTTP API (`Some(false)`).
    pub claude_cli_override: Option<bool>,
    /// Whose cloud the model runs in; `None` for the local server (or a peer GPU).
    pub provider: Option<CloudProvider>,
    /// Peer machine hosting this local model across the tailnet (e.g. `"sekka-5090"`).
    /// When set with `provider == None`, `resolve_model_host()` resolves `base_url`
    /// through `fleet` to the peer's Gate-protected proxy and leaves `api_key = None`.
    pub model_host: Option<String>,
    pub step_budget: StepBudget,
    /// A wall-clock limit for the turn (the eval's safety net); none by default.
    pub time_limit: Option<Duration>,
    /// Set for turns started from another machine: the turn's thread, and so
    /// every process it starts, runs with `PR_SET_NO_NEW_PRIVS`, so setuid
    /// programs (`sudo`, `pkexec`, `su`) can never raise its privileges.
    pub no_new_privs: bool,
    /// Whether the model takes images (offers `screenshot`).
    pub vision: bool,
    pub coords: Coords,
    /// Set-of-marks: when kit apps say where their controls are, number
    /// them on the screenshot, list them, and offer `click_element` and
    /// `type_into` (x/y clicks stay for windows without that information).
    pub set_of_marks: bool,
    /// Offer only the desktop tools (and skills): an evaluation knob that
    /// measures operating the screen alone, as the screen-only harness does.
    pub desktop_only: bool,
    /// The context size to assume when the server's `/props` doesn't say.
    pub context_fallback: Tokens,
    /// The most tokens one reply may have.
    pub max_output_tokens: Tokens,
    /// The person's own system prompt, in place of the built-in one.
    pub prompt: Option<String>,
    /// Extra fields for every chat request: sampling, `chat_template_kwargs`.
    pub request_params: serde_json::Map<String, serde_json::Value>,
    /// Preferred thinking / reasoning effort (`None` leaves provider default).
    pub thinking_effort: Option<ThinkingEffort>,
    /// Send the model's reasoning back with its tool calls (gpt-oss's harmony format wants it).
    pub keep_reasoning: bool,
    pub skills: Skills,
    /// The conversation this turn belongs to (set by the turn), which a
    /// search of earlier conversations leaves out.
    pub session: Option<crate::ids::SessionId>,
    /// Active project slug for this turn (defaults from the session's project).
    pub project: Option<String>,
    /// Default working directory for `run_command` and relative file paths
    /// (defaults from the active project's primary directory when set).
    pub working_dir: Option<PathBuf>,
    pub data_dir: DataDir,
    /// `tasuke-helper`, run through pkexec for `run_as_root`.
    pub helper: PathBuf,
    /// How `run_command` runs, before `bash -c`: empty normally; `as-alice`
    /// in the eval VM, where Tasuke runs as root and commands run as the person.
    pub user_command_prefix: Vec<String>,
    /// How to run `aizomectl` (a prefix: as root in the eval VM it is `as-alice aizomectl`).
    pub aizomectl: Vec<String>,
    /// Where kit apps write what their windows show (`AIZOME_KIT_INSPECT`), if anywhere.
    pub inspect_dir: Option<PathBuf>,
    /// Who the person is, when Tasuke doesn't run as them (the eval VM runs
    /// it as root for alice): the environment block names them instead.
    pub person: Option<String>,
    /// A line added to the environment block (the eval says whose machine it is).
    pub environment_note: Option<String>,
    /// How long one model request may take before it is abandoned.
    pub request_timeout: Duration,
    /// Optional fleet bridge for discovering peer Sekka machines, running
    /// sandboxed remote tools, and dispatching autonomous turns.
    pub fleet: Option<Arc<dyn crate::fleet_bridge::FleetBridge>>,
    /// Nesting depth of local cross-model delegation (`0` = top-level turn).
    pub delegation_depth: u8,
    /// Maximum allowed delegation depth (`1` allows top-level turns to delegate
    /// to child agents without allowing recursive grandchildren).
    pub max_delegation_depth: u8,
}

impl Options {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Options {
        Options {
            act: true,
            auto_approve_commands: false,
            permission_mode: PermissionMode::Manual,
            tools: ToolsConfig::default(),
            desktop_control: false,
            screen_vision: false,
            clipboard: false,
            vision_policy: VisionPolicy::Auto,
            vision_max_width: DEFAULT_OVERVIEW_WIDTH,
            tts_output: false,
            vision_buffer: None,
            preflight_frame: None,
            attachments: Vec::new(),
            base_url: base_url.into(),
            model: model.into(),
            api_key: None,
            subscription_auth: false,
            auth_error: None,
            claude_cli_override: None,
            provider: None,
            model_host: None,
            step_budget: StepBudget::default(),
            time_limit: None,
            no_new_privs: false,
            vision: false,
            coords: Coords::Pixel,
            set_of_marks: false,
            desktop_only: false,
            context_fallback: Tokens(32768),
            max_output_tokens: Tokens(8192),
            prompt: None,
            request_params: serde_json::Map::new(),
            thinking_effort: None,
            keep_reasoning: false,
            skills: Skills::default(),
            session: None,
            project: None,
            working_dir: None,
            data_dir: DataDir::user(),
            helper: default_helper(),
            user_command_prefix: Vec::new(),
            aizomectl: vec!["aizomectl".into()],
            inspect_dir: std::env::var_os("AIZOME_KIT_INSPECT").filter(|v| !v.is_empty()).map(PathBuf::from),
            person: None,
            environment_note: None,
            request_timeout: Duration::from_secs(900),
            fleet: None,
            delegation_depth: 0,
            max_delegation_depth: 1,
        }
    }

    /// The user's settings (`~/.config/tasuke/config.toml`), the router's
    /// API key file (or, for a cloud model, the account's key from the
    /// keyring), the person's own system prompt, the installed skills.
    pub fn from_config() -> Options {
        let config = Config::load();
        let port = config.server.port.unwrap_or(DEFAULT_PORT);
        let model = config.model.id.clone().unwrap_or_default();
        let mut o = Options::new(format!("http://127.0.0.1:{port}/v1"), model.clone());
        o.api_key = read_api_key();
        if let Some(p) = config.model.provider.as_deref().and_then(CloudProvider::parse) {
            o.use_cloud(p, &model);
        } else if let Some(host) = config.model.host.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            o.model_host = Some(host.to_owned());
            o.api_key = None;
        }
        o.apply_thinking_effort(config.model.effort);
        if let Some(c) = config.model.context {
            o.context_fallback = Tokens(c);
        }
        if let Some(act) = config.agent.act {
            o.act = act;
        }
        if let Some(mode) = config.agent.permission_mode {
            o.set_permission_mode(mode);
        } else if let Some(auto) = config.agent.auto_approve_commands {
            o.set_permission_mode(if auto { PermissionMode::Auto } else { PermissionMode::Manual });
        }
        o.tools = config.tools;
        if let Some(d) = config.agent.desktop_control {
            o.desktop_control = d;
        }
        if let Some(v) = config.agent.screen_vision {
            o.screen_vision = v;
        }
        if let Some(cb) = config.agent.clipboard {
            o.clipboard = cb;
        }
        if let Some(p) = config.agent.vision_policy.as_deref().and_then(VisionPolicy::parse) {
            o.vision_policy = p;
        }
        if let Some(t) = config.agent.tts_output {
            o.tts_output = t;
        }
        o.prompt = tasuke_models::prompt::own(&tasuke_models::Paths::from_env()).unwrap_or_else(|e| {
            log::warn!("reading prompt.md, so the built-in prompt is used: {e}");
            None
        });
        o.skills = Skills::discover();
        o
    }

    /// Effective permission mode, honoring legacy callers/tests that only set
    /// `auto_approve_commands = true` directly.
    pub fn effective_permission_mode(&self) -> PermissionMode {
        if self.permission_mode != PermissionMode::Manual {
            self.permission_mode
        } else if self.auto_approve_commands {
            PermissionMode::Auto
        } else {
            PermissionMode::Manual
        }
    }

    /// Set `permission_mode` and keep legacy `auto_approve_commands` in sync.
    pub fn set_permission_mode(&mut self, mode: PermissionMode) {
        self.permission_mode = mode;
        self.auto_approve_commands = mode != PermissionMode::Manual;
    }

    /// Run a cloud model through the person's own account, its key from the
    /// keyring (or the provider's environment variable). Claude and GPT see
    /// images, and numbered controls help them as they help local models.
    pub fn use_cloud(&mut self, provider: CloudProvider, model: &str) {
        self.provider = Some(provider);
        self.model_host = None;
        self.base_url = provider.api_base();
        self.model = model.to_owned();
        // The key or OAuth token is looked up when needed ([`Options::resolve_key`]),
        // off the window's thread.
        self.api_key = None;
        self.subscription_auth = false;
        self.auth_error = None;
        self.vision = true;
        self.set_of_marks = true;
        self.coords = Coords::Pixel;
        self.context_fallback = Tokens(provider.default_context());
        // Local sampling settings mean nothing to a cloud API (and Claude refuses them).
        self.request_params.clear();
        self.keep_reasoning = false;
    }

    /// Translate `effort` into provider-specific `request_params` (OpenAI reasoning effort,
    /// Anthropic adaptive effort / off flag, or local `enable_thinking`).
    pub fn apply_thinking_effort(&mut self, effort: Option<ThinkingEffort>) {
        self.thinking_effort = effort;
        let Some(effort) = effort else { return };
        match self.provider {
            Some(CloudProvider::Anthropic) => {
                if effort == ThinkingEffort::Off {
                    self.request_params.insert("thinking_off".into(), serde_json::json!(true));
                    self.request_params.remove("effort");
                } else {
                    self.request_params.remove("thinking_off");
                    let wire = if effort == ThinkingEffort::XHigh { "max" } else { effort.as_str() };
                    self.request_params.insert("effort".into(), serde_json::json!(wire));
                }
            }
            Some(CloudProvider::OpenAi) => {
                let wire = if effort == ThinkingEffort::Off { "low" } else { effort.as_str() };
                self.request_params.insert("effort".into(), serde_json::json!(wire));
            }
            Some(CloudProvider::Google) => {
                // Antigravity ACP chooses effort via the model variant slug.
            }
            None => {
                if effort == ThinkingEffort::Off {
                    let kwargs = self
                        .request_params
                        .entry("chat_template_kwargs".to_owned())
                        .or_insert_with(|| serde_json::json!({}));
                    if !kwargs.is_object() {
                        *kwargs = serde_json::json!({});
                    }
                    if let Some(obj) = kwargs.as_object_mut() {
                        obj.insert("enable_thinking".into(), serde_json::json!(false));
                    }
                } else if let Some(obj) =
                    self.request_params.get_mut("chat_template_kwargs").and_then(serde_json::Value::as_object_mut)
                    && obj.get("enable_thinking").and_then(serde_json::Value::as_bool) == Some(false)
                {
                    obj.insert("enable_thinking".into(), serde_json::json!(true));
                }
            }
        }
    }

    /// A cloud model's key or ChatGPT subscription OAuth token, unless one was
    /// given. The keyring or token refresh may block: call it off any window's
    /// thread.
    pub fn resolve_key(&mut self) {
        if let Some(p) = self.provider
            && self.api_key.is_none()
        {
            let paths = tasuke_models::Paths::from_env();
            match tasuke_models::cloud::auth_for(p, &paths) {
                Ok(Some(auth)) => {
                    self.subscription_auth = auth.is_subscription();
                    self.api_key = Some(auth.bearer().expose().to_owned());
                    self.auth_error = None;
                }
                Ok(None) => {
                    self.subscription_auth = false;
                }
                Err(e) => {
                    self.subscription_auth = false;
                    self.auth_error = Some(e.to_string());
                }
            }
        }
    }

    /// Run `model` on Tasuke's own model server, undoing [`Options::use_cloud`].
    pub fn use_local(&mut self, model: &str) {
        let port = Config::load().server.port.unwrap_or(DEFAULT_PORT);
        let fresh = Options::new(format!("http://127.0.0.1:{port}/v1"), model);
        self.provider = None;
        self.model_host = None;
        self.base_url = fresh.base_url;
        self.model = fresh.model;
        self.api_key = read_api_key();
        self.subscription_auth = false;
        self.auth_error = None;
        self.claude_cli_override = None;
        self.vision = fresh.vision;
        self.set_of_marks = fresh.set_of_marks;
        self.coords = fresh.coords;
        self.context_fallback = fresh.context_fallback;
    }

    /// Run `model` on a peer machine's Gate-protected shared model proxy over
    /// the tailnet. The peer authenticates via `tailscale whois` and injects its
    /// own local bearer key, so `api_key` stays `None` here.
    pub fn use_peer_model(&mut self, host: &str, model: &str) {
        self.use_local(model);
        self.model_host = Some(host.trim().to_owned());
        self.api_key = None;
    }

    /// Resolve `self.model_host` into `self.base_url` via `self.fleet`, clearing
    /// `self.api_key` so local secrets are never transmitted across the tailnet.
    pub fn resolve_model_host(&mut self) -> Result<(), String> {
        if self.provider.is_some() {
            return Ok(());
        }
        let Some(host) = self.model_host.clone() else {
            return Ok(());
        };
        let fleet = self.fleet.as_ref().ok_or_else(|| {
            format!("Cannot reach peer GPU {host:?}: fleet routing is disabled for this turn.")
        })?;
        let url = fleet.resolve_shared_model_base_url(&host)?;
        self.base_url = url;
        self.api_key = None;
        Ok(())
    }

    /// The API this turn speaks.
    pub fn wire(&self) -> Wire {
        Wire::of(self.provider)
    }
}

/// Where `tasuke-helper` is: `$TASUKE_HELPER`, the path the package was
/// built with, or beside this executable.
fn default_helper() -> PathBuf {
    if let Some(p) = std::env::var_os("TASUKE_HELPER").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    if let Some(p) = option_env!("TASUKE_HELPER_PATH") {
        return PathBuf::from(p);
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("tasuke-helper")))
        .unwrap_or_else(|| PathBuf::from("/run/current-system/sw/bin/tasuke-helper"))
}

/// The parts of `~/.config/tasuke/config.toml` the agent reads. Unknown
/// keys are ignored; a broken file reads as empty.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub model: ModelConfig,
    pub server: ServerConfig,
    pub agent: AgentConfig,
    pub tools: ToolsConfig,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ModelConfig {
    pub id: Option<String>,
    /// "anthropic" or "openai" when `id` is a cloud model.
    pub provider: Option<String>,
    /// Peer machine hosting this local model across the tailnet.
    pub host: Option<String>,
    pub context: Option<u64>,
    pub effort: Option<ThinkingEffort>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub port: Option<u16>,
    pub idle_minutes: Option<u32>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    pub act: Option<bool>,
    pub auto_approve_commands: Option<bool>,
    pub permission_mode: Option<PermissionMode>,
    pub desktop_control: Option<bool>,
    pub screen_vision: Option<bool>,
    pub clipboard: Option<bool>,
    pub vision_policy: Option<String>,
    pub tts_output: Option<bool>,
}

impl Config {
    pub fn path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join(".config"));
        base.join("tasuke/config.toml")
    }

    pub fn load() -> Config {
        Config::load_from(&Config::path())
    }

    pub fn load_from(path: &Path) -> Config {
        std::fs::read_to_string(path).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
    }
}

/// The router's key, `$XDG_RUNTIME_DIR/tasuke/api-key`, if it is there.
pub fn read_api_key() -> Option<String> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty())?;
    let key = std::fs::read_to_string(PathBuf::from(dir).join("tasuke/api-key")).ok()?;
    let key = key.trim();
    (!key.is_empty()).then(|| key.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_reads_what_it_knows_and_ignores_the_rest() {
        let dir = std::env::temp_dir().join(format!("tasuke-config-{}", crate::ids::random_hex(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        std::fs::write(
            &p,
            "[model]\nid = \"gemma-4-31b\"\ncontext = 49152\n[server]\nport = 9000\nother = 1\n[agent]\nact = false\n",
        )
        .unwrap();
        let c = Config::load_from(&p);
        assert_eq!(c.model.id.as_deref(), Some("gemma-4-31b"));
        assert_eq!(c.model.context, Some(49152));
        assert_eq!(c.server.port, Some(9000));
        assert_eq!(c.agent.act, Some(false));
        std::fs::write(&p, "[model\nbroken").unwrap();
        assert!(Config::load_from(&p).model.id.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn coords_parse() {
        assert_eq!(Coords::parse("norm1000"), Some(Coords::Norm1000));
        assert_eq!(Coords::parse("norm1"), Some(Coords::Norm1));
        assert_eq!(Coords::parse("pixel"), Some(Coords::Pixel));
        assert_eq!(Coords::parse("inches"), None);
        assert_eq!(Coords::parse("affine:1,2,3"), None);
        let gemma = Coords::parse("affine:1.45,8,0.99,-32").unwrap();
        let (x, y) = gemma.to_image(100.0, 100.0, 1440.0, 900.0);
        assert!((x - 153.0).abs() < 1e-9 && (y - 67.0).abs() < 1e-9);
        assert_eq!(Coords::Norm1000.to_image(500.0, 500.0, 1440.0, 900.0), (720.0, 450.0));
        assert_eq!(Coords::Norm1.to_image(0.5, 0.25, 1440.0, 900.0), (720.0, 225.0));
    }

    #[test]
    fn coords_read_from_toml_names_and_tables() {
        #[derive(Deserialize)]
        struct M {
            coords: Coords,
        }
        let m: M = toml::from_str("coords = \"norm1\"").unwrap();
        assert_eq!(m.coords, Coords::Norm1);
        let m: M = toml::from_str("coords = { x = [1.45, 8.0], y = [0.99, -32.0] }").unwrap();
        assert_eq!(
            m.coords,
            Coords::Affine { x: Axis { scale: 1.45, offset: 8.0 }, y: Axis { scale: 0.99, offset: -32.0 } }
        );
        assert!(toml::from_str::<M>("coords = \"feet\"").is_err());
    }

    #[test]
    fn apply_thinking_effort_translates_for_each_backend() {
        let mut o = Options::new("http://127.0.0.1:8737/v1", "gemma-4-31b");
        o.apply_thinking_effort(Some(ThinkingEffort::Off));
        assert_eq!(o.request_params["chat_template_kwargs"]["enable_thinking"], serde_json::json!(false));
        o.apply_thinking_effort(Some(ThinkingEffort::High));
        assert_eq!(o.request_params["chat_template_kwargs"]["enable_thinking"], serde_json::json!(true));

        o.use_cloud(CloudProvider::Anthropic, "claude-opus-5-5");
        o.apply_thinking_effort(Some(ThinkingEffort::XHigh));
        assert_eq!(o.request_params["effort"], serde_json::json!("max"));
        o.apply_thinking_effort(Some(ThinkingEffort::Off));
        assert_eq!(o.request_params["thinking_off"], serde_json::json!(true));
        assert!(o.request_params.get("effort").is_none());

        o.use_cloud(CloudProvider::OpenAi, "gpt-6.1-terra");
        o.apply_thinking_effort(Some(ThinkingEffort::Medium));
        assert_eq!(o.request_params["effort"], serde_json::json!("medium"));
    }

    #[test]
    fn peer_model_clears_api_key_and_local_or_cloud_clears_model_host() {
        let mut o = Options::new("http://127.0.0.1:8737/v1", "gemma-4-12b");
        o.api_key = Some("secret-local".into());
        o.use_peer_model("sekka-5090", "gemma-4-31b");
        assert_eq!(o.model_host.as_deref(), Some("sekka-5090"));
        assert_eq!(o.model, "gemma-4-31b");
        assert!(o.api_key.is_none());
        assert!(o.provider.is_none());
        assert!(o.resolve_model_host().is_err());

        o.use_cloud(CloudProvider::OpenAi, "gpt-6.2-sol");
        assert!(o.model_host.is_none());

        o.use_peer_model("sekka-5090", "gemma-4-31b");
        o.use_local("gemma-4-12b");
        assert!(o.model_host.is_none());
    }
}

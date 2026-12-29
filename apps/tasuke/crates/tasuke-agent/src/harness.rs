//! Formal execution harness abstraction: Tasuke's own native agent loop vs.
//! an external "wrapper harness" backed by an unmodified vendor CLI over a
//! standard protocol (currently Agent Client Protocol / ACP).
//!
//! Why this boundary exists:
//! - **Native harness (`HarnessKind::Native`):** Tasuke owns the HTTP client,
//!   system prompt, context compaction, tool loop, and bash policy (`turn.rs`,
//!   `llm.rs`, `tools.rs`, `policy.rs`). Used for local models (`llama-server`),
//!   Anthropic Console API keys, OpenAI API keys, and ChatGPT OAuth.
//! - **Wrapper harness (`HarnessKind::Wrapper`):** Some consumer subscriptions
//!   (such as Google Antigravity) require running the vendor's unmodified CLI
//!   as the backing agent rather than driving HTTP endpoints from a third-party
//!   loop. Tasuke delegates the turn to that CLI over ACP with an honest
//!   `clientInfo`, bridges Tasuke's permission modes (`Look only`, `Manual`,
//!   `Auto`, `Bypass`) and approval cards, and exposes Tasuke-unique tools
//!   (memory, Sekka skills, system usage, clipboard, screen sight) back to the
//!   wrapped agent over a local stdio MCP server (`crate::mcp_bridge`).

use std::path::PathBuf;
use std::process::Command;

use tasuke_models::{CloudProvider, Paths, PermissionMode, acp as acp_model};

use crate::agent::Control;
use crate::options::Options;
use crate::provider::Wire;
use crate::session::Session;

/// Wire transport spoken by an external wrapper harness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WrapperTransport {
    /// Agent Client Protocol JSON-RPC 2.0 over stdio (`acp --stdio`).
    AcpStdio,
    /// Official Claude Code CLI bidirectional NDJSON over stdio (`claude -p --input-format stream-json --output-format stream-json`).
    ClaudeStreamJson,
}

/// Capabilities supported by a specific wrapped agent CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WrapperCapabilities {
    /// Supports appending Tasuke context to the wrapped agent's system prompt.
    pub system_prompt_append: bool,
    /// Supports attaching local stdio MCP servers (`tasuke mcp-serve`).
    pub stdio_mcp_servers: bool,
    /// Supports session permission mode switching (`plan` / `default` / `auto` / ...).
    pub session_modes: bool,
    /// Supports a CLI bypass flag when Tasuke is in `PermissionMode::Bypass`.
    pub bypass_flag: bool,
}

/// Declarative descriptor for an external wrapper harness.
///
/// Adding another wrapped CLI later only requires adding a `WrapperSpec`
/// constructor here without modifying `turn.rs` or the GUI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WrapperSpec {
    pub id: &'static str,
    pub display_name: &'static str,
    pub transport: WrapperTransport,
    pub capabilities: WrapperCapabilities,
    pub default_model_slug: &'static str,
    pub install_hint: &'static str,
}

impl WrapperSpec {
    /// Official Google Antigravity CLI (`antigravity` / `agy`) over ACP stdio.
    pub const ANTIGRAVITY: WrapperSpec = WrapperSpec {
        id: "antigravity",
        display_name: "Antigravity",
        transport: WrapperTransport::AcpStdio,
        capabilities: WrapperCapabilities {
            system_prompt_append: true,
            stdio_mcp_servers: true,
            session_modes: true,
            bypass_flag: true,
        },
        default_model_slug: acp_model::DEFAULT_MODEL_ID,
        install_hint: "Antigravity CLI (`antigravity` or `agy`) wasn't found on PATH. Install Antigravity from Sekka's catalog, then sign in with `tasuke account login google`.",
    };

    /// Official unmodified Claude Code CLI (`claude`) over bidirectional NDJSON (`stream-json`).
    pub const CLAUDE_CODE: WrapperSpec = WrapperSpec {
        id: "claude-code",
        display_name: "Claude Code",
        transport: WrapperTransport::ClaudeStreamJson,
        capabilities: WrapperCapabilities {
            system_prompt_append: true,
            stdio_mcp_servers: true,
            session_modes: true,
            bypass_flag: true,
        },
        default_model_slug: "default",
        install_hint: "Claude Code CLI (`claude`) wasn't found on PATH. Install Claude Code, then sign in with `claude auth login` or `tasuke account login anthropic`.",
    };

    /// Map Tasuke's `act` toggle and `PermissionMode` onto the wrapped agent's
    /// ACP mode identifier.
    pub fn acp_mode_id(&self, act: bool, perm: PermissionMode) -> &'static str {
        if !act {
            "plan"
        } else {
            match perm {
                PermissionMode::Manual => "default",
                PermissionMode::Auto | PermissionMode::Bypass => "auto",
            }
        }
    }

    /// Map Tasuke's `act` toggle and `PermissionMode` onto Claude Code's
    /// `--permission-mode` / `set_permission_mode` mode identifier.
    pub fn claude_permission_mode(&self, act: bool, perm: PermissionMode) -> &'static str {
        if !act {
            "plan"
        } else {
            match perm {
                PermissionMode::Manual => "default",
                PermissionMode::Auto => "auto",
                PermissionMode::Bypass => "bypassPermissions",
            }
        }
    }

    /// Whether to spawn the wrapped binary with its bypass-permissions flag.
    /// Never enabled when `act == false` (Look only).
    pub fn should_pass_bypass_flag(&self, act: bool, perm: PermissionMode) -> bool {
        self.capabilities.bypass_flag && act && perm == PermissionMode::Bypass
    }

    /// Locate the unmodified vendor CLI binary for this wrapper harness.
    pub fn find_binary(&self) -> Option<PathBuf> {
        match self.id {
            "antigravity" => acp_model::find_binary(),
            "claude-code" => tasuke_models::claude_cli::find_binary(),
            _ => None,
        }
    }

    /// Prepare the wrapper's isolated data directory and build the spawn `Command`.
    pub fn build_command(&self, paths: &Paths, bypass_permissions: bool) -> Result<Command, String> {
        let binary = self.find_binary().ok_or_else(|| self.install_hint.to_owned())?;
        match self.id {
            "antigravity" => {
                let gemini_dir = acp_model::ensure_gemini_dir(paths)
                    .map_err(|e| format!("preparing {} data directory: {e}", self.display_name))?;
                let mut cmd = acp_model::command(&binary);
                cmd.args(acp_model::stdio_args_for_mode(&gemini_dir, bypass_permissions));
                Ok(cmd)
            }
            "claude-code" => Ok(tasuke_models::claude_cli::command(&binary)),
            other => Err(format!("unsupported wrapper harness: {other}")),
        }
    }
}

/// Which harness executes a turn for a given [`Options`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HarnessKind {
    /// Tasuke's own native `Loop` + `llm.rs` + `tools.rs`.
    Native,
    /// An external vendor CLI driven through Tasuke's wrapper harness layer.
    Wrapper(WrapperSpec),
}

impl HarnessKind {
    /// Resolve which harness owns a turn from its provider/wire configuration.
    pub fn for_options(options: &Options) -> HarnessKind {
        match options.provider {
            Some(CloudProvider::Anthropic) => {
                if options.claude_cli_override == Some(true) {
                    return HarnessKind::Wrapper(WrapperSpec::CLAUDE_CODE);
                }
                if options.claude_cli_override == Some(false) {
                    return HarnessKind::Native;
                }
                let default_base = options.base_url == CloudProvider::Anthropic.api_base();
                let custom_env_base = std::env::var("TASUKE_ANTHROPIC_BASE_URL")
                    .ok()
                    .is_some_and(|v| !v.trim().is_empty());
                if options.api_key.is_none()
                    && default_base
                    && !custom_env_base
                    && tasuke_models::claude_cli::is_linked(&Paths::from_env())
                {
                    HarnessKind::Wrapper(WrapperSpec::CLAUDE_CODE)
                } else {
                    HarnessKind::Native
                }
            }
            _ => Self::for_provider(options.provider, options.wire()),
        }
    }

    pub fn for_provider(provider: Option<CloudProvider>, wire: Wire) -> HarnessKind {
        match (provider, wire) {
            (Some(CloudProvider::Google), Wire::Acp) | (_, Wire::Acp) => {
                HarnessKind::Wrapper(WrapperSpec::ANTIGRAVITY)
            }
            _ => HarnessKind::Native,
        }
    }

    pub fn is_wrapper(self) -> bool {
        matches!(self, HarnessKind::Wrapper(_))
    }
}

/// Dispatch a turn if it belongs to an external wrapper harness.
///
/// Returns `true` when a wrapper harness handled the turn (so `turn::run`
/// returns before `resolve_key()` and `Loop::new(...)`), or `false` when the
/// native Tasuke loop should run it.
pub(crate) fn dispatch_if_wrapper(
    session: &Session,
    text: &str,
    options: &Options,
    ctl: &Control,
    lock: &mut Option<crate::session::SessionTurnLock>,
) -> bool {
    match HarnessKind::for_options(options) {
        HarnessKind::Native => false,
        HarnessKind::Wrapper(spec) => {
            match spec.transport {
                WrapperTransport::AcpStdio => crate::acp::run(spec, session, text, options.clone(), ctl, lock.take()),
                WrapperTransport::ClaudeStreamJson => {
                    crate::claude_cli::run(spec, session, text, options.clone(), ctl, lock.take());
                }
            }
            true
        }
    }
}

#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harness_kind_routes_google_acp_to_wrapper_and_others_to_native() {
        assert_eq!(HarnessKind::for_provider(None, Wire::Chat), HarnessKind::Native);
        assert_eq!(HarnessKind::for_provider(Some(CloudProvider::Anthropic), Wire::Anthropic), HarnessKind::Native);
        assert_eq!(HarnessKind::for_provider(Some(CloudProvider::OpenAi), Wire::Responses), HarnessKind::Native);
        assert_eq!(
            HarnessKind::for_provider(Some(CloudProvider::Google), Wire::Acp),
            HarnessKind::Wrapper(WrapperSpec::ANTIGRAVITY)
        );
    }

    #[test]
    fn harness_kind_for_options_routes_claude_cli_override_and_respects_api_key_or_custom_base() {
        let mut opts = Options::new("", "claude-sonnet-5-5");
        opts.use_cloud(CloudProvider::Anthropic, "claude-sonnet-5-5");
        opts.claude_cli_override = Some(true);
        assert_eq!(HarnessKind::for_options(&opts), HarnessKind::Wrapper(WrapperSpec::CLAUDE_CODE));

        opts.claude_cli_override = Some(false);
        assert_eq!(HarnessKind::for_options(&opts), HarnessKind::Native);

        opts.claude_cli_override = None;
        opts.api_key = Some("sk-ant-api03-test".into());
        assert_eq!(HarnessKind::for_options(&opts), HarnessKind::Native);

        opts.api_key = None;
        opts.base_url = "http://127.0.0.1:9999/v1".into();
        assert_eq!(HarnessKind::for_options(&opts), HarnessKind::Native);
    }

    #[test]
    fn wrapper_spec_maps_permission_modes_and_guards_bypass_when_act_is_off() {
        let spec = WrapperSpec::ANTIGRAVITY;
        assert_eq!(spec.acp_mode_id(false, PermissionMode::Bypass), "plan");
        assert_eq!(spec.acp_mode_id(true, PermissionMode::Manual), "default");
        assert_eq!(spec.acp_mode_id(true, PermissionMode::Auto), "auto");
        assert_eq!(spec.acp_mode_id(true, PermissionMode::Bypass), "auto");

        assert!(!spec.should_pass_bypass_flag(false, PermissionMode::Bypass));
        assert!(!spec.should_pass_bypass_flag(true, PermissionMode::Manual));
        assert!(!spec.should_pass_bypass_flag(true, PermissionMode::Auto));
        assert!(spec.should_pass_bypass_flag(true, PermissionMode::Bypass));

        let cc = WrapperSpec::CLAUDE_CODE;
        assert_eq!(cc.claude_permission_mode(false, PermissionMode::Bypass), "plan");
        assert_eq!(cc.claude_permission_mode(true, PermissionMode::Manual), "default");
        assert_eq!(cc.claude_permission_mode(true, PermissionMode::Auto), "auto");
        assert_eq!(cc.claude_permission_mode(true, PermissionMode::Bypass), "bypassPermissions");
        assert!(!cc.should_pass_bypass_flag(false, PermissionMode::Bypass));
        assert!(cc.should_pass_bypass_flag(true, PermissionMode::Bypass));
    }
}

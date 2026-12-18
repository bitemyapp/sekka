//! Local cross-model agent delegation (`list_agents` and `delegate_task`).
//!
//! Inspired by T3 Code's orchestrator control plane:
//! - `list_agents` discovers connected local and cloud models plus the current
//!   turn's permission ceiling so the parent never guesses unavailable targets.
//! - `delegate_task` runs one isolated child turn via [`crate::Agent::start`]
//!   with **only** the delegated brief (no parent history), capped at or below
//!   the parent's `act` / `PermissionMode` ceiling, with no recursive
//!   grandchildren (`delegation_depth < max_delegation_depth`), optional git
//!   worktree isolation (`isolation = "worktree"`), and deadlock-free handling
//!   of any interactive approval prompts.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use tasuke_models::{
    Catalog, CloudProvider, Config, Paths, PermissionMode, Store, ThinkingEffort, acp as acp_model,
    chatgpt as chatgpt_model, claude_cli as cc_model, secrets,
};

use crate::agent::Agent;
use crate::event::{Decision, Event, FinishReason, ToolOutput, ToolStatus};
use crate::ids::random_hex;
use crate::options::{Coords, DEFAULT_PORT, Options, home_dir};
use crate::session::Session;
use crate::tools::Outcome;

const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Parsed delegation target (`local/<id>`, `<cloud>/<id>`, or `peer/<host>/<id>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DelegationTarget {
    Local(String),
    Cloud(CloudProvider, String),
    Peer { host: String, model: String },
}

/// Parse a delegation target like `"anthropic/claude-opus-5-5"`,
/// `"google/gemini-4-neon-high"`, `"openai/gpt-6.2-sol"`, `"local/gemma-4-26b"`,
/// `"peer/sekka-5090/gemma-4-31b"`, or a bare local model id `"gemma-4-26b"`.
pub(crate) fn parse_target(raw: &str) -> Result<DelegationTarget, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(
            "target must not be empty (expected e.g. `anthropic/<id>`, `google/<id>`, `openai/<id>`, `local/<id>`, or `peer/<host>/<id>`)"
                .into(),
        );
    }
    if let Some((prefix, rest)) = trimmed.split_once('/') {
        let model = rest.trim();
        if model.is_empty() {
            return Err(format!("missing model id after `{prefix}/`"));
        }
        let lower = prefix.trim().to_ascii_lowercase();
        if lower == "local" {
            return Ok(DelegationTarget::Local(model.to_owned()));
        }
        if lower == "peer" {
            let Some((host, peer_model)) = model.split_once('/') else {
                return Err("peer target must use `peer/<host>/<model_id>`".into());
            };
            let host = host.trim();
            let peer_model = peer_model.trim();
            if host.is_empty() || peer_model.is_empty() {
                return Err("peer target must use `peer/<host>/<model_id>`".into());
            }
            return Ok(DelegationTarget::Peer { host: host.to_owned(), model: peer_model.to_owned() });
        }
        if let Some(p) = CloudProvider::parse(&lower) {
            return Ok(DelegationTarget::Cloud(p, model.to_owned()));
        }
        return Err(format!(
            "unknown provider prefix {prefix:?}; use `anthropic/`, `openai/`, `google/`, `local/`, or `peer/<host>/`"
        ));
    }
    Ok(DelegationTarget::Local(trimmed.to_owned()))
}

/// True when `target` explicitly targets a different cloud provider than the
/// current turn (used to gate unasked cross-provider jumps in Manual mode).
pub(crate) fn is_cross_provider(parent: &Options, target: &str) -> bool {
    match parse_target(target) {
        Ok(DelegationTarget::Cloud(p, _)) => parent.provider != Some(p),
        _ => false,
    }
}

/// Discover available local and cloud delegation targets without modifying state.
pub(crate) fn execute_list_agents(o: &Options) -> Outcome {
    let paths = Paths::from_env();
    let catalog = Catalog::load_default();
    let store = Store::from_paths(&paths);

    let mut lines = Vec::new();
    let cur_provider = match o.provider {
        Some(p) => p.as_str(),
        None => "local",
    };
    let perm = match o.effective_permission_mode() {
        PermissionMode::Manual => "manual",
        PermissionMode::Auto => "auto",
        PermissionMode::Bypass => "bypass",
    };
    lines.push(format!(
        "Current turn: {cur_provider}/{} (act={}, permissions={perm}, depth={}/{})",
        if o.model.is_empty() { "default" } else { o.model.as_str() },
        if o.act { "on" } else { "off" },
        o.delegation_depth,
        o.max_delegation_depth,
    ));

    // Local downloaded models
    let mut local_ids: Vec<String> = catalog
        .models
        .iter()
        .filter(|m| store.complete(m))
        .map(|m| format!("local/{} ({})", m.id.as_str(), m.name))
        .collect();
    if let Ok(entries) = std::fs::read_dir(store.root()) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("gguf")
                && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
                && !local_ids.iter().any(|l| l.starts_with(&format!("local/{stem} ")))
            {
                local_ids.push(format!("local/{stem}"));
            }
        }
    }
    if local_ids.is_empty() {
        lines.push("Local models: none downloaded".into());
    } else {
        lines.push(format!("Local models: {}", local_ids.join(", ")));
    }

    // Fleet-shared peer GPU models
    if let Some(fleet) = &o.fleet
        && let Ok(machines) = fleet.list_machines()
    {
        for m in machines {
            if !m.reachable || m.shared_models_port.is_none() || m.shared_models.is_empty() {
                continue;
            }
            let items: Vec<String> = m
                .shared_models
                .iter()
                .map(|sm| {
                    let state = if sm.loaded { ", loaded" } else { "" };
                    format!("peer/{}/{} ({}{state})", m.name, sm.id, sm.name)
                })
                .collect();
            lines.push(format!("Fleet GPUs ({}): {}", m.name, items.join(", ")));
        }
    }

    // Anthropic
    if cc_model::is_linked(&paths) {
        match cc_model::probe(&paths) {
            tasuke_models::ClaudeCliStatus::Ready { label, models, .. } => {
                let ids: Vec<String> = models.iter().map(|m| format!("anthropic/{}", m.id)).collect();
                lines.push(format!("Anthropic (Claude Code CLI · {label}): {}", ids.join(", ")));
            }
            tasuke_models::ClaudeCliStatus::NotSignedIn { .. } => {
                lines.push("Anthropic (Claude Code CLI linked): not signed in".into());
            }
            tasuke_models::ClaudeCliStatus::BinaryMissing => {
                lines.push("Anthropic (Claude Code CLI linked): `claude` binary missing".into());
            }
            tasuke_models::ClaudeCliStatus::Error(e) => {
                lines.push(format!("Anthropic (Claude Code CLI): error ({e})"));
            }
        }
    } else if has_api_key(CloudProvider::Anthropic) {
        let ids: Vec<String> = catalog
            .cloud
            .iter()
            .filter(|c| c.provider == CloudProvider::Anthropic)
            .map(|c| format!("anthropic/{}", c.id))
            .collect();
        lines.push(format!("Anthropic (API key): {}", ids.join(", ")));
    } else {
        lines.push("Anthropic: not connected".into());
    }

    // OpenAI
    match chatgpt_model::status(&paths) {
        tasuke_models::ChatGptStatus::SignedIn { label, plan_usage: true, .. } => {
            let ids: Vec<String> = catalog
                .cloud
                .iter()
                .filter(|c| c.provider == CloudProvider::OpenAi)
                .map(|c| format!("openai/{}", c.id))
                .collect();
            lines.push(format!("OpenAI (ChatGPT subscription · {label}): {}", ids.join(", ")));
        }
        _ if has_api_key(CloudProvider::OpenAi) => {
            let ids: Vec<String> = catalog
                .cloud
                .iter()
                .filter(|c| c.provider == CloudProvider::OpenAi)
                .map(|c| format!("openai/{}", c.id))
                .collect();
            lines.push(format!("OpenAI (API key): {}", ids.join(", ")));
        }
        _ => {
            lines.push("OpenAI: not connected".into());
        }
    }

    // Google (Antigravity ACP)
    match acp_model::probe(&paths) {
        tasuke_models::AcpStatus::Ready { agent_name, models, .. } => {
            let ids: Vec<String> = if models.is_empty() {
                vec![format!("google/{}", acp_model::DEFAULT_MODEL_ID)]
            } else {
                models.iter().map(|m| format!("google/{}", m.id)).collect()
            };
            lines.push(format!("Google ({agent_name} ACP): {}", ids.join(", ")));
        }
        tasuke_models::AcpStatus::NotSignedIn { .. } => {
            lines.push("Google (Antigravity ACP): not signed in".into());
        }
        tasuke_models::AcpStatus::BinaryMissing => {
            lines.push("Google (Antigravity ACP): not installed".into());
        }
        tasuke_models::AcpStatus::Error(e) => {
            lines.push(format!("Google (Antigravity ACP): error ({e})"));
        }
    }

    Outcome::text(ToolOutput::done(lines.join("\n")))
}

fn has_api_key(provider: CloudProvider) -> bool {
    secrets::lookup(provider).is_some()
        || std::env::var(provider.env_var()).ok().and_then(|v| tasuke_models::ApiKey::new(&v)).is_some()
}

fn parse_effort(raw: Option<&str>) -> Option<ThinkingEffort> {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("off") => Some(ThinkingEffort::Off),
        Some("low") => Some(ThinkingEffort::Low),
        Some("medium" | "med") => Some(ThinkingEffort::Medium),
        Some("high") => Some(ThinkingEffort::High),
        Some("max" | "xhigh") => Some(ThinkingEffort::XHigh),
        _ => None,
    }
}

fn apply_catalog_local_options(opts: &mut Options, catalog: &Catalog) {
    let Some(entry) = catalog.get(&tasuke_models::ModelId::new(opts.model.clone())) else {
        return;
    };
    opts.vision = entry.vision.is_some();
    if let Some(v) = entry.vision {
        opts.coords = match v.coords {
            tasuke_models::Coords::Pixel => Coords::Pixel,
            tasuke_models::Coords::Norm1000 => Coords::Norm1000,
            tasuke_models::Coords::Norm1 => Coords::Norm1,
        };
    }
    opts.keep_reasoning |= entry.keep_reasoning;
    for (k, v) in &entry.sampling {
        if let Ok(j) = serde_json::to_value(v) {
            opts.request_params.entry(k.clone()).or_insert(j);
        }
    }
    if !entry.template_kwargs.is_empty()
        && !opts.request_params.contains_key("chat_template_kwargs")
        && let Ok(j) = serde_json::to_value(&entry.template_kwargs)
    {
        opts.request_params.insert("chat_template_kwargs".into(), j);
    }
}

struct WorktreeGuard {
    repo_root: PathBuf,
    path: PathBuf,
    base_head: String,
}

impl WorktreeGuard {
    fn create(cwd: &Path) -> Result<Self, String> {
        let root_out = Command::new("git")
            .args(["rev-parse", "--show-toplevel"])
            .current_dir(cwd)
            .output()
            .map_err(|e| format!("running git to locate repository: {e}"))?;
        if !root_out.status.success() {
            return Err(format!(
                "isolation='worktree' requires a git repository (not found at {})",
                cwd.display()
            ));
        }
        let repo_root = PathBuf::from(String::from_utf8_lossy(&root_out.stdout).trim());
        let head_out = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo_root)
            .output()
            .map_err(|e| format!("reading git HEAD: {e}"))?;
        if !head_out.status.success() {
            return Err("cannot create a git worktree: repository has no HEAD commit yet".into());
        }
        let base_head = String::from_utf8_lossy(&head_out.stdout).trim().to_owned();
        let path = std::env::temp_dir().join(format!("tasuke-worktree-{}", random_hex(8)));
        let add_out = Command::new("git")
            .args(["worktree", "add", "--detach"])
            .arg(&path)
            .arg("HEAD")
            .current_dir(&repo_root)
            .output()
            .map_err(|e| format!("creating git worktree: {e}"))?;
        if !add_out.status.success() {
            let err = String::from_utf8_lossy(&add_out.stderr).trim().to_owned();
            return Err(format!("git worktree add failed: {err}"));
        }
        Ok(Self { repo_root, path, base_head })
    }

    /// Inspect worktree state after the child finishes. Removes clean worktrees
    /// automatically; preserves modified worktrees and returns a summary line.
    fn finish(self) -> String {
        let status_out = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&self.path)
            .output()
            .ok();
        let dirty = status_out
            .as_ref()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default();
        let head_now = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&self.path)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default();
        let head_moved = !head_now.is_empty() && head_now != self.base_head;

        if dirty.is_empty() && !head_moved {
            let _ = Command::new("git")
                .args(["worktree", "remove", "--force"])
                .arg(&self.path)
                .current_dir(&self.repo_root)
                .output();
            return "cleaned up (no changes)".into();
        }

        let diff_stat = Command::new("git")
            .args(["diff", "--stat"])
            .current_dir(&self.path)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default();
        let mut parts = vec![format!("kept at {}", self.path.display())];
        if head_moved {
            parts.push(format!("HEAD moved {} -> {}", &self.base_head[..self.base_head.len().min(8)], &head_now[..head_now.len().min(8)]));
        }
        if !dirty.is_empty() {
            let files = dirty.lines().take(12).collect::<Vec<_>>().join(", ");
            parts.push(format!("status: {files}"));
        }
        if !diff_stat.is_empty() {
            parts.push(format!("diff:\n{diff_stat}"));
        }
        parts.join(" · ")
    }
}

/// Run an isolated delegated subtask on another local or cloud model.
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_delegate_task(
    o: &Options,
    target: &str,
    task: &str,
    role: Option<&str>,
    act: bool,
    effort: Option<&str>,
    isolation: &str,
    timeout_seconds: u32,
    cancel: &AtomicBool,
) -> Outcome {
    if !o.tools.generic.subagents {
        return Outcome::text(ToolOutput::with_status(
            ToolStatus::Refused,
            "Delegate to other models is disabled in Tasuke Tools settings.",
        ));
    }
    if o.delegation_depth >= o.max_delegation_depth {
        return Outcome::text(ToolOutput::with_status(
            ToolStatus::Refused,
            "Delegated child agents cannot spawn further subagents.",
        ));
    }
    if act && !o.act {
        return Outcome::text(ToolOutput::with_status(
            ToolStatus::Refused,
            "Act is off, so delegated agents can only run in read-only mode (act=false).",
        ));
    }

    let target_kind = match parse_target(target) {
        Ok(v) => v,
        Err(e) => return Outcome::text(ToolOutput::failed(e)),
    };

    let paths = Paths::from_env();
    let catalog = Catalog::load_default();

    // Verify target availability before spawning — never silently switch providers.
    let mut child_opts = Options::from_config();
    match &target_kind {
        DelegationTarget::Local(model_id) => {
            let store = Store::from_paths(&paths);
            let port_str = Config::load(&paths)
                .ok()
                .map(|c| c.server.port.to_string())
                .unwrap_or_else(|| DEFAULT_PORT.to_string());
            let default_local_url = format!("http://127.0.0.1:{port_str}/v1");
            let using_custom_local_server =
                o.provider.is_none() && o.model_host.is_none() && !o.base_url.is_empty() && o.base_url != default_local_url;
            if using_custom_local_server {
                child_opts.base_url = o.base_url.clone();
                child_opts.api_key = o.api_key.clone();
                child_opts.provider = None;
                child_opts.model_host = None;
                child_opts.model = model_id.clone();
            } else {
                let model_key = tasuke_models::ModelId::new(model_id.clone());
                let downloaded = catalog.get(&model_key).is_some_and(|e| store.complete(e))
                    || store.root().join(format!("{model_id}.gguf")).is_file();
                if !downloaded {
                    return Outcome::text(ToolOutput::failed(format!(
                        "Local model `local/{model_id}` is not downloaded. Call `list_agents` to see available targets."
                    )));
                }
                child_opts.use_local(model_id);
                apply_catalog_local_options(&mut child_opts, &catalog);
            }
        }
        DelegationTarget::Peer { host, model } => {
            let Some(fleet) = &o.fleet else {
                return Outcome::text(ToolOutput::failed(format!(
                    "Cannot delegate to `peer/{host}/{model}`: fleet routing is disabled in this turn."
                )));
            };
            let base_url = match fleet.resolve_shared_model_base_url(host) {
                Ok(u) => u,
                Err(e) => return Outcome::text(ToolOutput::failed(e)),
            };
            child_opts.use_peer_model(host, model);
            child_opts.base_url = base_url;
            child_opts.api_key = None;
            apply_catalog_local_options(&mut child_opts, &catalog);
        }
        DelegationTarget::Cloud(CloudProvider::Anthropic, model_id) => {
            let linked = cc_model::is_linked(&paths);
            let keyed = has_api_key(CloudProvider::Anthropic);
            let same_turn_override = o.provider == Some(CloudProvider::Anthropic)
                && (o.api_key.is_some() || o.claude_cli_override == Some(true));
            if !linked && !keyed && !same_turn_override {
                return Outcome::text(ToolOutput::failed(
                    "Anthropic is not connected (neither Claude Code CLI nor API key). Call `list_agents` to see available targets.",
                ));
            }
            child_opts.use_cloud(CloudProvider::Anthropic, &model_id);
            if o.provider == Some(CloudProvider::Anthropic) {
                if o.base_url != CloudProvider::Anthropic.api_base() {
                    child_opts.base_url = o.base_url.clone();
                }
                if o.api_key.is_some() {
                    child_opts.api_key = o.api_key.clone();
                }
                if o.claude_cli_override.is_some() {
                    child_opts.claude_cli_override = o.claude_cli_override;
                }
            }
        }
        DelegationTarget::Cloud(CloudProvider::OpenAi, model_id) => {
            let sub = matches!(
                chatgpt_model::status(&paths),
                tasuke_models::ChatGptStatus::SignedIn { plan_usage: true, .. }
            );
            let keyed = has_api_key(CloudProvider::OpenAi);
            let same_turn_key = o.provider == Some(CloudProvider::OpenAi) && o.api_key.is_some();
            if !sub && !keyed && !same_turn_key {
                return Outcome::text(ToolOutput::failed(
                    "OpenAI is not connected (neither ChatGPT subscription nor API key). Call `list_agents` to see available targets.",
                ));
            }
            child_opts.use_cloud(CloudProvider::OpenAi, &model_id);
            if o.provider == Some(CloudProvider::OpenAi) {
                if o.base_url != CloudProvider::OpenAi.api_base() {
                    child_opts.base_url = o.base_url.clone();
                }
                if o.api_key.is_some() {
                    child_opts.api_key = o.api_key.clone();
                }
            }
        }
        DelegationTarget::Cloud(CloudProvider::Google, model_id) => {
            if acp_model::find_binary().is_none() {
                return Outcome::text(ToolOutput::failed(
                    "Google Antigravity CLI (`antigravity` or `agy`) is not installed. Call `list_agents` to see available targets.",
                ));
            }
            child_opts.use_cloud(CloudProvider::Google, &model_id);
        }
    }

    if let Some(eff) = parse_effort(effort) {
        child_opts.apply_thinking_effort(Some(eff));
    }

    // Inherit workspace & safety ceiling; never escalate privileges or nest further.
    child_opts.data_dir = o.data_dir.clone();
    child_opts.project = o.project.clone();
    child_opts.skills = o.skills.clone();
    child_opts.tools = o.tools.clone();
    child_opts.tools.generic.run_as_root = false;
    child_opts.tools.generic.desktop_control = false;
    child_opts.tools.generic.subagents = false;
    child_opts.desktop_control = false;
    child_opts.screen_vision = false;
    child_opts.clipboard = false;
    child_opts.fleet = None;
    child_opts.act = act && o.act;
    let child_perm = if !child_opts.act {
        PermissionMode::Manual
    } else if o.effective_permission_mode() == PermissionMode::Bypass {
        PermissionMode::Bypass
    } else {
        PermissionMode::Auto
    };
    child_opts.set_permission_mode(child_perm);
    child_opts.delegation_depth = o.delegation_depth.saturating_add(1);
    child_opts.max_delegation_depth = o.max_delegation_depth;
    child_opts.time_limit = Some(Duration::from_secs(u64::from(timeout_seconds.clamp(10, 600))));
    child_opts.user_command_prefix = o.user_command_prefix.clone();
    child_opts.aizomectl = o.aizomectl.clone();
    child_opts.person = o.person.clone();

    let parent_cwd = o
        .working_dir
        .clone()
        .filter(|d| d.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(home_dir);

    let worktree = match isolation.trim().to_ascii_lowercase().as_str() {
        "" | "shared" => {
            child_opts.working_dir = o.working_dir.clone();
            None
        }
        "worktree" => match WorktreeGuard::create(&parent_cwd) {
            Ok(wt) => {
                child_opts.working_dir = Some(wt.path.clone());
                Some(wt)
            }
            Err(e) => return Outcome::text(ToolOutput::failed(e)),
        },
        other => {
            return Outcome::text(ToolOutput::failed(format!(
                "invalid isolation {other:?}; expected `shared` or `worktree`"
            )));
        }
    };

    let child_session = match Session::create_delegated(&o.data_dir, o.project.as_deref()) {
        Ok(s) => s,
        Err(e) => {
            if let Some(wt) = worktree {
                let _ = wt.finish();
            }
            return Outcome::text(ToolOutput::failed(format!("creating delegated session: {e}")));
        }
    };

    let role_line = role
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|r| format!("Role: {r}\n"))
        .unwrap_or_default();
    let mode_line = if child_opts.act {
        "Mode: act enabled (non-destructive edits/commands allowed; destructive or admin actions are blocked)."
    } else {
        "Mode: read-only (inspect and report only; do not modify files)."
    };
    let child_prompt = format!(
        "You are running as a delegated Tasuke subagent. Complete the task directly and return a concise, factual report. Do not spawn further subagents.\n{role_line}{mode_line}\n\nTask:\n{task}"
    );

    let handle = Agent::start(&child_session, &child_prompt, child_opts);
    let rx = handle.events();

    let mut reply = String::new();
    let mut errors: Vec<String> = Vec::new();
    let mut completed_actions: Vec<String> = Vec::new();
    let mut pending_actions: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut resolved_model: Option<String> = None;
    let mut finish_reason = FinishReason::Failed;
    let mut cancel_sent = false;

    loop {
        if cancel.load(Ordering::Relaxed) && !cancel_sent {
            cancel_sent = true;
            handle.cancel();
        }
        match rx.recv_timeout(POLL_INTERVAL) {
            Ok(ev) => match ev {
                Event::TextDelta { text } => reply.push_str(&text),
                Event::ToolCall { id, call, needs } => {
                    if needs.asks() {
                        handle.decide(
                            &id,
                            Decision::Deny {
                                note: Some(
                                    "Delegated child agents cannot ask interactive approval for destructive or administrator actions; report what needs approval back to the parent."
                                        .into(),
                                ),
                            },
                        );
                    } else {
                        pending_actions.insert(id.as_str().to_owned(), call.summary());
                    }
                }
                Event::ToolOutput { id, output } => {
                    if output.status == ToolStatus::Done
                        && let Some(what) = pending_actions.remove(id.as_str())
                        && completed_actions.len() < 12
                    {
                        completed_actions.push(what);
                    }
                }
                Event::Error { text, .. } => errors.push(text),
                Event::TurnFinished { reason, resolved_model: rm, .. } => {
                    finish_reason = reason;
                    if rm.is_some() {
                        resolved_model = rm;
                    }
                    break;
                }
                _ => {}
            },
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    handle.join();

    let worktree_note = worktree.map(WorktreeGuard::finish);
    let display_target = match (&target_kind, resolved_model.as_deref()) {
        (DelegationTarget::Cloud(p, _), Some(rm)) => format!("{}/{}", p.as_str(), rm),
        (DelegationTarget::Cloud(p, id), None) => format!("{}/{}", p.as_str(), id),
        (DelegationTarget::Local(id), _) => format!("local/{id}"),
        (DelegationTarget::Peer { host, model }, _) => format!("peer/{host}/{model}"),
    };

    let mut report = Vec::new();
    report.push(format!("Target: {display_target}"));
    report.push(format!("Status: {finish_reason:?}"));
    report.push(format!("Session: {}", child_session.id()));
    if let Some(wt) = worktree_note {
        report.push(format!("Worktree: {wt}"));
    }
    if !completed_actions.is_empty() {
        report.push(format!("Actions:\n- {}", completed_actions.join("\n- ")));
    }
    if !errors.is_empty() {
        report.push(format!("Errors:\n{}", errors.join("\n")));
    }
    if !reply.trim().is_empty() {
        report.push(format!("Response:\n{}", reply.trim()));
    }
    let body = report.join("\n\n");

    match finish_reason {
        FinishReason::Answered => Outcome::text(ToolOutput::done(body)),
        FinishReason::Cancelled => Outcome::text(ToolOutput::with_status(ToolStatus::Cancelled, body)),
        _ => Outcome::text(ToolOutput::failed(body)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_target_recognizes_cloud_local_peer_and_rejects_invalid_prefixes() {
        assert_eq!(
            parse_target("anthropic/claude-opus-5-5").unwrap(),
            DelegationTarget::Cloud(CloudProvider::Anthropic, "claude-opus-5-5".into())
        );
        assert_eq!(
            parse_target("google/gemini-4-neon-high").unwrap(),
            DelegationTarget::Cloud(CloudProvider::Google, "gemini-4-neon-high".into())
        );
        assert_eq!(
            parse_target("openai/gpt-6.2-sol").unwrap(),
            DelegationTarget::Cloud(CloudProvider::OpenAi, "gpt-6.2-sol".into())
        );
        assert_eq!(parse_target("local/gemma-4-26b").unwrap(), DelegationTarget::Local("gemma-4-26b".into()));
        assert_eq!(parse_target("gemma-4-26b").unwrap(), DelegationTarget::Local("gemma-4-26b".into()));
        assert_eq!(
            parse_target("peer/sekka-5090/gemma-4-31b").unwrap(),
            DelegationTarget::Peer { host: "sekka-5090".into(), model: "gemma-4-31b".into() }
        );
        assert!(parse_target("peer/sekka-5090").is_err());
        assert!(parse_target("peer//gemma-4-31b").is_err());
        assert!(parse_target("bogus/model").is_err());
        assert!(parse_target("anthropic/").is_err());
        assert!(parse_target("   ").is_err());
    }

    #[test]
    fn is_cross_provider_detects_foreign_cloud_jumps() {
        let mut opts = Options::new("", "gemma-4-26b");
        assert!(!is_cross_provider(&opts, "local/gemma-4-12b"));
        assert!(is_cross_provider(&opts, "anthropic/claude-sonnet-5-5"));

        opts.provider = Some(CloudProvider::Anthropic);
        assert!(!is_cross_provider(&opts, "anthropic/claude-haiku-5-5"));
        assert!(is_cross_provider(&opts, "google/gemini-4-neon-high"));
        assert!(!is_cross_provider(&opts, "local/gemma-4-26b"));
    }

    #[test]
    fn worktree_isolation_creates_cleans_up_clean_and_preserves_dirty() {
        let root = std::env::temp_dir().join(format!("tasuke-wt-test-{}", random_hex(6)));
        std::fs::create_dir_all(&root).unwrap();
        let run_git = |args: &[&str]| {
            let st = Command::new("git")
                .args(args)
                .current_dir(&root)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        run_git(&["init", "-q"]);
        std::fs::write(root.join("hello.txt"), "one\n").unwrap();
        run_git(&["add", "hello.txt"]);
        run_git(&["commit", "-q", "-m", "init"]);

        // Clean worktree is removed automatically.
        let clean = WorktreeGuard::create(&root).unwrap();
        let clean_path = clean.path.clone();
        assert!(clean_path.is_dir());
        let note = clean.finish();
        assert!(note.contains("cleaned up"), "{note}");
        assert!(!clean_path.exists());

        // Dirty worktree is preserved and reported.
        let dirty = WorktreeGuard::create(&root).unwrap();
        let dirty_path = dirty.path.clone();
        std::fs::write(dirty_path.join("hello.txt"), "two\n").unwrap();
        let note2 = dirty.finish();
        assert!(note2.contains("kept at"), "{note2}");
        assert!(dirty_path.exists());

        let _ = Command::new("git").args(["worktree", "remove", "--force"]).arg(&dirty_path).current_dir(&root).status();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delegate_task_enforces_act_ceiling_depth_cap_and_runs_isolated_child() {
        use std::os::unix::fs::PermissionsExt;

        let _guard = crate::harness::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-delegate-test-{}", random_hex(6)));
        std::fs::create_dir_all(root.join("cfg")).unwrap();
        let bin = root.join("mock-claude");
        let args_log = root.join("args.txt");
        let script = format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{args_log}"
while IFS= read -r line; do
  req_id=$(printf '%s' "$line" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"subtype":"initialize"'*)
      printf '{{"type":"control_response","response":{{"subtype":"success","request_id":"%s","response":{{"claude_code_version":"2.1.346"}}}}}}\n' "$req_id"
      ;;
    *'"type":"user"'*)
      printf '%s\n' '{{"type":"system","subtype":"init","session_id":"cc-child-1","model":"claude-haiku-5-5"}}'
      printf '%s\n' '{{"type":"stream_event","api_message_id":"msg_c","event":{{"type":"content_block_delta","delta":{{"type":"text_delta","text":"Child report OK"}}}}}}'
      printf '%s\n' '{{"type":"result","subtype":"success","is_error":false,"stop_reason":"end_turn","session_id":"cc-child-1","usage":{{"input_tokens":5,"output_tokens":3}}}}'
      ;;
  esac
done
"#,
            args_log = args_log.display(),
        );
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let prev_bin = std::env::var_os("TASUKE_CLAUDE_BIN");
        let prev_cfg = std::env::var_os("XDG_CONFIG_HOME");
        // SAFETY: guarded by TEST_ENV_LOCK.
        unsafe {
            std::env::set_var("TASUKE_CLAUDE_BIN", &bin);
            std::env::set_var("XDG_CONFIG_HOME", root.join("cfg"));
        }
        let paths = Paths::from_env();
        cc_model::set_linked(&paths, true).unwrap();

        let data_dir = crate::options::DataDir::new(root.join("data"));
        let mut parent = Options::new("", "gemma-4-26b");
        parent.data_dir = data_dir.clone();
        parent.act = false;
        let cancel = AtomicBool::new(false);

        // 1. Act escalation blocked when parent act is off.
        let refused_act = execute_delegate_task(
            &parent,
            "anthropic/claude-haiku-5-5",
            "Edit file",
            Some("implementation"),
            true,
            None,
            "shared",
            60,
            &cancel,
        );
        assert_eq!(refused_act.output.status, ToolStatus::Refused);

        // 2. Recursion blocked at max_delegation_depth.
        parent.delegation_depth = 1;
        let refused_depth = execute_delegate_task(
            &parent,
            "anthropic/claude-haiku-5-5",
            "Inspect",
            Some("research"),
            false,
            None,
            "shared",
            60,
            &cancel,
        );
        assert_eq!(refused_depth.output.status, ToolStatus::Refused);

        // 3. Valid read-only delegation runs isolated child session and returns reply.
        parent.delegation_depth = 0;
        let ok = execute_delegate_task(
            &parent,
            "anthropic/claude-haiku-5-5",
            "Check status",
            Some("review"),
            false,
            Some("low"),
            "shared",
            60,
            &cancel,
        );
        assert_eq!(ok.output.status, ToolStatus::Done, "{}", ok.for_model);
        assert!(ok.for_model.contains("Target: anthropic/claude-haiku-5-5"), "{}", ok.for_model);
        assert!(ok.for_model.contains("Child report OK"), "{}", ok.for_model);
        assert!(Session::list(&data_dir).unwrap().is_empty(), "delegated session must stay out of main Session::list");
        let child_args = std::fs::read_to_string(&args_log).unwrap();
        assert!(child_args.contains("--permission-mode plan"), "{child_args}");

        crate::claude_cli::shutdown_warm_claude();
        match prev_bin {
            Some(v) => unsafe { std::env::set_var("TASUKE_CLAUDE_BIN", v) },
            None => unsafe { std::env::remove_var("TASUKE_CLAUDE_BIN") },
        }
        match prev_cfg {
            Some(v) => unsafe { std::env::set_var("XDG_CONFIG_HOME", v) },
            None => unsafe { std::env::remove_var("XDG_CONFIG_HOME") },
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}

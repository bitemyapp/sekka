//! Local stdio MCP server bridging Tasuke's unique OS/memory tools into an
//! external wrapper harness (such as Google Antigravity over ACP).
//!
//! Design & privilege boundaries:
//! - Only exposes **Tasuke-unique** tools that external coding CLIs lack:
//!   memory (`remember`, `tag_memory`, `forget`, `recall_memory`, `update_state`,
//!   `memory_query`, `memory_exec`), conversation search (`search_conversations`),
//!   Sekka OS helpers (`system_usage`, `load_skill`), read-only clipboard
//!   (`read_clipboard`, when enabled), and read-only screen sight
//!   (`look_at_screen`, `zoom_screen`, when enabled).
//! - Deliberately excludes shell/file tools (`run_command`, `read_file`,
//!   `write_file`, `edit_file`) so the wrapped CLI uses its own native tools
//!   under its permission mode without duplicate tool names.
//! - Deliberately excludes `run_as_root` and desktop mouse/keyboard input:
//!   those require interactive Tasuke approval/polkit boundaries and must never
//!   be exposed silently over a synchronous MCP tool call.
//! - Reuses [`crate::tools::schemas`], [`crate::tools::parse`],
//!   [`crate::tools::approval`], and [`crate::tools::execute`] directly so all
//!   `ToolsConfig.generic.*` toggles, `act`, `clipboard`, and `screen_vision`
//!   gates stay single-sourced.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};

use crate::desktop::Desktop;
use crate::event::{Approval, ToolStatus};
use crate::options::Options;
use crate::tools;

/// MCP protocol version advertised by Tasuke's local bridge.
pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// The exact allowlist of Tasuke-unique tools bridged over local stdio MCP.
///
/// Never includes `run_command`, `run_as_root`, file read/write/edit tools, or
/// desktop input actions.
pub const BRIDGED_TOOL_NAMES: &[&str] = &[
    "system_usage",
    "load_skill",
    "search_conversations",
    "remember",
    "tag_memory",
    "forget",
    "recall_memory",
    "update_state",
    "memory_query",
    "memory_exec",
    "read_clipboard",
    "look_at_screen",
    "zoom_screen",
    "list_machines",
    "machine_telemetry",
    "machine_run",
    "machine_read_file",
    "machine_write_file",
    "machine_edit_file",
    "machine_dispatch",
    "machine_session",
    "list_agents",
    "delegate_task",
    "pr_failed_logs",
    "link_pull_request",
    "link_issue",
];

/// Locate the `tasuke` CLI executable used to run `tasuke mcp-serve`.
///
/// Checks `$TASUKE_MCP_BIN` (explicit override / tests), then a sibling
/// `tasuke` binary beside `current_exe()`, then `$PATH`.
pub fn find_tasuke_binary() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("TASUKE_MCP_BIN").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("tasuke");
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join("tasuke");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn mcp_serve_command_and_args(options: &Options) -> Option<(PathBuf, Vec<String>)> {
    if bridged_mcp_tools(options).is_empty() {
        return None;
    }
    let bin = find_tasuke_binary()?;
    let mut args = vec![
        "mcp-serve".to_owned(),
        "--data-dir".to_owned(),
        options.data_dir.path().display().to_string(),
    ];
    if options.act {
        args.push("--act".to_owned());
    } else {
        args.push("--read-only".to_owned());
    }
    let perm_mode = match options.effective_permission_mode() {
        tasuke_models::PermissionMode::Manual => "manual",
        tasuke_models::PermissionMode::Auto => "auto",
        tasuke_models::PermissionMode::Bypass => "bypass",
    };
    args.push("--permission-mode".to_owned());
    args.push(perm_mode.to_owned());
    if options.fleet.is_some() && options.tools.generic.machines {
        args.push("--fleet".to_owned());
    }
    if options.clipboard {
        args.push("--clipboard".to_owned());
    }
    if options.screen_vision && options.vision {
        args.push("--screen-vision".to_owned());
    }
    if let Some(proj) = options.project.as_deref()
        && !proj.trim().is_empty()
    {
        args.push("--project".to_owned());
        args.push(proj.to_owned());
    }
    if let Some(sess) = options.session.as_ref() {
        args.push("--session".to_owned());
        args.push(sess.as_str().to_owned());
    }
    if let Some(cwd) = options.working_dir.as_ref() {
        args.push("--working-dir".to_owned());
        args.push(cwd.display().to_string());
    }
    if options.delegation_depth > 0 {
        args.push("--delegation-depth".to_owned());
        args.push(options.delegation_depth.to_string());
    }
    Some((bin, args))
}

/// Build the ACP `session/new.mcpServers` entry for Tasuke's local stdio MCP
/// bridge, returning `None` if no bridged tools are enabled or `tasuke` isn't
/// installed.
pub fn acp_mcp_server_entry(options: &Options) -> Option<Value> {
    let (bin, args) = mcp_serve_command_and_args(options)?;
    Some(json!({
        "name": "tasuke",
        "command": bin.display().to_string(),
        "args": args,
        "env": [],
    }))
}

/// Build the `--mcp-config` JSON string for `claude -p --strict-mcp-config`.
///
/// Always returns a valid JSON object: includes `mcpServers.tasuke` when
/// bridged tools are enabled and `tasuke` is installed, or an empty
/// `{"mcpServers":{}}` so external `claude.ai` connectors are excluded.
pub fn claude_mcp_config_json(options: &Options) -> (String, bool) {
    match mcp_serve_command_and_args(options) {
        Some((bin, args)) => (
            json!({
                "mcpServers": {
                    "tasuke": {
                        "command": bin.display().to_string(),
                        "args": args,
                    }
                }
            })
            .to_string(),
            true,
        ),
        None => (r#"{"mcpServers":{}}"#.to_owned(), false),
    }
}

/// Convert Tasuke's enabled bridged tool schemas into MCP `tools/list` entries.
pub fn bridged_mcp_tools(options: &Options) -> Vec<Value> {
    let raw = tools::schemas(options, (1440, 900));
    raw.into_iter()
        .filter_map(|schema| {
            let func = schema.get("function")?;
            let name = func.get("name")?.as_str()?;
            if !BRIDGED_TOOL_NAMES.contains(&name) {
                return None;
            }
            if name == "memory_exec" && !options.act {
                return None;
            }
            let description = func.get("description").and_then(Value::as_str).unwrap_or("");
            let input_schema = func
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            Some(json!({
                "name": name,
                "description": description,
                "inputSchema": input_schema,
            }))
        })
        .collect()
}

/// Serve MCP JSON-RPC 2.0 over stdin/stdout until EOF.
pub fn serve_stdio(options: Options) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve_reader_writer(options, stdin.lock(), stdout.lock())
}

/// Serve MCP JSON-RPC 2.0 over arbitrary `BufRead` / `Write` streams (used by
/// [`serve_stdio`] and unit tests).
pub fn serve_reader_writer<R: BufRead, W: Write>(options: Options, reader: R, mut writer: W) -> io::Result<()> {
    let cancel = AtomicBool::new(false);
    let shots_dir = options.data_dir.path().join("mcp-shots");
    let mut desktop = Desktop::new(&options, &cancel, shots_dir);

    for line in reader.lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                write_json(
                    &mut writer,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": { "code": -32700, "message": format!("parse error: {e}") },
                    }),
                )?;
                continue;
            }
        };
        if let Some(reply) = handle_message(&msg, &options, &mut desktop, &cancel) {
            write_json(&mut writer, &reply)?;
        }
    }
    Ok(())
}

fn write_json<W: Write>(writer: &mut W, value: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, value).map_err(io::Error::other)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn handle_message(msg: &Value, options: &Options, desktop: &mut Desktop<'_>, cancel: &AtomicBool) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    match method {
        "initialize" => {
            let req_id = id?;
            let protocol = msg
                .pointer("/params/protocolVersion")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(MCP_PROTOCOL_VERSION);
            Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "protocolVersion": protocol,
                    "capabilities": {
                        "tools": { "listChanged": false },
                    },
                    "serverInfo": {
                        "name": "tasuke",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                },
            }))
        }
        "notifications/initialized" | "notifications/cancelled" => None,
        "ping" => Some(json!({
            "jsonrpc": "2.0",
            "id": id?,
            "result": {},
        })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id?,
            "result": {
                "tools": bridged_mcp_tools(options),
            },
        })),
        "tools/call" => {
            let req_id = id?;
            let params = msg.get("params").unwrap_or(&Value::Null);
            let result = execute_mcp_tool_call(params, options, desktop, cancel);
            Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": result,
            }))
        }
        _ => id.map(|req_id| {
            json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {method}"),
                },
            })
        }),
    }
}

fn execute_mcp_tool_call(params: &Value, options: &Options, desktop: &mut Desktop<'_>, cancel: &AtomicBool) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    if !BRIDGED_TOOL_NAMES.contains(&name) {
        return mcp_error(format!("Tool {name:?} is not exposed by Tasuke's local MCP bridge."));
    }
    let offered: Vec<String> = bridged_mcp_tools(options)
        .into_iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect();
    if !offered.iter().any(|n| n == name) {
        return mcp_error(format!("Tool {name:?} is disabled for this conversation."));
    }
    let args_val = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let args_str = serde_json::to_string(&args_val).unwrap_or_else(|_| "{}".into());

    let call = tools::parse(name, &args_str, &offered, desktop);
    if let crate::event::ToolCall::Invalid { error, .. } = &call {
        return mcp_error(format!("Invalid arguments for {name}: {error}"));
    }
    match tools::approval(&call, options, false) {
        Approval::None => {}
        Approval::Refused { reason } => return mcp_error(reason),
        // Wrapped CLIs (Claude Code / Antigravity ACP) already gate non-read-only MCP calls
        // like `delegate_task` through their host permission prompts (`can_use_tool` /
        // `session/request_permission` -> Tasuke approval cards) before calling mcp-serve.
        Approval::Ask { .. } if matches!(call, crate::event::ToolCall::DelegateTask { .. }) => {}
        Approval::Ask { reason } | Approval::AskRoot { reason } => {
            return mcp_error(format!("Blocked by Tasuke policy over MCP (requires interactive approval): {reason}"));
        }
    }

    // `approved_destructive = false`: destructive memory SQL (e.g. DROP TABLE) stays guarded.
    let outcome = tools::execute(&call, options, desktop, cancel, false);
    let mut content = vec![json!({
        "type": "text",
        "text": outcome.for_model,
    })];
    if let Some(img_path) = outcome.image
        && let Ok(bytes) = std::fs::read(&img_path)
    {
        let mime = if img_path.extension().and_then(|e| e.to_str()) == Some("png") {
            "image/png"
        } else {
            "image/jpeg"
        };
        content.push(json!({
            "type": "image",
            "data": crate::llm::base64(&bytes),
            "mimeType": mime,
        }));
    }
    let is_error = !matches!(outcome.output.status, ToolStatus::Done);
    json!({
        "content": content,
        "isError": is_error,
    })
}

fn mcp_error(msg: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": msg.into() }],
        "isError": true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    use crate::options::DataDir;

    fn run_rpc(options: Options, requests: &[Value]) -> Vec<Value> {
        let mut input = String::new();
        for r in requests {
            input.push_str(&r.to_string());
            input.push('\n');
        }
        let mut output = Vec::new();
        serve_reader_writer(options, Cursor::new(input), &mut output).unwrap();
        String::from_utf8(output)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn tools_list_exposes_tasuke_unique_tools_and_excludes_shell_and_root() {
        let mut opts = Options::new("", "default");
        opts.act = true;
        opts.clipboard = false;
        opts.screen_vision = false;
        opts.desktop_control = true;

        let listed: Vec<String> = bridged_mcp_tools(&opts)
            .into_iter()
            .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_owned))
            .collect();

        assert!(listed.contains(&"system_usage".to_owned()), "{listed:?}");
        assert!(listed.contains(&"remember".to_owned()), "{listed:?}");
        assert!(listed.contains(&"recall_memory".to_owned()), "{listed:?}");
        assert!(listed.contains(&"memory_query".to_owned()), "{listed:?}");
        assert!(listed.contains(&"search_conversations".to_owned()), "{listed:?}");

        // Must NEVER duplicate shell/file tools or expose root / desktop input over MCP.
        for forbidden in ["run_command", "run_as_root", "read_file", "write_file", "edit_file", "click", "type_text"] {
            assert!(!listed.contains(&forbidden.to_owned()), "forbidden tool {forbidden} leaked: {listed:?}");
        }
        // Disabled per-turn tools must not appear until turned on.
        assert!(!listed.contains(&"read_clipboard".to_owned()));
        assert!(!listed.contains(&"look_at_screen".to_owned()));
    }

    #[test]
    fn mcp_stdio_round_trips_initialize_memory_and_enforces_act_boundary() {
        let root = std::env::temp_dir().join(format!("tasuke-mcp-bridge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let mut opts = Options::new("", "default");
        opts.data_dir = DataDir::new(root.join("data"));
        opts.act = true;

        let replies = run_rpc(
            opts.clone(),
            &[
                json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}}),
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
                json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
                json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": {
                        "name": "remember",
                        "arguments": { "text": "Prefers Sekka night theme" }
                    }
                }),
                json!({
                    "jsonrpc": "2.0",
                    "id": 4,
                    "method": "tools/call",
                    "params": {
                        "name": "recall_memory",
                        "arguments": { "query": "night theme" }
                    }
                }),
                json!({
                    "jsonrpc": "2.0",
                    "id": 5,
                    "method": "tools/call",
                    "params": {
                        "name": "run_as_root",
                        "arguments": { "command": "id", "purpose": "test" }
                    }
                }),
            ],
        );

        assert_eq!(replies.len(), 5, "notification must produce no reply: {replies:?}");
        assert_eq!(replies[0].pointer("/result/serverInfo/name").and_then(Value::as_str), Some("tasuke"));
        assert!(replies[1].pointer("/result/tools").and_then(Value::as_array).is_some_and(|a| !a.is_empty()));
        assert_eq!(replies[2].pointer("/result/isError").and_then(Value::as_bool), Some(false));
        let recalled = replies[3].pointer("/result/content/0/text").and_then(Value::as_str).unwrap_or("");
        assert!(recalled.contains("Prefers Sekka night theme"), "expected recalled note: {recalled}");
        assert_eq!(replies[4].pointer("/result/isError").and_then(Value::as_bool), Some(true));

        // Verify read-only mode blocks `memory_exec` cleanly.
        opts.act = false;
        let ro_replies = run_rpc(
            opts,
            &[json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": {
                    "name": "memory_exec",
                    "arguments": { "sql": "CREATE TABLE t (x TEXT)", "purpose": "test" }
                }
            })],
        );
        assert_eq!(ro_replies[0].pointer("/result/isError").and_then(Value::as_bool), Some(true));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[derive(Debug)]
    struct MockFleet {
        calls: std::sync::Mutex<Vec<String>>,
    }

    impl crate::fleet_bridge::FleetBridge for MockFleet {
        fn list_machines(&self) -> Result<Vec<crate::fleet_bridge::FleetMachineSummary>, String> {
            self.calls.lock().unwrap().push("list_machines".into());
            Ok(vec![crate::fleet_bridge::FleetMachineSummary {
                name: "mini8600".into(),
                dns_name: None,
                address: "100.64.0.3:8739".into(),
                online: true,
                reachable: true,
                has_model: false,
                remote_tools: true,
                model: None,
                hardware: Some("16 GB RAM".into()),
                projects: Vec::new(),
                shared_models_port: None,
                shared_models: Vec::new(),
                active_turns: 0,
                error: None,
            }])
        }

        fn run_tool(
            &self,
            machine: &str,
            tool: &str,
            arguments: Value,
            act: bool,
            permission_mode: tasuke_models::PermissionMode,
            _project: Option<&str>,
        ) -> Result<crate::fleet_bridge::FleetToolOutcome, String> {
            self.calls.lock().unwrap().push(format!("run_tool:{machine}:{tool}"));
            let cmd = arguments.get("command").and_then(Value::as_str).unwrap_or("");
            let call = crate::event::ToolCall::RunCommand {
                command: cmd.to_owned(),
                purpose: "test".into(),
                timeout_seconds: 60,
            };
            if cmd.starts_with("touch") {
                if act && permission_mode != tasuke_models::PermissionMode::Manual {
                    Ok(crate::fleet_bridge::FleetToolOutcome::Completed {
                        call,
                        output: crate::event::ToolOutput::done("touched"),
                    })
                } else {
                    Ok(crate::fleet_bridge::FleetToolOutcome::NeedsApproval {
                        approval_id: "rt_mock_1".into(),
                        call,
                        reason: "It may change something.".into(),
                    })
                }
            } else {
                Ok(crate::fleet_bridge::FleetToolOutcome::Completed {
                    call,
                    output: crate::event::ToolOutput::done("up 10 days"),
                })
            }
        }

        fn approve_tool(
            &self,
            machine: &str,
            approval_id: &str,
            decision: crate::event::Decision,
        ) -> Result<crate::event::ToolOutput, String> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("approve_tool:{machine}:{approval_id}:{decision:?}"));
            Ok(crate::event::ToolOutput::with_status(
                crate::event::ToolStatus::Denied,
                "denied",
            ))
        }

        fn dispatch_turn(
            &self,
            machine: &str,
            request: &str,
            _opts: &crate::fleet_bridge::FleetDispatchOptions,
            _cancel: &AtomicBool,
        ) -> Result<crate::fleet_bridge::FleetDispatchResult, String> {
            self.calls.lock().unwrap().push(format!("dispatch_turn:{machine}:{request}"));
            Ok(crate::fleet_bridge::FleetDispatchResult {
                machine: machine.into(),
                session_id: crate::ids::SessionId::parse("sess-1").unwrap(),
                turn_id: 1,
                status: "answered".into(),
                summary: "Build passed.".into(),
            })
        }

        fn list_sessions(&self, _machine: &str) -> Result<Vec<crate::fleet_bridge::FleetSessionSummary>, String> {
            Ok(Vec::new())
        }

        fn read_session(
            &self,
            machine: &str,
            session_id: &crate::ids::SessionId,
        ) -> Result<crate::fleet_bridge::FleetSessionDetail, String> {
            Ok(crate::fleet_bridge::FleetSessionDetail {
                machine: machine.into(),
                session_id: session_id.clone(),
                running: false,
                transcript_summary: "empty".into(),
            })
        }
    }

    #[test]
    fn mcp_bridge_exposes_fleet_tools_only_with_fleet_and_guards_interactive_mutations() {
        let mut no_fleet = Options::new("", "default");
        no_fleet.act = true;
        let listed_without: Vec<String> = bridged_mcp_tools(&no_fleet)
            .into_iter()
            .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_owned))
            .collect();
        assert!(!listed_without.contains(&"list_machines".to_owned()), "{listed_without:?}");
        assert!(!listed_without.contains(&"machine_run".to_owned()), "{listed_without:?}");

        let fleet = std::sync::Arc::new(MockFleet { calls: std::sync::Mutex::new(Vec::new()) });
        let mut opts = Options::new("", "default");
        opts.act = true;
        opts.set_permission_mode(tasuke_models::PermissionMode::Manual);
        opts.fleet = Some(fleet.clone());

        let listed_with: Vec<String> = bridged_mcp_tools(&opts)
            .into_iter()
            .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_owned))
            .collect();
        for expected in [
            "list_machines",
            "machine_run",
            "machine_read_file",
            "machine_write_file",
            "machine_edit_file",
            "machine_dispatch",
            "machine_session",
        ] {
            assert!(listed_with.contains(&expected.to_owned()), "missing {expected}: {listed_with:?}");
        }

        let replies = run_rpc(
            opts.clone(),
            &[
                json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "list_machines", "arguments": {}}}),
                json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "machine_run", "arguments": {"machine": "mini8600", "command": "uptime", "purpose": "check"}}}),
                json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "machine_dispatch", "arguments": {"machine": "sekka-5090", "request": "run tests", "act": false}}}),
                json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "machine_run", "arguments": {"machine": "mini8600", "command": "touch /tmp/x", "purpose": "mutate"}}}),
            ],
        );

        assert_eq!(replies[0].pointer("/result/isError").and_then(Value::as_bool), Some(false));
        assert!(replies[0].pointer("/result/content/0/text").and_then(Value::as_str).unwrap().contains("mini8600"));
        assert_eq!(replies[1].pointer("/result/isError").and_then(Value::as_bool), Some(false));
        assert!(replies[1].pointer("/result/content/0/text").and_then(Value::as_str).unwrap().contains("up 10 days"));
        assert_eq!(replies[2].pointer("/result/isError").and_then(Value::as_bool), Some(false));
        assert!(replies[2].pointer("/result/content/0/text").and_then(Value::as_str).unwrap().contains("Build passed."));
        assert_eq!(replies[3].pointer("/result/isError").and_then(Value::as_bool), Some(true));
        let blocked_txt = replies[3].pointer("/result/content/0/text").and_then(Value::as_str).unwrap();
        assert!(blocked_txt.contains("requires interactive approval"), "{blocked_txt}");

        let recorded = fleet.calls.lock().unwrap().clone();
        assert!(
            recorded.iter().any(|c| c.starts_with("approve_tool:mini8600:rt_mock_1:Deny")),
            "expected cleanup Deny for pending token: {recorded:?}"
        );

        // Under Auto + Act, state-changing remote tool completes over MCP.
        opts.set_permission_mode(tasuke_models::PermissionMode::Auto);
        let auto_replies = run_rpc(
            opts,
            &[json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "machine_run", "arguments": {"machine": "mini8600", "command": "touch /tmp/x", "purpose": "mutate"}}})],
        );
        assert_eq!(auto_replies[0].pointer("/result/isError").and_then(Value::as_bool), Some(false));
        assert!(auto_replies[0].pointer("/result/content/0/text").and_then(Value::as_str).unwrap().contains("touched"));
    }

    #[test]
    fn claude_mcp_config_json_exposes_tasuke_or_empty_strict_object() {
        let root = std::env::temp_dir().join(format!("tasuke-claude-mcp-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let fake_bin = root.join("tasuke");
        std::fs::write(&fake_bin, "#!/bin/sh\nexit 0\n").unwrap();
        // SAFETY: tests run under a single-process test binary; restore below.
        let prev = std::env::var_os("TASUKE_MCP_BIN");
        unsafe { std::env::set_var("TASUKE_MCP_BIN", &fake_bin) };

        let mut opts = Options::new("", "claude-sonnet-5-5");
        opts.data_dir = crate::options::DataDir::new(&root);
        let (cfg_str, active) = claude_mcp_config_json(&opts);
        assert!(active);
        let v: Value = serde_json::from_str(&cfg_str).unwrap();
        assert_eq!(v["mcpServers"]["tasuke"]["command"], fake_bin.display().to_string());
        assert_eq!(v["mcpServers"]["tasuke"]["args"][0], "mcp-serve");

        // Disable all bridged tools: returns strict empty mcpServers object.
        opts.tools.generic.system_usage = false;
        opts.tools.generic.load_skill = false;
        opts.tools.generic.search_conversations = false;
        opts.tools.generic.memory_notes = false;
        opts.tools.generic.memory_sql = false;
        opts.tools.generic.clipboard = false;
        opts.tools.generic.screen_vision = false;
        opts.tools.generic.machines = false;
        opts.tools.generic.subagents = false;
        let (empty_str, empty_active) = claude_mcp_config_json(&opts);
        assert!(!empty_active);
        let ev: Value = serde_json::from_str(&empty_str).unwrap();
        assert_eq!(ev, json!({"mcpServers": {}}));

        // Re-enable subagents alone, then verify delegation_depth >= max_delegation_depth hides them.
        opts.tools.generic.subagents = true;
        assert!(!bridged_mcp_tools(&opts).is_empty());
        opts.delegation_depth = 1;
        assert!(bridged_mcp_tools(&opts).is_empty());

        match prev {
            Some(p) => unsafe { std::env::set_var("TASUKE_MCP_BIN", p) },
            None => unsafe { std::env::remove_var("TASUKE_MCP_BIN") },
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}

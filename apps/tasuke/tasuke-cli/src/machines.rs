//! `tasuke machines`: discover peer Sekka machines across the tailnet or
//! `[remote.machines]`, inspect their capabilities, and run sandboxed remote
//! commands without requiring a model configured on the target.

use std::io::{BufRead, IsTerminal, Write};

use serde_json::json;
use tasuke_agent::{Decision, ToolCall, ToolOutput, ToolStatus};
use tasuke_daemon::remote::RemoteSettings;
use tasuke_daemon::{DaemonClient, DaemonStatus, Fleet, MachineInfo, RemoteToolResult};
use tasuke_models::{Paths, PermissionMode};

use crate::table::Table;

const USAGE: &str = "\
usage: tasuke machines COMMAND [options]

  list [--json]                   discover peer machines and probe status
  add NAME ADDRESS                add or update a peer in [remote.machines]
  remove NAME                     remove a peer from [remote.machines]
  status HOST [--json]            show one machine's daemon status and capabilities
  models [HOST] [--json]          list local models shared across the fleet
  share-models [on|off|status] [--port PORT]
                                  opt in/out of sharing this machine's local models
  run HOST [options] COMMAND...   run a command on a peer machine's daemon

run options:
  --act                           allow state-changing commands (prompts for approval)
  --auto                          allow non-refused commands without prompting (implies --act)
  --yes                           approve an interactive prompt non-interactively
  --project ID                    run in that project's directory on the target
  --json                          print the final RemoteToolResult as JSON";

pub fn run(args: &[String]) -> i32 {
    let sub = args.first().map(String::as_str).unwrap_or("list");
    let rest = if args.is_empty() { &[] } else { &args[1..] };
    match sub {
        "-h" | "--help" => {
            println!("{USAGE}");
            0
        }
        "list" | "ls" => cmd_list(rest),
        "add" => cmd_add(rest),
        "remove" | "rm" => cmd_remove(rest),
        "status" => cmd_status(rest),
        "models" => cmd_models(rest),
        "share-models" => cmd_share_models(rest),
        "run" => cmd_run(rest),
        other if other.starts_with('-') => cmd_list(args),
        other => {
            eprintln!("tasuke machines: unknown subcommand {other:?}\n{USAGE}");
            2
        }
    }
}

fn cmd_add(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return 0;
    }
    if args.len() != 2 {
        eprintln!("usage: tasuke machines add NAME ADDRESS");
        return 2;
    }
    let paths = Paths::from_env();
    match RemoteSettings::upsert_machine(&paths, &args[0], &args[1], None) {
        Ok(after) => {
            let name = args[0].trim();
            let addr = after.machines.get(name).map(String::as_str).unwrap_or(args[1].trim());
            println!("Saved machine {name} ({addr}) in {}.", paths.config_file().display());
            0
        }
        Err(e) => {
            eprintln!("tasuke machines add: {e}");
            1
        }
    }
}

fn cmd_remove(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return 0;
    }
    if args.len() != 1 {
        eprintln!("usage: tasuke machines remove NAME");
        return 2;
    }
    let paths = Paths::from_env();
    match RemoteSettings::remove_machine(&paths, &args[0]) {
        Ok((_, true)) => {
            println!("Removed machine {} from {}.", args[0].trim(), paths.config_file().display());
            0
        }
        Ok((_, false)) => {
            eprintln!("tasuke machines remove: no configured machine named {:?}", args[0].trim());
            1
        }
        Err(e) => {
            eprintln!("tasuke machines remove: {e}");
            1
        }
    }
}

fn cmd_list(args: &[String]) -> i32 {
    let mut json_out = false;
    for a in args {
        match a.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            "--json" => json_out = true,
            "list" | "ls" => {}
            other => {
                eprintln!("tasuke machines list: unknown option {other:?}");
                return 2;
            }
        }
    }

    let fleet = Fleet::from_paths(&Paths::from_env());
    let machines = match fleet.discover() {
        Ok(m) => m,
        Err(e) => {
            eprintln!("tasuke machines: {e}");
            return 1;
        }
    };

    if json_out {
        match serde_json::to_string_pretty(&machines) {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("tasuke machines: {e}");
                return 1;
            }
        }
        return 0;
    }

    if machines.is_empty() {
        println!(
            "No peer machines discovered. Enable [remote] on peers across your tailnet, or add [remote.machines] in ~/.config/tasuke/config.toml."
        );
        return 0;
    }

    println!("{}", render_machines_table(&machines));
    0
}

fn render_machines_table(machines: &[MachineInfo]) -> String {
    let mut table = Table::default();
    table.row(["MACHINE", "STATE", "MODEL", "SHARED", "HARDWARE", "TURNS"]);
    for m in machines {
        let state = if m.reachable {
            "ready"
        } else if m.online {
            "unreachable"
        } else {
            "offline"
        };
        let model = m
            .status
            .as_ref()
            .map(format_status_model)
            .unwrap_or_else(|| "-".into());
        let shared = m
            .status
            .as_ref()
            .and_then(|s| s.capabilities.as_ref())
            .and_then(format_shared_summary)
            .unwrap_or_else(|| "-".into());
        let hardware = m
            .status
            .as_ref()
            .and_then(|s| s.capabilities.as_ref())
            .and_then(|c| c.hardware.clone())
            .unwrap_or_else(|| "-".into());
        let turns = m
            .status
            .as_ref()
            .map(|s| s.active_turns.to_string())
            .unwrap_or_else(|| "-".into());
        table.row([m.name.as_str(), state, model.as_str(), shared.as_str(), hardware.as_str(), turns.as_str()]);
        if let Some(err) = &m.error {
            table.detail(err.as_str());
        }
    }
    table.render(0)
}

fn format_shared_summary(caps: &tasuke_daemon::NodeCapabilities) -> Option<String> {
    let port = caps.shared_models_port?;
    if caps.shared_models.is_empty() {
        return Some(format!("0 models (:{port})"));
    }
    if caps.shared_models.len() == 1 {
        let m = &caps.shared_models[0];
        return Some(if m.loaded {
            format!("{} (loaded)", m.id)
        } else {
            format!("{} (:{port})", m.id)
        });
    }
    Some(format!("{} models (:{port})", caps.shared_models.len()))
}

fn format_status_model(status: &DaemonStatus) -> String {
    match status.model.as_deref().filter(|m| !m.is_empty()) {
        Some(model) => match status.provider {
            Some(p) => format!("{}/{model}", p.as_str()),
            None => model.to_owned(),
        },
        None => match status.capabilities.as_ref() {
            Some(c) if c.has_model => "configured".into(),
            _ => "none (tools only)".into(),
        },
    }
}

fn cmd_status(args: &[String]) -> i32 {
    let mut host: Option<String> = None;
    let mut json_out = false;
    for a in args {
        match a.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            "--json" => json_out = true,
            other if other.starts_with('-') => {
                eprintln!("tasuke machines status: unknown option {other:?}");
                return 2;
            }
            other => {
                if host.is_some() {
                    eprintln!("tasuke machines status: unexpected argument {other:?}");
                    return 2;
                }
                host = Some(other.to_owned());
            }
        }
    }
    let Some(host) = host else {
        eprintln!("tasuke machines status: HOST is required\n{USAGE}");
        return 2;
    };

    let client = Fleet::from_paths(&Paths::from_env()).resolve(&host);
    let status = match client.status() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("tasuke machines status ({host}): {e}");
            return 1;
        }
    };

    if json_out {
        match serde_json::to_string_pretty(&status) {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("tasuke machines status: {e}");
                return 1;
            }
        }
        return 0;
    }

    println!("Machine:      {}", status.hostname.as_deref().unwrap_or(&host));
    if let Some(addr) = client.machine_addr() {
        println!("Address:      {addr}");
    }
    println!("Model:        {}", format_status_model(&status));
    if let Some(caps) = &status.capabilities {
        println!(
            "Capabilities: remote_tools={} · has_model={}",
            if caps.remote_tools { "yes" } else { "no" },
            if caps.has_model { "yes" } else { "no" },
        );
        if let Some(hw) = &caps.hardware {
            println!("Hardware:     {hw}");
        }
        if !caps.projects.is_empty() {
            println!("Projects:     {}", caps.projects.join(", "));
        }
        if let Some(port) = caps.shared_models_port {
            let summary = if caps.shared_models.is_empty() {
                format!("enabled on :{port} (no downloaded models)")
            } else {
                let ids: Vec<String> = caps
                    .shared_models
                    .iter()
                    .map(|m| if m.loaded { format!("{} (loaded)", m.id) } else { m.id.clone() })
                    .collect();
                format!(":{port} · {}", ids.join(", "))
            };
            println!("Shared models: {summary}");
        }
    }
    println!("Active turns: {}", status.active_turns);
    0
}

fn cmd_models(args: &[String]) -> i32 {
    let mut host: Option<String> = None;
    let mut json_out = false;
    for a in args {
        match a.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            "--json" => json_out = true,
            other if other.starts_with('-') => {
                eprintln!("tasuke machines models: unknown option {other:?}");
                return 2;
            }
            other => {
                if host.is_some() {
                    eprintln!("tasuke machines models: unexpected argument {other:?}");
                    return 2;
                }
                host = Some(other.to_owned());
            }
        }
    }

    let fleet = Fleet::from_paths(&Paths::from_env());
    let machines: Vec<(String, u16, Vec<tasuke_models::SharedModelInfo>)> = match host {
        Some(h) => {
            let status = match fleet.resolve(&h).status() {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("tasuke machines models ({h}): {e}");
                    return 1;
                }
            };
            match status.capabilities.and_then(|c| c.shared_models_port.map(|p| (p, c.shared_models))) {
                Some((port, models)) => vec![(status.hostname.unwrap_or(h), port, models)],
                None => {
                    eprintln!("{h} is not sharing local models. Run `tasuke machines share-models on` on {h}.");
                    return 1;
                }
            }
        }
        None => {
            let discovered = match fleet.discover() {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("tasuke machines models: {e}");
                    return 1;
                }
            };
            discovered
                .into_iter()
                .filter_map(|m| {
                    let caps = m.status?.capabilities?;
                    let port = caps.shared_models_port?;
                    Some((m.name, port, caps.shared_models))
                })
                .collect()
        }
    };

    if json_out {
        let rows: Vec<serde_json::Value> = machines
            .iter()
            .flat_map(|(name, port, models)| {
                models.iter().map(move |sm| {
                    json!({
                        "machine": name,
                        "port": port,
                        "id": sm.id,
                        "name": sm.name,
                        "context": sm.context,
                        "vision": sm.vision,
                        "loaded": sm.loaded,
                    })
                })
            })
            .collect();
        match serde_json::to_string_pretty(&rows) {
            Ok(s) => {
                println!("{s}");
                return 0;
            }
            Err(e) => {
                eprintln!("tasuke machines models: {e}");
                return 1;
            }
        }
    }

    let rendered = render_shared_models_table(&machines);
    if rendered.is_none() {
        println!("No fleet-shared models found. On a GPU machine, run: tasuke machines share-models on");
        return 0;
    }
    println!("{}", rendered.unwrap());
    println!("\nUse one locally: tasuke use <machine>/<id>");
    0
}

fn render_shared_models_table(machines: &[(String, u16, Vec<tasuke_models::SharedModelInfo>)]) -> Option<String> {
    let mut table = Table::default();
    table.row(["MACHINE", "MODEL", "NAME", "STATE", "CONTEXT", "VISION"]);
    let mut any = false;
    for (name, _port, models) in machines {
        for sm in models {
            any = true;
            let state = if sm.loaded { "loaded" } else { "available" };
            let ctx = sm.context.map(|c| c.to_string()).unwrap_or_else(|| "-".into());
            let vision = if sm.vision { "yes" } else { "no" };
            table.row([name.as_str(), sm.id.as_str(), sm.name.as_str(), state, ctx.as_str(), vision]);
        }
    }
    any.then(|| table.render(0))
}

#[derive(Debug, PartialEq, Eq)]
enum ShareModelsAction {
    Status,
    Set(bool),
}

fn parse_share_models(args: &[String]) -> Result<(ShareModelsAction, Option<u16>), String> {
    let mut action: Option<ShareModelsAction> = None;
    let mut port: Option<u16> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "status" => action = Some(ShareModelsAction::Status),
            "on" | "enable" | "true" => action = Some(ShareModelsAction::Set(true)),
            "off" | "disable" | "false" => action = Some(ShareModelsAction::Set(false)),
            "--port" => {
                let raw = it.next().ok_or("--port needs a port number")?;
                let p = raw.parse::<u16>().map_err(|_| format!("invalid port {raw:?}"))?;
                if p == 0 {
                    return Err("port must be between 1 and 65535".into());
                }
                port = Some(p);
            }
            other => return Err(format!("unknown argument {other:?} (expected on, off, status, or --port PORT)")),
        }
    }
    Ok((action.unwrap_or(ShareModelsAction::Status), port))
}

fn cmd_share_models(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return 0;
    }
    let (action, port) = match parse_share_models(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("tasuke machines share-models: {e}");
            return 2;
        }
    };
    let paths = Paths::from_env();
    match action {
        ShareModelsAction::Status => {
            let s = RemoteSettings::load(&paths);
            println!("remote.enabled:       {}", if s.enabled { "yes" } else { "no" });
            println!("remote.share_models:  {}", if s.share_models { "yes" } else { "no" });
            println!("remote.models_port:   {}", s.models_port());
            0
        }
        ShareModelsAction::Set(enabled) => {
            let before = RemoteSettings::load(&paths);
            let enable_remote = enabled && !before.enabled;
            let after = match RemoteSettings::set_share_models(&paths, enabled, enable_remote, port) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("tasuke machines share-models: {e}");
                    return 1;
                }
            };
            let reloaded = DaemonClient::default_user().reload_config().is_ok();
            if enabled {
                println!(
                    "Sharing local models on tailnet port {} (gated by tailscale whois).",
                    after.models_port()
                );
                if enable_remote {
                    println!("Enabled [remote] in config.toml as well.");
                    println!("Restart the daemon so the tailnet listener starts: tasuke daemon restart");
                } else if !reloaded {
                    println!("Start or restart tasuke-daemon to apply: tasuke daemon restart");
                }
            } else {
                println!("Stopped sharing local models with tailnet peers.");
                if !reloaded {
                    println!("Restart tasuke-daemon if running to apply: tasuke daemon restart");
                }
            }
            0
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct RunArgs {
    host: String,
    act: bool,
    auto: bool,
    yes: bool,
    project: Option<String>,
    json: bool,
    command: String,
}

fn parse_run_args(args: &[String]) -> Result<Option<RunArgs>, (i32, String)> {
    let mut host: Option<String> = None;
    let mut act = false;
    let mut auto = false;
    let mut yes = false;
    let mut project: Option<String> = None;
    let mut json_out = false;
    let mut cmd_parts: Vec<String> = Vec::new();
    let mut stop_flags = false;

    let mut it = args.iter();
    while let Some(a) = it.next() {
        if stop_flags {
            cmd_parts.push(a.clone());
            continue;
        }
        if host.is_none() {
            match a.as_str() {
                "-h" | "--help" => return Ok(None),
                other if other.starts_with('-') => {
                    return Err((2, format!("tasuke machines run: expected HOST before option {other:?}")));
                }
                other => host = Some(other.to_owned()),
            }
            continue;
        }
        if !cmd_parts.is_empty() {
            cmd_parts.push(a.clone());
            continue;
        }
        match a.as_str() {
            "-h" | "--help" => return Ok(None),
            "--" => stop_flags = true,
            "--act" => act = true,
            "--auto" => {
                act = true;
                auto = true;
            }
            "--yes" => yes = true,
            "--json" => json_out = true,
            "--project" => {
                let Some(p) = it.next() else {
                    return Err((2, "tasuke machines run: --project needs an id".into()));
                };
                project = Some(p.clone());
            }
            other => cmd_parts.push(other.to_owned()),
        }
    }

    let Some(host) = host else {
        return Err((2, format!("tasuke machines run: HOST and COMMAND are required\n{USAGE}")));
    };
    let command = cmd_parts.join(" ");
    if command.trim().is_empty() {
        return Err((2, format!("tasuke machines run: COMMAND is required\n{USAGE}")));
    }

    Ok(Some(RunArgs { host, act, auto, yes, project, json: json_out, command }))
}

fn cmd_run(args: &[String]) -> i32 {
    let parsed = match parse_run_args(args) {
        Ok(Some(p)) => p,
        Ok(None) => {
            println!("{USAGE}");
            return 0;
        }
        Err((code, msg)) => {
            eprintln!("{msg}");
            return code;
        }
    };

    let client = Fleet::from_paths(&Paths::from_env()).resolve(&parsed.host);
    let perm_mode = Some(if parsed.auto { PermissionMode::Auto } else { PermissionMode::Manual });
    let result = match client.run_tool(
        "run_command",
        json!({"command": parsed.command, "purpose": "Run from tasuke machines run"}),
        Some(parsed.act),
        perm_mode,
        parsed.project,
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("tasuke machines run ({}): {e}", parsed.host);
            return 1;
        }
    };

    let final_result = match result {
        RemoteToolResult::Completed { .. } => result,
        RemoteToolResult::NeedsApproval { approval_id, call, reason } => {
            let decision = if parsed.yes {
                Decision::Allow
            } else if std::io::stdin().is_terminal() && std::io::stderr().is_terminal() {
                ask_remote_tty(&parsed.host, &call, &reason)
            } else {
                eprintln!(
                    "tasuke machines run ({}): needs approval ({reason}); re-run with --yes or --auto to allow.",
                    parsed.host
                );
                Decision::Deny { note: Some("non-interactive without --yes".into()) }
            };
            match client.approve_tool(&approval_id, decision) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("tasuke machines run ({}): {e}", parsed.host);
                    return 1;
                }
            }
        }
    };

    if parsed.json {
        match serde_json::to_string_pretty(&final_result) {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("tasuke machines run: {e}");
                return 1;
            }
        }
    }

    match final_result {
        RemoteToolResult::Completed { output, .. } => {
            if !parsed.json {
                print_tool_output(&output);
            }
            match output.status {
                ToolStatus::Done => output.exit_code.unwrap_or(0),
                _ => 1,
            }
        }
        RemoteToolResult::NeedsApproval { .. } => 1,
    }
}

fn print_tool_output(output: &ToolOutput) {
    match output.status {
        ToolStatus::Done => {
            if !output.text.is_empty() {
                print!("{}", output.text);
                if !output.text.ends_with('\n') {
                    println!();
                }
            }
        }
        _ => {
            eprintln!("{}", output.text);
        }
    }
}

fn ask_remote_tty(host: &str, call: &ToolCall, reason: &str) -> Decision {
    eprintln!();
    match call {
        ToolCall::RunCommand { command, .. } => {
            for line in command.lines() {
                eprintln!("    {line}");
            }
        }
        other => eprintln!("    {}", other.summary()),
    }
    eprintln!("  {reason}");
    eprint!("  Run on {host}? [y/N] ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line).is_err() {
        return Decision::Deny { note: None };
    }
    match line.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Decision::Allow,
        "" | "n" | "no" => Decision::Deny { note: None },
        other => Decision::Deny { note: Some(other.to_owned()) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_machines_run_flags_and_command() {
        let args: Vec<String> = [
            "sekka-5090",
            "--act",
            "--yes",
            "--project",
            "sekka",
            "ls",
            "-la",
            "/tmp",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();

        let parsed = parse_run_args(&args).unwrap().unwrap();
        assert_eq!(
            parsed,
            RunArgs {
                host: "sekka-5090".into(),
                act: true,
                auto: false,
                yes: true,
                project: Some("sekka".into()),
                json: false,
                command: "ls -la /tmp".into(),
            }
        );

        let auto_args: Vec<String> = ["mini8600", "--auto", "--", "systemctl", "--user", "status"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let auto_parsed = parse_run_args(&auto_args).unwrap().unwrap();
        assert!(auto_parsed.act);
        assert!(auto_parsed.auto);
        assert_eq!(auto_parsed.command, "systemctl --user status");
    }

    #[test]
    fn parses_share_models_and_renders_shared_tables() {
        let on = parse_share_models(&["on".into(), "--port".into(), "8740".into()]).unwrap();
        assert_eq!(on, (ShareModelsAction::Set(true), Some(8740)));
        assert_eq!(parse_share_models(&["off".into()]).unwrap(), (ShareModelsAction::Set(false), None));
        assert_eq!(parse_share_models(&[]).unwrap(), (ShareModelsAction::Status, None));
        assert!(parse_share_models(&["--port".into(), "0".into()]).is_err());

        let m = MachineInfo {
            name: "sekka-5090".into(),
            dns_name: None,
            address: "100.85.67.110:8739".into(),
            online: true,
            reachable: true,
            configured: false,
            status: Some(DaemonStatus {
                pid: 1,
                version: tasuke_daemon::PROTOCOL_VERSION,
                socket: "/tmp/s".into(),
                hostname: Some("sekka-5090".into()),
                active_turns: 0,
                subscribers: 0,
                voice_session: None,
                voice_state: tasuke_daemon::VoiceState::Idle,
                voice_trigger: tasuke_daemon::VoiceTrigger::default(),
                wake_active: false,
                tts_backend: None,
                tts_configured: None,
                tts_engines: Vec::new(),
                tts_error: None,
                last_tts_latency_ms: None,
                model: Some("gemma-4-31b".into()),
                provider: None,
                latest_vision: None,
                capabilities: Some(tasuke_daemon::NodeCapabilities {
                    has_model: true,
                    remote_tools: true,
                    hardware: Some("RTX 5090 32 GB".into()),
                    projects: Vec::new(),
                    shared_models_port: Some(8738),
                    shared_models: vec![tasuke_models::SharedModelInfo {
                        id: "gemma-4-31b".into(),
                        name: "Gemma 4 31B".into(),
                        context: Some(32768),
                        vision: true,
                        loaded: true,
                    }],
                }),
                thin_client_turns: true,
            }),
            error: None,
        };
        let table = render_machines_table(&[m]);
        assert!(table.contains("SHARED"), "{table}");
        assert!(table.contains("gemma-4-31b (loaded)"), "{table}");

        let models_tbl = render_shared_models_table(&[(
            "sekka-5090".into(),
            8738,
            vec![tasuke_models::SharedModelInfo {
                id: "gemma-4-31b".into(),
                name: "Gemma 4 31B".into(),
                context: Some(32768),
                vision: true,
                loaded: true,
            }],
        )])
        .unwrap();
        assert!(models_tbl.contains("sekka-5090") && models_tbl.contains("Gemma 4 31B") && models_tbl.contains("loaded"));
    }
}

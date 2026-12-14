//! `tasuke machines`: discover peer Sekka machines across the tailnet or
//! `[remote.machines]`, inspect their capabilities, and run sandboxed remote
//! commands without requiring a model configured on the target.

use std::io::{BufRead, IsTerminal, Write};

use serde_json::json;
use tasuke_agent::{Decision, ToolCall, ToolOutput, ToolStatus};
use tasuke_daemon::{DaemonStatus, Fleet, MachineInfo, RemoteToolResult};
use tasuke_models::{Paths, PermissionMode};

use crate::table::Table;

const USAGE: &str = "\
usage: tasuke machines COMMAND [options]

  list [--json]                   discover peer machines and probe status
  status HOST [--json]            show one machine's daemon status and capabilities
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
        "status" => cmd_status(rest),
        "run" => cmd_run(rest),
        other if other.starts_with('-') => cmd_list(args),
        other => {
            eprintln!("tasuke machines: unknown subcommand {other:?}\n{USAGE}");
            2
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
    table.row(["MACHINE", "STATE", "MODEL", "HARDWARE", "TURNS"]);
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
        table.row([m.name.as_str(), state, model.as_str(), hardware.as_str(), turns.as_str()]);
        if let Some(err) = &m.error {
            table.detail(err.as_str());
        }
    }
    table.render(0)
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
    }
    println!("Active turns: {}", status.active_turns);
    0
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
}

//! `tasuke mcp-serve`: local stdio MCP server exposing Tasuke-unique tools
//! (memory, Sekka skills, conversation search, system usage, and enabled
//! read-only screen/clipboard helpers) to an external wrapper harness such as
//! Antigravity over ACP.

use std::path::PathBuf;

use tasuke_agent::{DataDir, Options, SessionId};
use tasuke_models::{Paths, PermissionMode};

const USAGE: &str = "\
usage: tasuke mcp-serve [options]

  --data-dir PATH           Tasuke data directory (default: user XDG data dir)
  --project ID              Active project slug for memory scoping
  --session ID              Active session ID for conversation search / memory
  --act                     Allow non-destructive memory SQL writes and remote tools
  --read-only               Read-only mode (Act off)
  --permission-mode MODE    manual|auto|bypass (for bridged fleet tools)
  --fleet                   Enable multi-machine fleet tools over MCP
  --clipboard               Enable read-only clipboard tool
  --screen-vision           Enable read-only screen sight tools
  --working-dir PATH        Working directory inherited by delegated subtasks
  --delegation-depth N      Current delegation depth (blocks recursive subagents when >= 1)";

pub fn run(args: &[String]) -> i32 {
    let mut opts = Options::from_config();
    opts.vision = false;
    opts.screen_vision = false;
    opts.clipboard = false;
    opts.desktop_control = false;
    let mut enable_fleet = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            "--data-dir" => {
                let Some(p) = args.get(i + 1) else {
                    eprintln!("tasuke mcp-serve: --data-dir needs a path");
                    return 2;
                };
                opts.data_dir = DataDir::new(PathBuf::from(p));
                i += 2;
            }
            "--project" => {
                let Some(p) = args.get(i + 1) else {
                    eprintln!("tasuke mcp-serve: --project needs an id");
                    return 2;
                };
                opts.project = Some(p.clone());
                i += 2;
            }
            "--session" => {
                let Some(s) = args.get(i + 1) else {
                    eprintln!("tasuke mcp-serve: --session needs an id");
                    return 2;
                };
                let Some(parsed) = SessionId::parse(s) else {
                    eprintln!("tasuke mcp-serve: invalid session id {s:?}");
                    return 2;
                };
                opts.session = Some(parsed);
                i += 2;
            }
            "--act" => {
                opts.act = true;
                i += 1;
            }
            "--read-only" => {
                opts.act = false;
                i += 1;
            }
            "--permission-mode" => {
                let Some(m) = args.get(i + 1) else {
                    eprintln!("tasuke mcp-serve: --permission-mode needs manual|auto|bypass");
                    return 2;
                };
                match m.trim().to_ascii_lowercase().as_str() {
                    "manual" => opts.set_permission_mode(PermissionMode::Manual),
                    "auto" => opts.set_permission_mode(PermissionMode::Auto),
                    "bypass" => opts.set_permission_mode(PermissionMode::Bypass),
                    other => {
                        eprintln!("tasuke mcp-serve: invalid permission mode {other:?}");
                        return 2;
                    }
                }
                i += 2;
            }
            "--fleet" => {
                enable_fleet = true;
                i += 1;
            }
            "--clipboard" => {
                opts.clipboard = true;
                i += 1;
            }
            "--screen-vision" => {
                opts.screen_vision = true;
                opts.vision = true;
                i += 1;
            }
            "--working-dir" => {
                let Some(p) = args.get(i + 1) else {
                    eprintln!("tasuke mcp-serve: --working-dir needs a path");
                    return 2;
                };
                opts.working_dir = Some(PathBuf::from(p));
                i += 2;
            }
            "--delegation-depth" => {
                let Some(raw) = args.get(i + 1) else {
                    eprintln!("tasuke mcp-serve: --delegation-depth needs an integer");
                    return 2;
                };
                let Ok(depth) = raw.parse::<u8>() else {
                    eprintln!("tasuke mcp-serve: invalid delegation depth {raw:?}");
                    return 2;
                };
                opts.delegation_depth = depth;
                i += 2;
            }
            other => {
                eprintln!("tasuke mcp-serve: unknown option {other:?}");
                return 2;
            }
        }
    }

    if enable_fleet {
        opts.fleet = Some(std::sync::Arc::new(tasuke_daemon::DaemonFleetBridge::from_paths(
            &Paths::from_env(),
        )));
    }

    match tasuke_agent::mcp_bridge::serve_stdio(opts) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("tasuke mcp-serve: {e}");
            1
        }
    }
}

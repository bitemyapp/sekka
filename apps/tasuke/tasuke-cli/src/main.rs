// SPDX-License-Identifier: MIT OR Apache-2.0
//! `tasuke`: the assistant's headless interface. See apps/tasuke/DESIGN.md
//! ("CLI").
//!
//! Subcommands live in their own modules: models.rs (hardware, recommend,
//! models, download, remove, use, server), ask.rs (ask) and checkup.rs
//! (checkup).

use std::process::ExitCode;

mod accounts;
mod args;
mod ask;
mod bench;
mod checkup;
mod daemon;
mod import_cmd;
mod machines;
mod mcp_serve;
mod memory;
mod models;
mod projects;
mod table;
mod tools_cmd;
mod usage_cmd;

const USAGE: &str = "\
usage: tasuke COMMAND [options]

  hardware [--json]                    what this machine has for running models
  recommend [--role ROLE] [--json]     the models to use here, best first
                                       (ROLE: assistant, desktop or fast)
  models [--json]                      the catalog, with fit and download state
  download ID                          download a model (progress on stderr)
  remove ID                            delete a downloaded model
  use ID | HOST/ID [--host HOST]       make it Tasuke's model (local or on a peer GPU)
  use anthropic/ID | openai/ID | google/ID
                                       use a cloud model through your own account
  account [list] [--json]              the Claude, OpenAI and Google accounts connected
  account login anthropic|openai|google [--new|--reauth]
                                       sign in with Claude Code CLI, ChatGPT (OAuth), or Google Antigravity (ACP)
  account add anthropic|openai         connect one: paste an API key, checked and
                                       kept in the desktop's keyring
  account remove anthropic|openai|google [--subscription|--key]
                                       disconnect an account (or only ChatGPT / API key)
  bench [ID|anthropic/ID|openai/ID|google/ID] [--json]
                                       time a model here (default: Tasuke's own)
  server start [--foreground]          start the model server (the user unit
                                       tasuke-llm.service, or here and now)
  server stop                          stop it
  server status [--json]               whether it runs, and what it serves
  server exec                          become the model server (the unit runs this)
  daemon start|stop|restart|run|status|watch
                                       manage or inspect the background agent daemon
  machines [list|status|models|share-models|run]
                                       discover peers, share local models, and run remote tools
  mcp-serve [options]                  serve Tasuke-unique tools over stdio MCP for wrapper harnesses
  sessions [list] [--json]             list saved conversations (with IDs and projects)
  hud [open|close|status]              open, close, or check the click-through Jarvis HUD
  voice start|stop|toggle|interrupt|speak|chime|session|config|engines|status
                                       control hands-free Jarvis voice capture, config, and TTS
  memory [list|search|add|tag|forget|state|tables|sql|snapshots|restore|history]
                                       inspect, query, snapshot, or tag memory
  project [list|add|set|add-path|remove-path|remove|attach|detach]
                                       manage workspace projects and session repo context
  import <t3code|claude|codex|antigravity> [options]
                                       import projects and conversations read-only (or `import sources`)
  tools [list|auto-approve|enable|disable|openai|anthropic|mcp|reset]
                                       configure automatic command approval and generic/cloud tools
  usage [--range 24h|7d|30d|90d|all] [--machine HOST] [--json]
                                       show token usage and API-equivalent cost estimates
  limits [--refresh] [--machine HOST] [--json]
                                       show provider rate limits (optionally probe Antigravity/Codex CLIs)
  vision preflight|capture             test low-latency read-only screen capture
  ask [--act] [--desktop] [--screen-vision] [--voice|--tts] [--daemon]
      [--approve never|ask|all] [--base-url URL --model NAME] \"request\"
                                       ask Tasuke from the terminal
  checkup [--notify]                   look over the system's health, changing nothing
";

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, rest)) = argv.split_first() else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    let code = match command.as_str() {
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            0
        }
        "ask" => ask::run(rest),
        "checkup" => checkup::run(rest),
        "daemon" => daemon::run_daemon(rest),
        "machines" | "machine" => machines::run(rest),
        "mcp-serve" => mcp_serve::run(rest),
        "sessions" | "session" => daemon::run_sessions(rest),
        "hud" => daemon::run_hud(rest),
        "voice" => daemon::run_voice(rest),
        "memory" => memory::run(rest),
        "project" | "projects" => projects::run(rest),
        "import" => import_cmd::run(rest),
        "tools" | "tool" => tools_cmd::run(rest),
        "usage" => usage_cmd::run_usage(rest),
        "limits" | "limit" => usage_cmd::run_limits(rest),
        "vision" => daemon::run_vision(rest),
        "hardware" | "recommend" | "models" | "download" | "remove" | "use" | "server" | "account" | "bench" => {
            let result = match command.as_str() {
                "account" => accounts::run(rest.to_vec()),
                "bench" => bench::run(rest.to_vec()),
                _ => models::run(command, rest.to_vec()),
            };
            match result {
                Ok(()) => 0,
                Err(models::Failure::Usage(e)) => {
                    eprintln!("tasuke {command}: {e}");
                    eprint!("{USAGE}");
                    2
                }
                Err(models::Failure::Failed(e)) => {
                    eprintln!("tasuke {command}: {e}");
                    1
                }
            }
        }
        other => {
            eprintln!("tasuke: unknown command {other:?}");
            eprint!("{USAGE}");
            2
        }
    };
    tasuke_agent::shutdown_warm_acp();
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

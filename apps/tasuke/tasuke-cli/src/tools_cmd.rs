//! `tasuke tools`: inspect and configure generic and backend-specific (OpenAI &
//! Anthropic) agent tools plus automatic command permission in `config.toml`.

use std::path::PathBuf;

use tasuke_daemon::DaemonClient;
use tasuke_models::{
    ANTHROPIC_TOOL_SPECS, Config, GENERIC_TOOL_SPECS, McpServerConfig, OPENAI_TOOL_SPECS, Paths, parse_csv_list,
};

const USAGE: &str = "\
usage: tasuke tools [SUBCOMMAND] [options]

  [list] [--json]                             show auto-approve & all generic/OpenAI/Anthropic tools
  auto-approve on|off                         toggle default automatic permission for commands
  enable generic|openai|anthropic TOOL_ID     expose a tool to agents
  disable generic|openai|anthropic TOOL_ID    hide a tool from agents
  openai search-size low|medium|high          set OpenAI web_search context size
  openai allowed-domains DOMAINS|clear        set comma-separated allowed domains for OpenAI web_search
  openai vector-stores IDS|clear              set comma-separated vs_... IDs for OpenAI file_search
  openai memory 1g|4g|16g|64g                 set OpenAI code_interpreter container memory
  openai image-quality auto|low|medium|high   set OpenAI image_generation quality
  openai image-size auto|1024x1024|1024x1536|1536x1024
  anthropic max-uses N|clear                  cap Anthropic web_search/web_fetch uses per turn
  anthropic allowed-domains DOMAINS|clear     set comma-separated allowed domains for Anthropic web tools
  anthropic blocked-domains DOMAINS|clear     set comma-separated blocked domains for Anthropic web tools
  anthropic tool-search-mode bm25|regex       choose Anthropic tool_search variant
  mcp add openai|anthropic LABEL URL [--token TOK] [--approval always|never] [--allowed TOOLS]
  mcp remove openai|anthropic LABEL

global option:
  --config PATH                               read/write a specific config.toml instead of the user's";

pub fn run(args: &[String]) -> i32 {
    match inner(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("tasuke tools: {e}");
            2
        }
    }
}

fn inner(args: &[String]) -> Result<(), String> {
    let mut config_override: Option<PathBuf> = None;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--config" => {
                let p = args.get(i + 1).ok_or("--config needs a path")?;
                config_override = Some(PathBuf::from(p));
                i += 2;
            }
            _ => {
                rest.push(args[i].clone());
                i += 1;
            }
        }
    }

    let paths = Paths::from_env();
    let cfg_path = config_override.clone().unwrap_or_else(|| paths.config_file());
    let mut cfg = Config::load_from(&cfg_path).map_err(|e| e.to_string())?;
    let save_and_reload = |cfg: &Config| -> Result<(), String> {
        cfg.save_to(&cfg_path).map_err(|e| e.to_string())?;
        if config_override.is_none() {
            let _ = DaemonClient::default_user().with_timeout(std::time::Duration::from_secs(2)).reload_config();
        }
        Ok(())
    };

    let Some((sub, tail)) = rest.split_first() else {
        print_list(&cfg, false);
        return Ok(());
    };

    match sub.as_str() {
        "list" => {
            let as_json = tail.iter().any(|a| a == "--json");
            print_list(&cfg, as_json);
            Ok(())
        }
        "--json" => {
            print_list(&cfg, true);
            Ok(())
        }
        "auto-approve" => {
            let v = tail.first().ok_or("auto-approve needs on or off")?;
            let on = parse_bool(v)?;
            cfg.agent.auto_approve_commands = on;
            if on {
                cfg.agent.act = true;
            }
            save_and_reload(&cfg)?;
            println!("Auto-approve commands: {}.", if on { "on" } else { "off" });
            Ok(())
        }
        "enable" | "disable" => {
            let on = sub == "enable";
            let scope = tail.first().ok_or("specify generic, openai, or anthropic")?;
            let id = tail.get(1).ok_or("specify a tool id")?;
            let ok = match scope.as_str() {
                "generic" => cfg.tools.generic.set(id, on),
                "openai" => cfg.tools.openai.set(id, on),
                "anthropic" => cfg.tools.anthropic.set(id, on),
                other => return Err(format!("unknown backend {other:?}; use generic, openai, or anthropic")),
            };
            if !ok {
                return Err(format!("unknown {scope} tool {id:?}"));
            }
            save_and_reload(&cfg)?;
            println!("{scope}.{id} = {}", if on { "on" } else { "off" });
            Ok(())
        }
        "openai" => {
            let key = tail.first().ok_or("openai needs a setting name")?.as_str();
            let val = tail.get(1).ok_or("openai setting needs a value")?.as_str();
            match key {
                "search-size" => {
                    if !matches!(val, "low" | "medium" | "high") {
                        return Err("search-size must be low, medium, or high".into());
                    }
                    cfg.tools.openai.web_search_context_size = val.to_owned();
                }
                "allowed-domains" => {
                    cfg.tools.openai.web_search_allowed_domains =
                        if val == "clear" { Vec::new() } else { parse_csv_list(val) };
                }
                "vector-stores" => {
                    cfg.tools.openai.file_search_vector_store_ids =
                        if val == "clear" { Vec::new() } else { parse_csv_list(val) };
                }
                "memory" => {
                    if !matches!(val, "1g" | "4g" | "16g" | "64g") {
                        return Err("memory must be 1g, 4g, 16g, or 64g".into());
                    }
                    cfg.tools.openai.code_interpreter_memory = val.to_owned();
                }
                "image-quality" => {
                    if !matches!(val, "auto" | "low" | "medium" | "high") {
                        return Err("image-quality must be auto, low, medium, or high".into());
                    }
                    cfg.tools.openai.image_generation_quality = val.to_owned();
                }
                "image-size" => {
                    if !matches!(val, "auto" | "1024x1024" | "1024x1536" | "1536x1024") {
                        return Err("image-size must be auto, 1024x1024, 1024x1536, or 1536x1024".into());
                    }
                    cfg.tools.openai.image_generation_size = val.to_owned();
                }
                other => return Err(format!("unknown openai setting {other:?}")),
            }
            save_and_reload(&cfg)?;
            println!("Updated openai.{key} = {val}.");
            Ok(())
        }
        "anthropic" => {
            let key = tail.first().ok_or("anthropic needs a setting name")?.as_str();
            let val = tail.get(1).ok_or("anthropic setting needs a value")?.as_str();
            match key {
                "max-uses" => {
                    cfg.tools.anthropic.web_max_uses = if val == "clear" {
                        None
                    } else {
                        Some(val.parse::<u32>().map_err(|_| "max-uses must be a positive integer or clear")?)
                    };
                }
                "allowed-domains" => {
                    cfg.tools.anthropic.web_allowed_domains =
                        if val == "clear" { Vec::new() } else { parse_csv_list(val) };
                }
                "blocked-domains" => {
                    cfg.tools.anthropic.web_blocked_domains =
                        if val == "clear" { Vec::new() } else { parse_csv_list(val) };
                }
                "tool-search-mode" => {
                    if !matches!(val, "bm25" | "regex") {
                        return Err("tool-search-mode must be bm25 or regex".into());
                    }
                    cfg.tools.anthropic.tool_search_mode = val.to_owned();
                }
                other => return Err(format!("unknown anthropic setting {other:?}")),
            }
            save_and_reload(&cfg)?;
            println!("Updated anthropic.{key} = {val}.");
            Ok(())
        }
        "mcp" => {
            let action = tail.first().ok_or("mcp needs add or remove")?.as_str();
            let backend = tail.get(1).ok_or("mcp needs openai or anthropic")?.as_str();
            let label = tail.get(2).ok_or("mcp needs a server label")?.trim().to_owned();
            let list = match backend {
                "openai" => &mut cfg.tools.openai.mcp_servers,
                "anthropic" => &mut cfg.tools.anthropic.mcp_servers,
                other => return Err(format!("unknown mcp backend {other:?}; use openai or anthropic")),
            };
            match action {
                "add" => {
                    let url = tail.get(3).ok_or("mcp add needs a URL")?.trim().to_owned();
                    let mut token = None;
                    let mut approval = "always".to_owned();
                    let mut allowed = Vec::new();
                    let mut k = 4;
                    while k < tail.len() {
                        match tail[k].as_str() {
                            "--token" => {
                                token = Some(tail.get(k + 1).ok_or("--token needs a value")?.clone());
                                k += 2;
                            }
                            "--approval" => {
                                let v = tail.get(k + 1).ok_or("--approval needs always or never")?;
                                if !matches!(v.as_str(), "always" | "never") {
                                    return Err("--approval must be always or never".into());
                                }
                                approval = v.clone();
                                k += 2;
                            }
                            "--allowed" => {
                                allowed = parse_csv_list(tail.get(k + 1).ok_or("--allowed needs tool names")?);
                                k += 2;
                            }
                            other => return Err(format!("unknown mcp add flag {other:?}")),
                        }
                    }
                    list.retain(|s| s.label != label);
                    list.push(McpServerConfig {
                        label: label.clone(),
                        url,
                        authorization_token: token,
                        require_approval: approval,
                        allowed_tools: allowed,
                    });
                    if backend == "openai" {
                        cfg.tools.openai.mcp = true;
                    } else {
                        cfg.tools.anthropic.mcp = true;
                    }
                    save_and_reload(&cfg)?;
                    println!("Saved {backend} MCP server {label:?}.");
                    Ok(())
                }
                "remove" => {
                    let before = list.len();
                    list.retain(|s| s.label != label);
                    if list.len() == before {
                        return Err(format!("no {backend} MCP server named {label:?}"));
                    }
                    save_and_reload(&cfg)?;
                    println!("Removed {backend} MCP server {label:?}.");
                    Ok(())
                }
                other => Err(format!("unknown mcp action {other:?}; use add or remove")),
            }
        }
        other => Err(format!("unknown subcommand {other:?}\n{USAGE}")),
    }
}

fn parse_bool(s: &str) -> Result<bool, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" | "1" => Ok(true),
        "off" | "false" | "no" | "0" => Ok(false),
        _ => Err(format!("expected on or off, got {s:?}")),
    }
}

fn print_list(cfg: &Config, as_json: bool) {
    if as_json {
        let out = serde_json::json!({
            "act": cfg.agent.act,
            "auto_approve_commands": cfg.agent.auto_approve_commands,
            "tools": cfg.tools,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return;
    }
    println!(
        "Command permissions: Act={}, Auto-approve commands={}",
        if cfg.agent.act { "on" } else { "off" },
        if cfg.agent.auto_approve_commands { "on" } else { "off" }
    );
    println!("\nGeneric tools ({}/{}):", cfg.tools.generic.enabled_count(), GENERIC_TOOL_SPECS.len());
    for s in GENERIC_TOOL_SPECS {
        let on = cfg.tools.generic.get(s.id).unwrap_or(false);
        println!("  [{}] {:22} — {} ({})", if on { "x" } else { " " }, s.id, s.label, s.badge);
    }
    println!("\nOpenAI Responses tools ({}/{}):", cfg.tools.openai.enabled_count(), OPENAI_TOOL_SPECS.len());
    for s in OPENAI_TOOL_SPECS {
        let on = cfg.tools.openai.get(s.id).unwrap_or(false);
        println!("  [{}] {:22} — {} ({})", if on { "x" } else { " " }, s.id, s.label, s.badge);
    }
    if !cfg.tools.openai.mcp_servers.is_empty() {
        for srv in &cfg.tools.openai.mcp_servers {
            println!("      MCP: {} -> {} (approval: {})", srv.label, srv.url, srv.require_approval);
        }
    }
    println!("\nAnthropic Messages tools ({}/{}):", cfg.tools.anthropic.enabled_count(), ANTHROPIC_TOOL_SPECS.len());
    for s in ANTHROPIC_TOOL_SPECS {
        let on = cfg.tools.anthropic.get(s.id).unwrap_or(false);
        println!("  [{}] {:22} — {} ({})", if on { "x" } else { " " }, s.id, s.label, s.badge);
    }
    if !cfg.tools.anthropic.mcp_servers.is_empty() {
        for srv in &cfg.tools.anthropic.mcp_servers {
            println!("      MCP: {} -> {}", srv.label, srv.url);
        }
    }
}

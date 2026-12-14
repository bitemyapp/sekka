//! `tasuke tools`: inspect and configure generic and backend-specific (OpenAI &
//! Anthropic) agent tools plus automatic command permission in `config.toml`.

use std::io::Read;
use std::path::PathBuf;

use tasuke_daemon::DaemonClient;
use tasuke_models::{
    ANTHROPIC_TOOL_SPECS, CloudProvider, Config, GENERIC_TOOL_SPECS, McpServerConfig, OPENAI_TOOL_SPECS, Paths,
    PermissionMode, parse_csv_list, secrets,
};

const USAGE: &str = "\
usage: tasuke tools [SUBCOMMAND] [options]

  [list] [--json]                             show permissions & all generic/OpenAI/Anthropic tools
  permissions manual|auto|bypass              set default permission mode (manual, auto, or bypass)
  auto-approve on|off                         legacy alias for permissions auto|manual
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
  mcp add openai|anthropic LABEL URL [--token-stdin] [--approval always|never] [--allowed TOOLS]
                                              add an MCP server (bearer token stored in desktop keyring)
  mcp remove openai|anthropic LABEL           remove an MCP server (and its keyring token)
  reset                                       reset tool toggles & options to defaults (keeps MCP servers)

global option:
  --config PATH                               read/write a specific config.toml instead of the user's";

enum ToolsErr {
    Usage(String),
    Failed(String),
}

fn usage(msg: impl Into<String>) -> ToolsErr {
    ToolsErr::Usage(msg.into())
}

fn failed(msg: impl ToString) -> ToolsErr {
    ToolsErr::Failed(msg.to_string())
}

pub fn run(args: &[String]) -> i32 {
    match inner(args) {
        Ok(()) => 0,
        Err(ToolsErr::Usage(e)) => {
            eprintln!("tasuke tools: {e}");
            2
        }
        Err(ToolsErr::Failed(e)) => {
            eprintln!("tasuke tools: {e}");
            1
        }
    }
}

fn inner(args: &[String]) -> Result<(), ToolsErr> {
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
                let p = args.get(i + 1).ok_or_else(|| usage("--config needs a path"))?;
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
    let mut cfg = Config::load_from(&cfg_path).map_err(failed)?;
    let save_and_reload = |cfg: &Config| -> Result<(), ToolsErr> {
        cfg.save_to(&cfg_path).map_err(failed)?;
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
        "reset" => {
            cfg.agent.set_permission_mode(PermissionMode::Manual);
            cfg.tools.reset_defaults_keeping_mcp();
            save_and_reload(&cfg)?;
            println!("Reset tool toggles and options to defaults (existing MCP servers were kept).");
            Ok(())
        }
        "permissions" | "permission" | "mode" => {
            let v = tail.first().ok_or_else(|| usage("permissions needs manual, auto, or bypass"))?;
            let mode = PermissionMode::parse(v)
                .ok_or_else(|| usage(format!("expected manual, auto, or bypass, got {v:?}")))?;
            cfg.agent.set_permission_mode(mode);
            if mode != PermissionMode::Manual {
                cfg.agent.act = true;
            }
            save_and_reload(&cfg)?;
            println!("Permissions: {} ({}).", mode.label(), mode.as_str());
            Ok(())
        }
        "auto-approve" => {
            let v = tail.first().ok_or_else(|| usage("auto-approve needs on or off"))?;
            let on = parse_bool(v).map_err(usage)?;
            cfg.agent.set_permission_mode(if on { PermissionMode::Auto } else { PermissionMode::Manual });
            if on {
                cfg.agent.act = true;
            }
            save_and_reload(&cfg)?;
            if on {
                println!("Auto-run commands: on (also enabled Act for new chats).");
            } else {
                println!("Auto-run commands: off.");
            }
            Ok(())
        }
        "enable" | "disable" => {
            let on = sub == "enable";
            let scope = tail.first().ok_or_else(|| usage("specify generic, openai, or anthropic"))?;
            let id = tail.get(1).ok_or_else(|| usage("specify a tool id"))?;
            let ok = match scope.as_str() {
                "generic" => cfg.tools.generic.set(id, on),
                "openai" => cfg.tools.openai.set(id, on),
                "anthropic" => cfg.tools.anthropic.set(id, on),
                other => return Err(usage(format!("unknown backend {other:?}; use generic, openai, or anthropic"))),
            };
            if !ok {
                return Err(usage(format!("unknown {scope} tool {id:?}")));
            }
            save_and_reload(&cfg)?;
            println!("{scope}.{id} = {}", if on { "on" } else { "off" });
            Ok(())
        }
        "openai" => {
            let key = tail.first().ok_or_else(|| usage("openai needs a setting name"))?.as_str();
            let val = tail.get(1).ok_or_else(|| usage("openai setting needs a value"))?.as_str();
            match key {
                "search-size" => {
                    if !matches!(val, "low" | "medium" | "high") {
                        return Err(usage("search-size must be low, medium, or high"));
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
                        return Err(usage("memory must be 1g, 4g, 16g, or 64g"));
                    }
                    cfg.tools.openai.code_interpreter_memory = val.to_owned();
                }
                "image-quality" => {
                    if !matches!(val, "auto" | "low" | "medium" | "high") {
                        return Err(usage("image-quality must be auto, low, medium, or high"));
                    }
                    cfg.tools.openai.image_generation_quality = val.to_owned();
                }
                "image-size" => {
                    if !matches!(val, "auto" | "1024x1024" | "1024x1536" | "1536x1024") {
                        return Err(usage("image-size must be auto, 1024x1024, 1024x1536, or 1536x1024"));
                    }
                    cfg.tools.openai.image_generation_size = val.to_owned();
                }
                other => return Err(usage(format!("unknown openai setting {other:?}"))),
            }
            save_and_reload(&cfg)?;
            println!("Updated openai.{key} = {val}.");
            Ok(())
        }
        "anthropic" => {
            let key = tail.first().ok_or_else(|| usage("anthropic needs a setting name"))?.as_str();
            let val = tail.get(1).ok_or_else(|| usage("anthropic setting needs a value"))?.as_str();
            match key {
                "max-uses" => {
                    cfg.tools.anthropic.web_max_uses = if val == "clear" {
                        None
                    } else {
                        Some(val.parse::<u32>().map_err(|_| usage("max-uses must be a positive integer or clear"))?)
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
                        return Err(usage("tool-search-mode must be bm25 or regex"));
                    }
                    cfg.tools.anthropic.tool_search_mode = val.to_owned();
                }
                other => return Err(usage(format!("unknown anthropic setting {other:?}"))),
            }
            save_and_reload(&cfg)?;
            println!("Updated anthropic.{key} = {val}.");
            Ok(())
        }
        "mcp" => {
            let action = tail.first().ok_or_else(|| usage("mcp needs add or remove"))?.as_str();
            let backend = tail.get(1).ok_or_else(|| usage("mcp needs openai or anthropic"))?.as_str();
            let label = tail.get(2).ok_or_else(|| usage("mcp needs a server label"))?.trim().to_owned();
            let provider = match backend {
                "openai" => CloudProvider::OpenAi,
                "anthropic" => CloudProvider::Anthropic,
                other => return Err(usage(format!("unknown mcp backend {other:?}; use openai or anthropic"))),
            };
            let list = match provider {
                CloudProvider::OpenAi => &mut cfg.tools.openai.mcp_servers,
                CloudProvider::Anthropic => &mut cfg.tools.anthropic.mcp_servers,
                CloudProvider::Google => unreachable!("validated above"),
            };
            match action {
                "add" => {
                    let url = tail.get(3).ok_or_else(|| usage("mcp add needs a URL"))?.trim().to_owned();
                    let mut token: Option<String> = None;
                    let mut approval = "always".to_owned();
                    let mut allowed = Vec::new();
                    let mut k = 4;
                    while k < tail.len() {
                        match tail[k].as_str() {
                            "--token-stdin" => {
                                use std::io::IsTerminal;
                                if std::io::stdin().is_terminal() {
                                    eprintln!("Enter bearer token, then press Ctrl+D:");
                                }
                                let mut raw = String::new();
                                std::io::stdin().read_to_string(&mut raw).map_err(failed)?;
                                let trimmed = raw.trim().to_owned();
                                if !trimmed.is_empty() {
                                    token = Some(trimmed);
                                }
                                k += 1;
                            }
                            "--token" => {
                                eprintln!(
                                    "tasuke tools: tip — prefer `--token-stdin` so bearer tokens aren't exposed in process arguments."
                                );
                                token = Some(tail.get(k + 1).ok_or_else(|| usage("--token needs a value"))?.clone());
                                k += 2;
                            }
                            "--approval" => {
                                let v = tail.get(k + 1).ok_or_else(|| usage("--approval needs always or never"))?;
                                if !matches!(v.as_str(), "always" | "never") {
                                    return Err(usage("--approval must be always or never"));
                                }
                                approval = v.clone();
                                k += 2;
                            }
                            "--allowed" => {
                                allowed = parse_csv_list(
                                    tail.get(k + 1).ok_or_else(|| usage("--allowed needs tool names"))?,
                                );
                                k += 2;
                            }
                            other => return Err(usage(format!("unknown mcp add flag {other:?}"))),
                        }
                    }
                    let mut token_in_keyring = false;
                    if let Some(tok) = token.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                        secrets::store_mcp_token(provider, &label, tok)
                            .map_err(|e| failed(format!("storing MCP bearer token in keyring: {e}")))?;
                        token_in_keyring = true;
                    } else {
                        // Clear any previous keyring token if the server is re-added without auth.
                        let _ = secrets::clear_mcp_token(provider, &label);
                    }
                    list.retain(|s| s.label != label);
                    list.push(McpServerConfig {
                        label: label.clone(),
                        url,
                        authorization_token: None,
                        token_in_keyring,
                        require_approval: approval,
                        allowed_tools: allowed,
                    });
                    if provider == CloudProvider::OpenAi {
                        cfg.tools.openai.mcp = true;
                    } else {
                        cfg.tools.anthropic.mcp = true;
                    }
                    save_and_reload(&cfg)?;
                    if token_in_keyring {
                        println!("Saved {backend} MCP server {label:?} (bearer token stored in keyring).");
                    } else {
                        println!("Saved {backend} MCP server {label:?}.");
                    }
                    Ok(())
                }
                "remove" => {
                    let before = list.len();
                    list.retain(|s| s.label != label);
                    if list.len() == before {
                        return Err(failed(format!("no {backend} MCP server named {label:?}")));
                    }
                    let _ = secrets::clear_mcp_token(provider, &label);
                    save_and_reload(&cfg)?;
                    println!("Removed {backend} MCP server {label:?}.");
                    Ok(())
                }
                other => Err(usage(format!("unknown mcp action {other:?}; use add or remove"))),
            }
        }
        other => Err(usage(format!("unknown subcommand {other:?}\n{USAGE}"))),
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
        let mut redacted_tools = cfg.tools.clone();
        for srv in &mut redacted_tools.openai.mcp_servers {
            if srv.authorization_token.as_deref().is_some_and(|t| !t.trim().is_empty()) {
                srv.authorization_token = Some("***".into());
            }
        }
        for srv in &mut redacted_tools.anthropic.mcp_servers {
            if srv.authorization_token.as_deref().is_some_and(|t| !t.trim().is_empty()) {
                srv.authorization_token = Some("***".into());
            }
        }
        let mode = cfg.agent.effective_permission_mode();
        let out = serde_json::json!({
            "act": cfg.agent.act,
            "permission_mode": mode.as_str(),
            "auto_approve_commands": cfg.agent.auto_approve_commands,
            "tools": redacted_tools,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return;
    }
    let mode = cfg.agent.effective_permission_mode();
    println!(
        "Command permissions: Act={}, Mode={} ({})",
        if cfg.agent.act { "on" } else { "off" },
        mode.label(),
        mode.as_str()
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

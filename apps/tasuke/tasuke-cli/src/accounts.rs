//! `tasuke account`: Claude and OpenAI accounts — by API key (in the desktop's
//! keyring) or via OpenAI's official "Sign in with ChatGPT" subscription OAuth.

use std::io::{BufRead, IsTerminal};
use std::sync::atomic::AtomicBool;

use serde_json::json;
use tasuke_models::{
    AcpStatus, ApiKey, ChatGptStatus, CheckError, CloudProvider, Paths, SignInError, SignInOptions, acp, chatgpt,
    secrets,
};

use crate::args::Args;
use crate::models::{Result, failed, usage};

pub fn run(words: Vec<String>) -> Result {
    let mut args = Args::new(words);
    let verb = args.positional().unwrap_or_else(|| "list".into());
    match verb.as_str() {
        "list" => {
            let json = args.flag("--json");
            args.finish().map_err(usage)?;
            list(json)
        }
        "login" => {
            let name = args.positional().unwrap_or_else(|| "openai".into());
            let provider = CloudProvider::parse(&name)
                .ok_or_else(|| usage(format!("{name:?} isn't an account Tasuke knows (openai or google)")))?;
            if provider == CloudProvider::Google {
                args.finish().map_err(usage)?;
                return login_google_acp();
            }
            if provider != CloudProvider::OpenAi {
                return Err(usage("browser sign-in is available for openai (ChatGPT) and google (Antigravity ACP); use `tasuke account add anthropic` for Claude Console API keys"));
            }
            let new_account = args.flag("--new");
            let force_consent = args.flag("--consent");
            let no_browser = args.flag("--no-browser");
            args.finish().map_err(usage)?;
            login_chatgpt(new_account, force_consent, !no_browser)
        }
        "logout" => {
            let name = args.positional().unwrap_or_else(|| "openai".into());
            let provider = CloudProvider::parse(&name)
                .ok_or_else(|| usage(format!("{name:?} isn't an account Tasuke knows (anthropic, openai or google)")))?;
            args.finish().map_err(usage)?;
            if provider == CloudProvider::Google {
                logout_google_acp()
            } else if provider == CloudProvider::OpenAi {
                remove(provider, true, false)
            } else {
                remove(provider, false, true)
            }
        }
        "add" | "remove" => {
            let name = args.positional().ok_or_else(|| usage("which account? anthropic, openai or google"))?;
            let provider = CloudProvider::parse(&name)
                .ok_or_else(|| usage(format!("{name:?} isn't an account Tasuke knows (anthropic, openai or google)")))?;
            let via_chatgpt = verb == "add" && args.flag("--chatgpt");
            let only_sub = verb == "remove" && args.flag("--subscription");
            let only_key = verb == "remove" && args.flag("--key");
            args.finish().map_err(usage)?;
            if provider == CloudProvider::Google {
                return if verb == "add" {
                    login_google_acp()
                } else {
                    logout_google_acp()
                };
            }
            if via_chatgpt {
                if provider != CloudProvider::OpenAi {
                    return Err(usage("--chatgpt only applies to openai"));
                }
                return login_chatgpt(false, false, true);
            }
            if only_sub && provider != CloudProvider::OpenAi {
                return Err(usage("--subscription only applies to openai"));
            }
            if verb == "add" {
                add(provider)
            } else {
                let (rm_sub, rm_key) = match (only_sub, only_key) {
                    (true, false) => (true, false),
                    (false, true) => (false, true),
                    _ => (provider == CloudProvider::OpenAi, true),
                };
                remove(provider, rm_sub, rm_key)
            }
        }
        other => Err(usage(format!("unknown account command {other:?} (list, login, add or remove)"))),
    }
}

enum AccountSource {
    ChatGptSubscription { label: String, plan_usage: bool },
    GoogleAcp { status: AcpStatus },
    Key { key: ApiKey, from: &'static str },
}

/// Where a provider's credentials come from, if anywhere.
fn source(provider: CloudProvider, paths: &Paths) -> Option<AccountSource> {
    if provider == CloudProvider::Google {
        return Some(AccountSource::GoogleAcp { status: acp::probe(paths) });
    }
    if provider == CloudProvider::OpenAi
        && let ChatGptStatus::SignedIn { label, plan_usage, .. } = chatgpt::status(paths)
    {
        return Some(AccountSource::ChatGptSubscription { label, plan_usage });
    }
    if let Some(k) = secrets::lookup(provider) {
        return Some(AccountSource::Key { key: k, from: "the keyring" });
    }
    let k = std::env::var(provider.env_var()).ok().and_then(|k| ApiKey::new(&k))?;
    Some(AccountSource::Key { key: k, from: provider.env_var() })
}

fn list(json: bool) -> Result {
    let paths = Paths::from_env();
    if json {
        let all: Vec<_> = CloudProvider::ALL
            .iter()
            .map(|&p| match source(p, &paths) {
                Some(AccountSource::GoogleAcp { status }) => match status {
                    AcpStatus::Ready { agent_name, models, current_model, .. } => json!({
                        "provider": p.as_str(),
                        "company": p.company(),
                        "connected": true,
                        "auth_mode": "antigravity_acp",
                        "agent": agent_name,
                        "current_model": current_model,
                        "models": models.iter().map(|m| &m.id).collect::<Vec<_>>(),
                        "key": serde_json::Value::Null,
                        "from": "Antigravity ACP",
                    }),
                    AcpStatus::NotSignedIn { agent_name, .. } => json!({
                        "provider": p.as_str(),
                        "company": p.company(),
                        "connected": false,
                        "auth_mode": "antigravity_acp",
                        "agent": agent_name,
                        "key": serde_json::Value::Null,
                        "from": serde_json::Value::Null,
                    }),
                    AcpStatus::BinaryMissing => json!({
                        "provider": p.as_str(),
                        "company": p.company(),
                        "connected": false,
                        "auth_mode": "antigravity_acp",
                        "error": "antigravity CLI not installed",
                        "key": serde_json::Value::Null,
                        "from": serde_json::Value::Null,
                    }),
                    AcpStatus::Error(e) => json!({
                        "provider": p.as_str(),
                        "company": p.company(),
                        "connected": false,
                        "auth_mode": "antigravity_acp",
                        "error": e,
                        "key": serde_json::Value::Null,
                        "from": serde_json::Value::Null,
                    }),
                },
                Some(AccountSource::ChatGptSubscription { label, plan_usage }) => json!({
                    "provider": p.as_str(),
                    "company": p.company(),
                    "connected": plan_usage,
                    "auth_mode": "chatgpt_subscription",
                    "account": label,
                    "plan_usage": plan_usage,
                    "key": serde_json::Value::Null,
                    "from": "ChatGPT subscription",
                }),
                Some(AccountSource::Key { key, from }) => json!({
                    "provider": p.as_str(),
                    "company": p.company(),
                    "connected": true,
                    "auth_mode": "api_key",
                    "key": key.hint(),
                    "from": from,
                }),
                None => json!({
                    "provider": p.as_str(),
                    "company": p.company(),
                    "connected": false,
                    "key": serde_json::Value::Null,
                    "from": serde_json::Value::Null,
                }),
            })
            .collect();
        return crate::models::print_json(&all);
    }
    for p in CloudProvider::ALL {
        match source(p, &paths) {
            Some(AccountSource::GoogleAcp { status }) => match status {
                AcpStatus::Ready { agent_name, models, .. } => {
                    println!(
                        "{}: connected via official {agent_name} ACP ({} models available)",
                        p.company(),
                        models.len()
                    );
                }
                AcpStatus::NotSignedIn { .. } => {
                    println!("{}: not signed in (tasuke account login google)", p.company());
                }
                AcpStatus::BinaryMissing => {
                    println!("{}: Antigravity CLI not installed (install `antigravity` from Sekka's catalog, then run `tasuke account login google`)", p.company());
                }
                AcpStatus::Error(e) => {
                    println!("{}: Antigravity ACP error ({e})", p.company());
                }
            },
            Some(AccountSource::ChatGptSubscription { label, plan_usage: true }) => {
                if let Some(k) = secrets::key_for(p) {
                    println!(
                        "{}: connected via ChatGPT subscription ({label}) + API key {} (for Speech/API)",
                        p.company(),
                        k.hint()
                    );
                } else {
                    println!("{}: connected via ChatGPT subscription ({label})", p.company());
                }
            }
            Some(AccountSource::ChatGptSubscription { label, plan_usage: false }) => {
                println!(
                    "{}: signed in to ChatGPT ({label}), but plan usage isn't enabled (tasuke account login openai --consent)",
                    p.company()
                );
            }
            Some(AccountSource::Key { key, from }) => {
                println!("{}: connected, key {} (from {from})", p.company(), key.hint());
            }
            None if p == CloudProvider::OpenAi => {
                println!("{}: not connected (tasuke account login openai, or tasuke account add openai)", p.company());
            }
            None => println!("{}: not connected (tasuke account add {})", p.company(), p.as_str()),
        }
    }
    Ok(())
}

fn login_chatgpt(new_account: bool, force_consent: bool, open_browser: bool) -> Result {
    let paths = Paths::from_env();
    let opts = SignInOptions { new_account, force_consent, open_browser, ..SignInOptions::default() };
    let cancel = AtomicBool::new(false);
    eprintln!("Starting Sign in with ChatGPT…");
    let res = match chatgpt::sign_in(&paths, &opts, &cancel, |url| {
        if open_browser {
            eprintln!("Opening your browser to sign in with ChatGPT. If it doesn't open, visit:\n  {url}");
        } else {
            eprintln!("Open this URL in your browser to sign in with ChatGPT:\n  {url}");
        }
    }) {
        Ok(r) => r,
        Err(SignInError::PlanUsageNotEnabled) => {
            return Err(failed(
                "Signed in to ChatGPT, but ChatGPT plan usage wasn't enabled. Run `tasuke account login openai --consent` and allow ChatGPT plan usage, or connect an API key with `tasuke account add openai`.",
            ));
        }
        Err(e) => return Err(failed(e)),
    };

    eprintln!("Connected OpenAI via ChatGPT subscription ({}).", res.account.label());
    match tasuke_models::cloud::check(CloudProvider::OpenAi, &res.access_token) {
        Ok(models) if !models.is_empty() => {
            let names: Vec<&str> = models.iter().take(5).map(|m| m.name.as_str()).collect();
            let more = models.len().saturating_sub(names.len());
            let more = if more > 0 { format!(" and {more} more") } else { String::new() };
            eprintln!("Available models on your plan: {}{more}.", names.join(", "));
            eprintln!("To use one: tasuke use openai/{}", models[0].id);
        }
        Ok(_) => {
            if let Some(m) = tasuke_models::Catalog::load_default().cloud.iter().find(|c| c.provider == CloudProvider::OpenAi) {
                eprintln!("To use one: tasuke use openai/{}", m.id);
            }
        }
        Err(e) => {
            eprintln!("Signed in, though listing models returned: {e}");
        }
    }
    eprintln!("Manage app plan limits at: {}", chatgpt::CHATGPT_USAGE_SETTINGS_URL);
    Ok(())
}

fn login_google_acp() -> Result {
    let paths = Paths::from_env();
    eprintln!("Starting official Google Antigravity ACP sign-in (`clientInfo.name = \"tasuke\"`)…");
    eprintln!("Tasuke never reads Google OAuth tokens; authentication is handled entirely by the unmodified Antigravity CLI.");
    match acp::login_interactive(&paths).map_err(failed)? {
        AcpStatus::Ready { agent_name, models, current_model, .. } => {
            eprintln!("Connected Google via official {agent_name}.");
            if !models.is_empty() {
                let names: Vec<&str> = models.iter().take(5).map(|m| m.name.as_str()).collect();
                let more = models.len().saturating_sub(names.len());
                let more = if more > 0 { format!(" and {more} more") } else { String::new() };
                eprintln!("Available models: {}{more}.", names.join(", "));
            }
            let pick = current_model
                .or_else(|| models.first().map(|m| m.id.clone()))
                .unwrap_or_else(|| acp::DEFAULT_MODEL_ID.to_owned());
            eprintln!("To use it: tasuke use google/{pick}");
            Ok(())
        }
        AcpStatus::NotSignedIn { .. } => {
            Err(failed("Antigravity login finished, but the ACP server still reports Authentication required."))
        }
        AcpStatus::BinaryMissing => Err(failed(
            "Antigravity CLI (`antigravity` or `agy`) wasn't found on PATH. Install Antigravity from Sekka's catalog first.",
        )),
        AcpStatus::Error(e) => Err(failed(e)),
    }
}

fn logout_google_acp() -> Result {
    let paths = Paths::from_env();
    acp::logout(&paths).map_err(|e| failed(format!("signing out of Antigravity ACP: {e}")))?;
    eprintln!("Signed out of Tasuke's isolated Antigravity ACP session.");
    Ok(())
}

fn add(provider: CloudProvider) -> Result {
    let company = provider.company();
    let prompt = format!("Paste your {company} API key (make one at {}): ", provider.keys_page());
    let pasted = read_secret(&prompt).map_err(failed)?;
    let key = ApiKey::new(&pasted).ok_or_else(|| failed("no key was pasted"))?;
    if !key.expose().starts_with(provider.key_prefix()) {
        eprintln!(
            "That doesn't look like an {company} key (they start {}); checking it anyway.",
            provider.key_prefix()
        );
    }
    eprintln!("Checking the key with {company}…");
    let models = match tasuke_models::cloud::check(provider, &key) {
        Ok(m) => m,
        Err(CheckError::Rejected) => {
            return Err(failed(format!("{company} didn't accept that key; check that it was copied whole")));
        }
        Err(e) => return Err(failed(e)),
    };
    secrets::store(provider, &key).map_err(|e| failed(format!("couldn't keep the key in the keyring: {e}")))?;
    let names: Vec<&str> = models.iter().take(4).map(|m| m.name.as_str()).collect();
    let more = models.len().saturating_sub(names.len());
    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
    eprintln!("Connected {company} (key {}), kept in the keyring.", key.hint());
    eprintln!("The account can use {}{more}.", names.join(", "));
    eprintln!("What Tasuke sees in a conversation with one of these models is sent to {company}.");
    if let Some(m) = tasuke_models::Catalog::load_default().cloud.iter().find(|c| c.provider == provider) {
        eprintln!("To use one: tasuke use {}/{}", provider.as_str(), m.id);
    }
    Ok(())
}

fn remove(provider: CloudProvider, remove_subscription: bool, remove_key: bool) -> Result {
    let paths = Paths::from_env();
    let mut removed_sub = false;
    if remove_subscription && provider == CloudProvider::OpenAi {
        match chatgpt::sign_out(&paths) {
            Ok(out) if out.had_session => {
                removed_sub = true;
                if out.revoked_remotely {
                    eprintln!("Signed out of your ChatGPT subscription and revoked the local session.");
                } else {
                    eprintln!(
                        "Cleared local ChatGPT subscription tokens (remote revocation couldn't be confirmed — you can also disconnect Tasuke in ChatGPT Settings)."
                    );
                }
            }
            Ok(_) => {
                if !remove_key {
                    eprintln!("No active ChatGPT subscription sign-in was found.");
                }
            }
            Err(e) => return Err(failed(format!("couldn't sign out of ChatGPT: {e}"))),
        }
    }
    if remove_key {
        let had_key = secrets::lookup(provider).is_some();
        secrets::clear(provider).map_err(|e| failed(format!("couldn't remove the key from the keyring: {e}")))?;
        if had_key || !removed_sub {
            eprintln!("Removed {} API key from the keyring.", provider.company());
        }
        if std::env::var_os(provider.env_var()).is_some() {
            eprintln!("{} is still set in this environment, and Tasuke will use it.", provider.env_var());
        }
    }
    Ok(())
}

/// A line from the terminal with echo off, or from stdin when it's a pipe.
fn read_secret(prompt: &str) -> std::io::Result<String> {
    let stdin = std::io::stdin();
    let mut line = String::new();
    if !stdin.is_terminal() {
        stdin.lock().read_line(&mut line)?;
        return Ok(line);
    }
    eprint!("{prompt}");
    // SAFETY: tcgetattr and tcsetattr on stdin with a termios we own.
    let saved = unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        (libc::tcgetattr(libc::STDIN_FILENO, &raw mut t) == 0).then_some(t)
    };
    if let Some(mut t) = saved {
        t.c_lflag &= !libc::ECHO;
        // SAFETY: as above.
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw const t) };
    }
    let read = stdin.lock().read_line(&mut line);
    if let Some(t) = saved {
        // SAFETY: as above, putting back what was there.
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw const t) };
    }
    eprintln!();
    read.map(|_| line)
}

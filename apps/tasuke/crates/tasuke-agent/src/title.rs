//! Background conversation title generation (T3 Code TextGeneration pattern).
//!
//! Uses a fast, tool-free completion pass after the first turn settles so the
//! sidebar gets a concise natural title without blocking the interactive turn.

use std::sync::atomic::AtomicBool;
use std::time::Duration;

use tasuke_models::{CloudProvider, ThinkingEffort};

use crate::chat::Message;
use crate::harness::HarnessKind;
use crate::ids::Tokens;
use crate::llm::Client;
use crate::options::Options;

const TITLE_MAX_CHARS: usize = 60;
const TITLE_TIMEOUT: Duration = Duration::from_secs(15);

const SYSTEM_PROMPT: &str = "Write a short, descriptive title (3 to 6 words) for this conversation. \
    Use natural capitalization. No quotes, no trailing period, no markdown, no prefixes like Title:. Output only the title.";

/// Clean raw LLM title output into a concise single-line sidebar title.
pub fn sanitize_title(raw: &str) -> Option<String> {
    let line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())?;
    let mut s = line.to_owned();
    loop {
        let before = s.clone();
        s = s.trim().to_owned();
        if let Some(rest) = s.strip_prefix('#') {
            s = rest.trim_start_matches('#').trim_start().to_owned();
        }
        for prefix in ["- ", "* ", "Title:", "title:", "TITLE:", "Topic:", "topic:"] {
            if let Some(rest) = s.strip_prefix(prefix) {
                s = rest.trim_start().to_owned();
            }
        }
        for (open, close) in [('"', '"'), ('\'', '\''), ('`', '`'), ('“', '”'), ('‘', '’')] {
            if s.starts_with(open) && s.ends_with(close) && s.chars().count() >= 2 {
                s = s[open.len_utf8()..s.len() - close.len_utf8()].to_owned();
            }
        }
        if s == before {
            break;
        }
    }
    let collapsed = s
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(|c: char| c == ':' || (c == '.' && !s.ends_with("...")))
        .trim()
        .to_owned();
    if collapsed.chars().count() < 2 || collapsed.chars().any(char::is_control) {
        return None;
    }
    if collapsed.chars().count() <= TITLE_MAX_CHARS {
        return Some(collapsed);
    }
    let cut: String = collapsed.chars().take(TITLE_MAX_CHARS).collect();
    let at = cut.rfind(' ').filter(|&i| i > TITLE_MAX_CHARS / 2).unwrap_or(cut.len());
    let truncated = format!("{}…", cut[..at].trim_end());
    Some(truncated)
}

fn clip_excerpt(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        let prefix: String = trimmed.chars().take(max_chars).collect();
        format!("{}…", prefix.trim_end())
    }
}

fn build_prompt_text(user_prompt: &str, assistant_reply: Option<&str>) -> Option<String> {
    let user = clip_excerpt(user_prompt, 500);
    if user.is_empty() {
        return None;
    }
    let mut prompt = format!("User: {user}");
    if let Some(reply) = assistant_reply.map(str::trim).filter(|r| !r.is_empty()) {
        prompt.push_str("\n\nAssistant: ");
        prompt.push_str(&clip_excerpt(reply, 500));
    }
    Some(prompt)
}

/// Ask a fast, tool-free model completion to generate a short title for a session.
pub fn generate_title(options: &Options, user_prompt: &str, assistant_reply: Option<&str>) -> Option<String> {
    let excerpt = build_prompt_text(user_prompt, assistant_reply)?;
    match HarnessKind::for_options(options) {
        HarnessKind::Wrapper(spec) => {
            let prompt = format!("{SYSTEM_PROMPT}\n\n{excerpt}");
            match spec.transport {
                crate::harness::WrapperTransport::AcpStdio => crate::acp::generate_title_acp(spec, options, &prompt),
                crate::harness::WrapperTransport::ClaudeStreamJson => {
                    crate::claude_cli::generate_title_claude(spec, options, &prompt)
                }
            }
        }
        HarnessKind::Native => {
            let mut opts = options.clone();
            opts.resolve_key();
            if opts.resolve_model_host().is_err() {
                return None;
            }
            if opts.auth_error.is_some() {
                return None;
            }
            if opts.provider.is_some() && opts.api_key.is_none() {
                return None;
            }
            opts.request_timeout = TITLE_TIMEOUT;
            opts.apply_thinking_effort(Some(ThinkingEffort::Off));
            let messages = [Message::system(SYSTEM_PROMPT), Message::user(excerpt)];
            let candidates: Vec<String> = match opts.provider {
                Some(CloudProvider::Anthropic)
                    if opts.model.starts_with("claude-opus-5-5") || opts.model.starts_with("claude-sonnet-5-5") =>
                {
                    vec!["claude-haiku-5-5".to_owned(), opts.model.clone()]
                }
                _ => vec![opts.model.clone()],
            };
            let cancel = AtomicBool::new(false);
            for model in candidates {
                let client = Client::new(&opts.base_url, &model, opts.api_key.clone(), TITLE_TIMEOUT, opts.wire())
                    .with_subscription_auth(opts.subscription_auth)
                    .with_tools_context(tasuke_models::ToolsConfig::default(), false, false, (1440, 900));
                let mut body = client.body(&messages, &[], Tokens(48), &opts.request_params, false);
                if let Some(obj) = body.as_object_mut() {
                    obj.remove("tools");
                }
                if let Ok(reply) = client.chat(&body, &cancel, &mut |_| {}, &mut |_| {})
                    && let Some(title) = sanitize_title(&reply.content)
                {
                    return Some(title);
                }
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    use super::*;

    #[test]
    fn sanitize_title_strips_quotes_prefixes_and_punctuation() {
        assert_eq!(sanitize_title(r#"  "Session Naming Convention"  "#).as_deref(), Some("Session Naming Convention"));
        assert_eq!(sanitize_title("Title: Fix PipeWire Audio.\nExtra line").as_deref(), Some("Fix PipeWire Audio"));
        assert_eq!(sanitize_title("### - `Bluetooth Audio Pairing:`").as_deref(), Some("Bluetooth Audio Pairing"));
        assert_eq!(sanitize_title("a"), None);
        assert_eq!(sanitize_title("   "), None);
    }

    #[test]
    fn generate_title_uses_native_http_endpoint_without_tools() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(sock.try_clone().unwrap());
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut buf = vec![0u8; len];
            let _ = reader.read_exact(&mut buf);
            let parsed: serde_json::Value = serde_json::from_slice(&buf).unwrap();
            assert!(parsed.get("tools").is_none(), "title call must stay tool-free: {parsed}");
            let sse = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"\\\"Title: Session Autonaming Status.\\\"\"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n",
            );
            let _ = write!(
                sock,
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}",
                sse.len()
            );
        });
        let opts = Options::new(format!("http://{addr}/v1"), "gemma-4-12b");
        let title = generate_title(&opts, "is the naming convention fixed?", Some("No, it uses the heuristic."));
        assert_eq!(title.as_deref(), Some("Session Autonaming Status"));
    }
}

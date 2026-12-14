//! OpenAI's Responses API (`POST /v1/responses`, streamed): Tasuke's
//! conversation as input items, and the response's events as a reply.
//!
//! Nothing is stored at OpenAI (`store: false`): each request carries the
//! conversation, and the model's own output items go back as they came,
//! its reasoning encrypted (`reasoning.encrypted_content`) so it carries
//! over between steps without OpenAI keeping it.

use serde_json::{Map, Value, json};
use tasuke_models::OpenAiToolsConfig;

use crate::chat::{Content, Message, Part, Role};
use crate::ids::Tokens;
use crate::llm::{Accumulator, Delta, StreamFailure, base64};
use crate::provider::Wire;
use crate::provider_tools;

/// Output room: reasoning comes out of it.
const MAX_OUTPUT_TOKENS: u64 = 32_000;

/// GPT-5 and later, and the o-series, reason; they take `reasoning`.
fn reasons(model: &str) -> bool {
    let m = model.trim_start_matches("gpt-");
    m.split(['-', '.']).next().and_then(|v| v.parse::<u32>().ok()).is_some_and(|v| v >= 5)
        || (model.starts_with('o') && model[1..].starts_with(|c: char| c.is_ascii_digit()))
}

#[cfg(test)]
pub(crate) fn body(
    model: &str,
    messages: &[Message],
    tools: &[Value],
    max_tokens: Tokens,
    params: &Map<String, Value>,
) -> Value {
    let no_builtins = OpenAiToolsConfig { web_search: false, ..OpenAiToolsConfig::default() };
    body_with_tools(model, messages, tools, max_tokens, params, false, &no_builtins, (1440, 900), false, true)
}

#[cfg(test)]
pub(crate) fn body_with_options(
    model: &str,
    messages: &[Message],
    tools: &[Value],
    max_tokens: Tokens,
    params: &Map<String, Value>,
    subscription_sharing: bool,
) -> Value {
    let no_builtins = OpenAiToolsConfig { web_search: false, ..OpenAiToolsConfig::default() };
    body_with_tools(
        model,
        messages,
        tools,
        max_tokens,
        params,
        subscription_sharing,
        &no_builtins,
        (1440, 900),
        false,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn body_with_tools(
    model: &str,
    messages: &[Message],
    tools: &[Value],
    max_tokens: Tokens,
    params: &Map<String, Value>,
    subscription_sharing: bool,
    openai_tools: &OpenAiToolsConfig,
    screen: (u32, u32),
    desktop_active: bool,
    act: bool,
) -> Value {
    let instructions: Vec<String> = messages
        .iter()
        .filter(|m| m.role == Role::System)
        .map(|m| m.content.text())
        .filter(|t| !t.is_empty())
        .collect();
    let mut input = Vec::new();
    for m in messages.iter().filter(|m| m.role != Role::System) {
        match m.role {
            Role::User => {
                let content = user_content(&m.content);
                if !content.is_empty() {
                    input.push(json!({"role": "user", "content": content}));
                }
            }
            Role::Tool => {
                if let Some(wire_out) = &m.wire_output {
                    input.push(wire_out.clone());
                } else {
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": m.tool_call_id.as_ref().map(|i| i.as_str()).unwrap_or("call"),
                        "output": m.content.text(),
                    }));
                }
            }
            Role::Assistant => input.extend(assistant_items(m)),
            Role::System => unreachable!("filtered"),
        }
    }
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    if !instructions.is_empty() {
        body.insert("instructions".into(), json!(instructions.join("\n\n")));
    }
    body.insert("input".into(), Value::Array(input));
    body.insert("stream".into(), json!(true));
    body.insert("store".into(), json!(false));
    // OpenAI's ChatGPT subscription token-sharing route rejects `max_output_tokens`
    // (`subscription_sharing_unsupported_capability`); omit it for OAuth plan usage.
    if !subscription_sharing {
        body.insert("max_output_tokens".into(), json!(max_tokens.0.max(MAX_OUTPUT_TOKENS)));
    }
    let mut all_tools: Vec<Value> = tools.iter().filter_map(tool).collect();
    // Also cover callers outside the turn loop, before building includes or resolving MCP tokens.
    let effective = openai_tools.for_model(model, subscription_sharing);
    let (builtins, extra_includes) = provider_tools::openai_builtin_tools(&effective, screen, desktop_active, act);
    all_tools.extend(builtins);
    if !all_tools.is_empty() {
        body.insert("tools".into(), Value::Array(all_tools));
        body.insert("parallel_tool_calls".into(), json!(true));
    }
    let mut includes: Vec<&str> = Vec::new();
    if reasons(model) {
        let mut reasoning = json!({"summary": "auto"});
        if let Some(effort) = params.get("effort").and_then(Value::as_str) {
            reasoning["effort"] = json!(effort);
        }
        body.insert("reasoning".into(), reasoning);
        includes.push("reasoning.encrypted_content");
    }
    for inc in extra_includes {
        if !includes.contains(&inc) {
            includes.push(inc);
        }
    }
    if !includes.is_empty() {
        body.insert("include".into(), json!(includes));
    }
    Value::Object(body)
}

/// Handle new model restrictions only when the error explicitly rejects an
/// offered built-in. Never drop functions or guess from a parameter error.
pub(crate) fn unsupported_tool(body: &Value, message: &str) -> Option<&'static tasuke_models::ToolSpec> {
    let tools = body.get("tools")?.as_array()?;
    let message = message.to_ascii_lowercase();
    tasuke_models::OPENAI_TOOL_SPECS.iter().find(|spec| {
        let kind = match spec.id {
            "hosted_shell" => "shell",
            "computer_use" => "computer_use_preview",
            id => id,
        };
        tools.iter().any(|t| t["type"] == kind)
            && (message.contains(&format!("tool '{kind}' is not supported"))
                || message.contains(&format!("does not support the '{kind}' tool")))
    })
}

/// A tool's chat-completions schema as a Responses function tool.
fn tool(t: &Value) -> Option<Value> {
    let f = t.get("function")?;
    Some(json!({
        "type": "function",
        "name": f.get("name")?,
        "description": f.get("description").cloned().unwrap_or(json!("")),
        "parameters": f.get("parameters").cloned().unwrap_or(json!({"type": "object", "properties": {}})),
        "strict": false,
    }))
}

fn user_content(content: &Content) -> Vec<Value> {
    match content {
        Content::Text(t) if t.is_empty() => Vec::new(),
        Content::Text(t) => vec![json!({"type": "input_text", "text": t})],
        Content::Parts(parts) => {
            let mut out = Vec::new();
            for p in parts {
                match p {
                    Part::Text { text } if text.is_empty() => {}
                    Part::Text { text } => out.push(json!({"type": "input_text", "text": text})),
                    Part::Image { path } => out.push(match std::fs::read(path) {
                        Ok(bytes) => {
                            let mime = crate::vision::media_type_for(&bytes, path);
                            json!({"type": "input_image", "image_url": format!("data:{mime};base64,{}", base64(&bytes))})
                        }
                        Err(_) => json!({"type": "input_text", "text": "[an attached image that is no longer on disk]"}),
                    }),
                    Part::File { path, name, mime } => {
                        if mime == "application/pdf"
                            && let Ok(bytes) = std::fs::read(path)
                            && bytes.len() <= crate::chat::INLINE_PDF_LIMIT
                        {
                            out.push(json!({
                                "type": "input_file",
                                "filename": name,
                                "file_data": format!("data:application/pdf;base64,{}", base64(&bytes)),
                            }));
                            out.push(json!({
                                "type": "input_text",
                                "text": format!("[Attached PDF: {name} ({} bytes) at {}]", bytes.len(), path.display()),
                            }));
                        } else {
                            let text =
                                crate::chat::format_file_part_text(path, name, mime, crate::chat::INLINE_TEXT_LIMIT * 2);
                            out.push(json!({"type": "input_text", "text": text}));
                        }
                    }
                }
            }
            out
        }
    }
}

fn assistant_items(m: &Message) -> Vec<Value> {
    if let Some(raw) = m.raw.as_ref().filter(|r| r.wire == Wire::Responses) {
        // Unstored items can't be referred to by id; they go back whole.
        // Preserve `id` on `mcp_approval_request` because `mcp_approval_response`
        // references it via `approval_request_id`.
        return raw
            .items
            .iter()
            .map(|item| {
                let mut item = item.clone();
                if let Some(o) = item.as_object_mut() {
                    let kind = o.get("type").and_then(Value::as_str).unwrap_or("");
                    if kind != "mcp_approval_request" {
                        o.remove("id");
                    }
                    o.remove("status");
                }
                item
            })
            .collect();
    }
    let mut items = Vec::new();
    let text = m.content.text();
    if !text.trim().is_empty() {
        items.push(json!({"role": "assistant", "content": [{"type": "output_text", "text": text}]}));
    }
    for c in &m.tool_calls {
        items
            .push(json!({"type": "function_call", "call_id": c.id.as_str(), "name": c.name, "arguments": c.arguments}));
    }
    items
}

/// One streamed event.
pub(crate) fn feed(acc: &mut Accumulator, v: &Value) -> Result<Vec<Delta>, StreamFailure> {
    let mut out = Vec::new();
    let index = v.get("output_index").and_then(Value::as_u64).unwrap_or(0);
    match v.get("type").and_then(Value::as_str).unwrap_or("") {
        "response.output_item.added" => {
            let item = v.get("item").cloned().unwrap_or(json!({}));
            match item.get("type").and_then(Value::as_str).unwrap_or("") {
                "function_call" => {
                    let slot = acc.call_at(index);
                    slot.1 = item.get("call_id").and_then(Value::as_str).map(str::to_owned);
                    slot.2 = item.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                }
                "web_search_call" => out.push(Delta::Notice("Searching the web…".into())),
                "code_interpreter_call" => out.push(Delta::Notice("Running Python in OpenAI code interpreter…".into())),
                "image_generation_call" => out.push(Delta::Notice("Generating image…".into())),
                "file_search_call" => out.push(Delta::Notice("Searching OpenAI file stores…".into())),
                "mcp_call" => {
                    let srv = item.get("server_label").and_then(Value::as_str).unwrap_or("mcp");
                    let name = item.get("name").and_then(Value::as_str).unwrap_or("tool");
                    out.push(Delta::Notice(format!("Calling MCP tool {srv}/{name}…")));
                }
                "mcp_list_tools" => {
                    let srv = item.get("server_label").and_then(Value::as_str).unwrap_or("mcp");
                    out.push(Delta::Notice(format!("Listing tools on MCP server {srv}…")));
                }
                _ => {}
            }
        }
        "response.output_text.delta" => {
            let t = v.get("delta").and_then(Value::as_str).unwrap_or("");
            if !t.is_empty() {
                acc.reply.content.push_str(t);
                out.push(Delta::Text(t.to_owned()));
            }
        }
        "response.reasoning_summary_text.delta" => {
            let t = v.get("delta").and_then(Value::as_str).unwrap_or("");
            if !t.is_empty() {
                acc.reply.reasoning.push_str(t);
                out.push(Delta::Reasoning(t.to_owned()));
            }
        }
        "response.reasoning_summary_part.added" if !acc.reply.reasoning.is_empty() => {
            acc.reply.reasoning.push_str("\n\n");
        }
        "response.function_call_arguments.delta" => {
            let d = v.get("delta").and_then(Value::as_str).unwrap_or("").to_owned();
            acc.call_at(index).3.push_str(&d);
        }
        "response.output_item.done" => {
            let item = v.get("item").cloned().unwrap_or(json!({}));
            match item.get("type").and_then(Value::as_str).unwrap_or("") {
                "function_call" => {
                    let slot = acc.call_at(index);
                    if let Some(id) = item.get("call_id").and_then(Value::as_str) {
                        slot.1 = Some(id.to_owned());
                    }
                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                        slot.2 = name.to_owned();
                    }
                    if let Some(args) = item.get("arguments").and_then(Value::as_str) {
                        slot.3 = args.to_owned();
                    }
                }
                "local_shell_call" => {
                    let slot = acc.call_at(index);
                    slot.1 = item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    slot.2 = "__openai_local_shell".into();
                    slot.3 = item.get("action").cloned().unwrap_or(json!({})).to_string();
                }
                "shell_call" => {
                    let done_on_server = item.get("status").and_then(Value::as_str) == Some("completed")
                        && item.get("outputs").is_some();
                    if done_on_server {
                        out.push(Delta::Notice("Ran OpenAI hosted container shell.".into()));
                    } else if let Some(action) = item.get("action") {
                        let slot = acc.call_at(index);
                        slot.1 = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        slot.2 = "__openai_shell".into();
                        slot.3 = action.to_string();
                    }
                }
                "apply_patch_call" => {
                    let slot = acc.call_at(index);
                    slot.1 = item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    slot.2 = "__openai_apply_patch".into();
                    slot.3 = item.get("operation").cloned().unwrap_or(json!({})).to_string();
                }
                "computer_call" => {
                    let slot = acc.call_at(index);
                    slot.1 = item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    slot.2 = "__openai_computer".into();
                    slot.3 = item.get("action").cloned().unwrap_or(json!({})).to_string();
                }
                "mcp_approval_request" => {
                    let slot = acc.call_at(index);
                    slot.1 = item.get("id").and_then(Value::as_str).map(str::to_owned);
                    slot.2 = "__openai_mcp_approval".into();
                    slot.3 = json!({
                        "server_label": item.get("server_label").and_then(Value::as_str).unwrap_or("mcp"),
                        "name": item.get("name").and_then(Value::as_str).unwrap_or("tool"),
                        "arguments": item.get("arguments").and_then(Value::as_str).unwrap_or(""),
                    })
                    .to_string();
                }
                "web_search_call" => {
                    if let Some(q) = item
                        .pointer("/action/query")
                        .or_else(|| item.pointer("/action/queries/0"))
                        .and_then(Value::as_str)
                        .filter(|q| !q.is_empty())
                    {
                        out.push(Delta::Notice(format!("Searched the web: {q}")));
                    }
                }
                "image_generation_call" => {
                    if let Some(b64) = item.get("result").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        let id = item.get("id").and_then(Value::as_str).unwrap_or("img").to_owned();
                        acc.reply.generated_images.push((id, b64.to_owned()));
                    }
                }
                _ => {}
            }
            acc.raw.insert(index, item);
        }
        "response.completed" | "response.incomplete" => {
            let r = v.get("response").cloned().unwrap_or(json!({}));
            if let Some(u) = r.get("usage") {
                let n = |p: &str| u.pointer(p).and_then(Value::as_u64);
                if let Some(i) = n("/input_tokens") {
                    acc.reply.prompt_tokens = Tokens(i);
                }
                if let Some(c) = n("/input_tokens_details/cached_tokens") {
                    acc.reply.cached_tokens = Tokens(c);
                }
                if let Some(o) = n("/output_tokens") {
                    acc.reply.completion_tokens = Tokens(o);
                }
            }
            let cut = r.pointer("/incomplete_details/reason").and_then(Value::as_str) == Some("max_output_tokens");
            acc.reply.finish_reason = Some(
                if cut {
                    "length"
                } else if acc.calls.is_empty() {
                    "stop"
                } else {
                    "tool_calls"
                }
                .to_owned(),
            );
        }
        "response.failed" => {
            let e = v.pointer("/response/error").cloned().unwrap_or(json!({}));
            return Err(failure(&e));
        }
        "error" => return Err(failure(v)),
        _ => {}
    }
    Ok(out)
}

fn failure(e: &Value) -> StreamFailure {
    let code = e.get("code").and_then(Value::as_str).unwrap_or("");
    let status = match code {
        "rate_limit_exceeded" | "insufficient_quota" | "subscription_sharing_usage_limit_exceeded" => 429,
        "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable" => 503,
        "server_error" => 500,
        "invalid_api_key" | "subscription_sharing_invalid_user" => 401,
        "subscription_sharing_user_not_eligible"
        | "subscription_sharing_route_not_supported"
        | "chatpass_v2_scope_not_authorized"
        | "chatpass_v2_invalid_authorization_context" => 403,
        "context_length_exceeded" | "subscription_sharing_unsupported_capability" => 400,
        _ => 500,
    };
    let base = e.get("message").and_then(Value::as_str).filter(|m| !m.is_empty()).unwrap_or(code).to_owned();
    let message = match code {
        "subscription_sharing_usage_limit_exceeded" => {
            format!("ChatGPT plan usage limit reached ({code}): {base} — check ChatGPT Settings → Usage.")
        }
        "subscription_sharing_unsupported_capability" => {
            if let Some(param) = e.get("param").and_then(Value::as_str).filter(|p| !p.is_empty()) {
                format!("{code} ({param}): {base}")
            } else {
                format!("{code}: {base}")
            }
        }
        _ => base,
    };
    StreamFailure { status, message }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::WireCall;
    use crate::ids::CallId;
    use crate::provider::RawTurn;
    use std::time::Instant;

    fn schema() -> Value {
        json!({"type": "function", "function": {"name": "run_command", "description": "Run a command.",
               "parameters": {"type": "object", "properties": {"command": {"type": "string"}}}}})
    }

    #[test]
    fn only_explicitly_rejected_builtins_are_paused() {
        let body = json!({"tools": [{"type": "function"}, {"type": "shell"}]});
        assert_eq!(unsupported_tool(&body, "Tool 'shell' is not supported").unwrap().id, "hosted_shell");
        assert!(unsupported_tool(&body, "Tool 'function' is not supported").is_none());
        assert!(unsupported_tool(&body, "Tool 'web_search' is not supported").is_none());
        assert!(unsupported_tool(&body, "Invalid parameter for tool 'shell'").is_none());
    }

    #[test]
    fn the_conversation_becomes_input_items() {
        let mut call = Message::assistant("");
        call.tool_calls = vec![WireCall {
            id: CallId::new("call_7"),
            name: "run_command".into(),
            arguments: r#"{"command":"df"}"#.into(),
        }];
        let messages = vec![
            Message::system("You are Tasuke."),
            Message::user("Disk?"),
            call,
            Message::tool(CallId::new("call_7"), "100%"),
        ];
        let b = body("gpt-6-luna", &messages, &[schema()], Tokens(4096), &Map::new());
        assert_eq!(b["instructions"], "You are Tasuke.");
        assert_eq!(b["store"], false);
        assert_eq!(b["include"], json!(["reasoning.encrypted_content"]));
        let input = b["input"].as_array().expect("input");
        assert_eq!(input[0], json!({"role": "user", "content": [{"type": "input_text", "text": "Disk?"}]}));
        assert_eq!(
            input[1],
            json!({"type": "function_call", "call_id": "call_7", "name": "run_command", "arguments": r#"{"command":"df"}"#})
        );
        assert_eq!(input[2], json!({"type": "function_call_output", "call_id": "call_7", "output": "100%"}));
        assert_eq!(b["tools"][0]["name"], "run_command");
        assert!(reasons("gpt-6.1-terra") && reasons("o4-mini") && !reasons("gpt-4o"));
    }

    #[test]
    fn its_own_items_go_back_without_ids() {
        let mut m = Message::assistant("");
        m.raw = Some(RawTurn {
            wire: Wire::Responses,
            model: "gpt-6-luna".into(),
            items: vec![json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "gAAA"})],
        });
        assert_eq!(assistant_items(&m), vec![json!({"type": "reasoning", "summary": [], "encrypted_content": "gAAA"})]);
    }

    #[test]
    fn a_stream_with_reasoning_text_and_a_call_is_one_reply() {
        let mut acc = Accumulator::new(Wire::Responses, Instant::now());
        let events = [
            json!({"type": "response.output_item.added", "output_index": 0, "item": {"type": "reasoning", "id": "rs_1"}}),
            json!({"type": "response.reasoning_summary_text.delta", "output_index": 0, "delta": "Check the disk."}),
            json!({"type": "response.output_item.done", "output_index": 0, "item": {"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "gAAA"}}),
            json!({"type": "response.output_item.added", "output_index": 1, "item": {"type": "message", "id": "msg_1"}}),
            json!({"type": "response.output_text.delta", "output_index": 1, "delta": "Looking."}),
            json!({"type": "response.output_item.done", "output_index": 1, "item": {"type": "message", "id": "msg_1", "role": "assistant", "content": [{"type": "output_text", "text": "Looking."}]}}),
            json!({"type": "response.output_item.added", "output_index": 2, "item": {"type": "function_call", "id": "fc_1", "call_id": "call_9", "name": "run_command", "arguments": ""}}),
            json!({"type": "response.function_call_arguments.delta", "output_index": 2, "delta": "{\"command\":"}),
            json!({"type": "response.function_call_arguments.delta", "output_index": 2, "delta": "\"df\"}"}),
            json!({"type": "response.output_item.done", "output_index": 2, "item": {"type": "function_call", "id": "fc_1", "call_id": "call_9", "name": "run_command", "arguments": "{\"command\":\"df\"}"}}),
            json!({"type": "response.completed", "response": {"usage": {"input_tokens": 1200, "input_tokens_details": {"cached_tokens": 1000}, "output_tokens": 55}}}),
        ];
        let mut deltas = Vec::new();
        for e in &events {
            deltas.extend(acc.feed(e).ok().expect("no failure"));
        }
        let r = acc.finish();
        assert_eq!(deltas, vec![Delta::Reasoning("Check the disk.".into()), Delta::Text("Looking.".into())]);
        assert_eq!(r.calls.len(), 1);
        assert_eq!(r.calls[0].id.as_str(), "call_9");
        assert_eq!(r.calls[0].arguments, r#"{"command":"df"}"#);
        assert_eq!(r.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!((r.prompt_tokens, r.cached_tokens, r.completion_tokens), (Tokens(1200), Tokens(1000), Tokens(55)));
        assert_eq!(r.raw.expect("items").len(), 3);
    }

    #[test]
    fn a_failed_response_says_why() {
        let mut acc = Accumulator::new(Wire::Responses, Instant::now());
        let e = acc
            .feed(&json!({"type": "response.failed", "response": {"error": {"code": "rate_limit_exceeded", "message": "Slow down"}}}))
            .expect_err("a failure");
        assert_eq!((e.status, e.message.as_str()), (429, "Slow down"));
    }

    #[test]
    fn chatgpt_subscription_body_omits_max_output_tokens() {
        let msgs = vec![Message::system("Be helpful."), Message::user("Hi")];
        let b = body_with_options("gpt-6.2-sol", &msgs, &[schema()], Tokens(8192), &Map::new(), true);
        assert!(b.get("max_output_tokens").is_none(), "subscription route rejects max_output_tokens");
        assert_eq!(b["store"], false);
        assert_eq!(b["stream"], true);
        assert_eq!(b["instructions"], "Be helpful.");
    }

    #[test]
    fn openai_builtin_tools_stream_and_replay_wire_outputs() {
        let mut cfg = OpenAiToolsConfig::default();
        cfg.web_search = true;
        cfg.code_interpreter = true;
        cfg.apply_patch = true;
        cfg.local_shell = true;
        let msgs = vec![
            Message::system("Help."),
            Message::user("Search and patch"),
            Message::tool_with_wire(
                CallId::new("call_p1"),
                "Patched.",
                json!({"type": "apply_patch_call_output", "call_id": "call_p1", "status": "completed", "output": "Patched."}),
            ),
        ];
        let b = body_with_tools("gpt-6-luna", &msgs, &[schema()], Tokens(4096), &Map::new(), false, &cfg, (1440, 900), false, true);
        let types: Vec<&str> = b["tools"].as_array().unwrap().iter().filter_map(|t| t["type"].as_str()).collect();
        assert!(types.contains(&"web_search"));
        assert!(types.contains(&"code_interpreter"));
        assert!(types.contains(&"local_shell"));
        assert!(types.contains(&"apply_patch"));
        let inc = b["include"].as_array().unwrap();
        assert!(inc.contains(&json!("web_search_call.action.sources")));
        assert!(inc.contains(&json!("code_interpreter_call.outputs")));
        assert_eq!(b["input"][1]["type"], "apply_patch_call_output");

        let mut acc = Accumulator::new(Wire::Responses, Instant::now());
        let events = [
            json!({"type": "response.output_item.added", "output_index": 0, "item": {"type": "web_search_call", "id": "ws_1"}}),
            json!({"type": "response.output_item.done", "output_index": 0, "item": {"type": "web_search_call", "id": "ws_1", "action": {"type": "search", "query": "WoW Forever legacy points"}}}),
            json!({"type": "response.output_item.done", "output_index": 1, "item": {"type": "apply_patch_call", "call_id": "call_p2", "operation": {"type": "update_file", "path": "a.txt", "diff": "@@\n-a\n+b\n"}}}),
            json!({"type": "response.output_item.done", "output_index": 2, "item": {"type": "image_generation_call", "id": "ig_1", "result": "iVBORw0KGgo="}}),
            json!({"type": "response.completed", "response": {"usage": {"input_tokens": 100, "output_tokens": 20}}}),
        ];
        let mut notices = Vec::new();
        for e in &events {
            for d in acc.feed(e).unwrap() {
                if let Delta::Notice(n) = d {
                    notices.push(n);
                }
            }
        }
        let r = acc.finish();
        assert!(notices.iter().any(|n| n.contains("WoW Forever legacy points")), "{notices:?}");
        assert_eq!(r.calls.len(), 1);
        assert_eq!(r.calls[0].name, "__openai_apply_patch");
        assert_eq!(r.calls[0].id.as_str(), "call_p2");
        assert_eq!(r.generated_images.len(), 1);
    }
}

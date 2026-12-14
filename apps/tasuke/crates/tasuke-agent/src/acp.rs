//! Official Google Antigravity Agent Client Protocol (ACP) turn runner.
//!
//! When `CloudProvider::Google` (`Wire::Acp`) is selected, Tasuke delegates the
//! entire turn to the unmodified official `antigravity acp --stdio` binary over
//! standard ACP JSON-RPC rather than calling Google's HTTP endpoints from
//! `tasuke-agent`. Tasuke identifies itself honestly via `clientInfo: { name:
//! "tasuke", ... }`, never accesses Google OAuth tokens, and surfaces
//! `session/request_permission` requests through Tasuke's native approval cards.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tasuke_models::{Paths, PermissionMode, acp as acp_model};

use crate::agent::Control;
use crate::chat::Message;
use crate::event::{Approval, Decision, Event, FinishReason, Level, ToolCall, ToolOutput, ToolStatus, Usage};
use crate::harness::WrapperSpec;
use crate::ids::{CallId, Timestamp, TurnNumber};
use crate::memory::Memory;
use crate::options::{Options, home_dir};
use crate::session::{Record, Session, SessionTurnLock, Writer};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const CANCEL_GRACE: Duration = Duration::from_millis(500);
const SHUTDOWN_GRACE: Duration = Duration::from_millis(400);

struct AcpOut<'a> {
    ctl: &'a Control,
    writer: Option<Writer>,
    turn: TurnNumber,
    pending: Option<Event>,
    resolved_model: Option<String>,
    lock: Option<SessionTurnLock>,
}

impl AcpOut<'_> {
    fn send(&mut self, event: Event) {
        self.ctl.send(event.clone());
        match (&mut self.pending, &event) {
            (Some(Event::TextDelta { text: a }), Event::TextDelta { text: b }) => a.push_str(b),
            (Some(Event::ReasoningDelta { text: a }), Event::ReasoningDelta { text: b }) => a.push_str(b),
            _ => {
                self.flush();
                if matches!(event, Event::TextDelta { .. } | Event::ReasoningDelta { .. }) {
                    self.pending = Some(event);
                } else {
                    self.record(&Record::Event { turn: self.turn, event });
                }
            }
        }
    }

    fn flush(&mut self) {
        if let Some(e) = self.pending.take() {
            self.record(&Record::Event { turn: self.turn, event: e });
        }
    }

    fn record(&mut self, record: &Record) {
        if let Some(w) = &mut self.writer
            && let Err(e) = w.append(record)
        {
            log::warn!("tasuke(acp): writing the session: {e}");
            self.writer = None;
        }
    }

    /// End the turn after writing and syncing `TurnFinished` and releasing the session lock.
    fn finish(mut self, reason: FinishReason, usage: Usage) {
        let resolved_model = self.resolved_model.take();
        let event = Event::TurnFinished { reason, usage, decode_tps: None, resolved_model };
        self.flush();
        self.record(&Record::Event { turn: self.turn, event: event.clone() });
        if let Some(w) = &mut self.writer {
            let _ = w.sync();
        }
        let AcpOut { ctl, writer, lock, .. } = self;
        drop(writer);
        drop(lock);
        ctl.send(event);
    }
}

struct AcpProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Value>,
    reader: Option<std::thread::JoinHandle<()>>,
    next_id: u64,
}

impl AcpProcess {
    fn spawn(spec: WrapperSpec, paths: &Paths, bypass_permissions: bool) -> Result<Self, String> {
        let mut cmd = spec.build_command(paths, bypass_permissions)?;
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|e| format!("starting {} ACP server: {e}", spec.display_name))?;
        let stdin = child.stdin.take().ok_or_else(|| "missing stdin pipe".to_owned())?;
        let stdout = child.stdout.take().ok_or_else(|| "missing stdout pipe".to_owned())?;
        let (tx, rx) = mpsc::channel::<Value>();
        let reader = std::thread::Builder::new()
            .name("tasuke-acp-read".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(v) = serde_json::from_str::<Value>(trimmed)
                        && tx.send(v).is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|e| format!("spawning ACP reader thread: {e}"))?;
        Ok(Self { child, stdin: Some(stdin), rx, reader: Some(reader), next_id: 1 })
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn write_json(&mut self, v: &Value) -> Result<(), String> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err("ACP server stdin already closed".into());
        };
        let line = format!("{v}\n");
        stdin.write_all(line.as_bytes()).map_err(|e| format!("writing to ACP server: {e}"))?;
        stdin.flush().map_err(|e| format!("flushing ACP server: {e}"))
    }

    fn call(&mut self, method: &str, params: Value, ctl: &Control, timeout: Duration) -> Result<Value, RpcError> {
        let id = self.alloc_id();
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.write_json(&req).map_err(RpcError::Transport)?;
        let deadline = Instant::now() + timeout;
        loop {
            if ctl.cancelled() {
                return Err(RpcError::Cancelled);
            }
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                return Err(RpcError::Transport(format!("ACP {method} timed out")));
            };
            match self.rx.recv_timeout(rem.min(POLL_INTERVAL)) {
                Ok(msg) => {
                    if msg.get("id").and_then(Value::as_u64) == Some(id) {
                        if let Some(err) = msg.get("error") {
                            let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
                            let message = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("ACP request failed")
                                .to_owned();
                            return Err(RpcError::Server { code, message });
                        }
                        return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(RpcError::Transport(format!("ACP server closed before answering {method}")));
                }
            }
        }
    }

    fn shutdown(mut self) {
        // Close stdin first so the ACP server sees EOF, then terminate the entire
        // process group (SIGTERM -> grace -> SIGKILL) so no helper subprocesses survive.
        drop(self.stdin.take());
        acp_model::terminate_process_group(&mut self.child, SHUTDOWN_GRACE);
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
    }
}

enum RpcError {
    Cancelled,
    Transport(String),
    Server { code: i64, message: String },
}

/// Run one user turn through an external ACP wrapper harness described by [`WrapperSpec`].
pub(crate) fn run(
    spec: WrapperSpec,
    session: &Session,
    text: &str,
    options: Options,
    ctl: &Control,
    lock: Option<SessionTurnLock>,
) {
    let (_history, last) = session.history().unwrap_or_else(|_| (Vec::new(), TurnNumber(0)));
    let turn = last.next();
    let writer = match Writer::open(session) {
        Ok(w) => Some(w),
        Err(e) => {
            ctl.send(Event::Notice { level: Level::Warning, text: format!("This conversation can't be saved: {e}") });
            None
        }
    };
    let mut out = AcpOut { ctl, writer, turn, pending: None, resolved_model: None, lock };
    let attachments = crate::session::stage_attachments(&session.files_dir(), turn, &options.attachments);
    let mut options = options;
    options.attachments = attachments.clone();
    out.record(&Record::User { turn, text: text.to_owned(), attachments: attachments.clone(), at: Timestamp::now() });
    out.send(Event::TurnStarted {
        turn,
        provider: options.provider,
        model: (!options.model.is_empty()).then(|| options.model.clone()),
    });

    let (reason, assistant_text) = run_inner(spec, session, text, &options, ctl, &mut out);
    if !assistant_text.trim().is_empty() {
        let user_msg = if attachments.is_empty() {
            Message::user(text.to_owned())
        } else {
            let mut parts = Vec::new();
            if !text.is_empty() {
                parts.push(crate::chat::Part::Text { text: text.to_owned() });
            }
            for att in &attachments {
                if att.is_image() {
                    parts.push(crate::chat::Part::Image { path: att.path.clone() });
                } else {
                    parts.push(crate::chat::Part::File {
                        path: att.path.clone(),
                        name: att.name.clone(),
                        mime: att.mime.clone(),
                    });
                }
            }
            Message::new(crate::chat::Role::User, crate::chat::Content::Parts(parts))
        };
        out.record(&Record::Message { message: user_msg });
        out.record(&Record::Message { message: Message::assistant(assistant_text) });
    }
    out.finish(reason, Usage::default());
}

fn run_inner(
    spec: WrapperSpec,
    session: &Session,
    text: &str,
    options: &Options,
    ctl: &Control,
    out: &mut AcpOut<'_>,
) -> (FinishReason, String) {
    if spec.find_binary().is_none() {
        out.send(Event::Error {
            text: spec.install_hint.into(),
            retryable: false,
        });
        return (FinishReason::Failed, String::new());
    }

    let paths = Paths {
        config_dir: Paths::from_env().config_dir,
        data_dir: options.data_dir.path().to_path_buf(),
        runtime_dir: Paths::from_env().runtime_dir,
    };

    let perm_mode = options.effective_permission_mode();
    let bypass_permissions = spec.should_pass_bypass_flag(options.act, perm_mode);
    let mut proc = match AcpProcess::spawn(spec, &paths, bypass_permissions) {
        Ok(p) => p,
        Err(e) => {
            out.send(Event::Error { text: e, retryable: true });
            return (FinishReason::Failed, String::new());
        }
    };

    // 1. Honest ACP initialize handshake (`clientInfo.name = "tasuke"`).
    let init_id = proc.alloc_id();
    let init_req = acp_model::initialize_request(init_id);
    if let Err(e) = proc.write_json(&init_req) {
        proc.shutdown();
        out.send(Event::Error { text: e, retryable: true });
        return (FinishReason::Failed, String::new());
    }
    let init_deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    loop {
        if ctl.cancelled() {
            proc.shutdown();
            return (FinishReason::Cancelled, String::new());
        }
        let Some(rem) = init_deadline.checked_duration_since(Instant::now()) else {
            proc.shutdown();
            out.send(Event::Error { text: "Antigravity ACP server timed out during initialize".into(), retryable: true });
            return (FinishReason::Failed, String::new());
        };
        match proc.rx.recv_timeout(rem.min(POLL_INTERVAL)) {
            Ok(msg) if msg.get("id").and_then(Value::as_u64) == Some(init_id) => {
                if let Some(err) = msg.get("error") {
                    let m = err.get("message").and_then(Value::as_str).unwrap_or("initialize failed");
                    proc.shutdown();
                    out.send(Event::Error { text: format!("Antigravity ACP initialize failed: {m}"), retryable: false });
                    return (FinishReason::Failed, String::new());
                }
                break;
            }
            Ok(_) => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                proc.shutdown();
                out.send(Event::Error { text: "Antigravity ACP server exited during initialize".into(), retryable: true });
                return (FinishReason::Failed, String::new());
            }
        }
    }

    // 2. Resume existing ACP session for this conversation, or start a new one.
    let cwd: PathBuf = options
        .working_dir
        .clone()
        .filter(|d| d.is_dir())
        .unwrap_or_else(home_dir);
    let cwd_str = cwd.display().to_string();
    let mcp_servers: Vec<Value> = if spec.capabilities.stdio_mcp_servers {
        crate::mcp_bridge::acp_mcp_server_entry(options).into_iter().collect()
    } else {
        Vec::new()
    };

    let mut acp_session_id = None;
    if let Some(existing_id) = session.acp_session_id() {
        let load_params = json!({
            "sessionId": existing_id,
            "cwd": cwd_str,
            "mcpServers": mcp_servers,
        });
        match proc.call("session/load", load_params, ctl, HANDSHAKE_TIMEOUT) {
            Ok(res) => {
                out.resolved_model = acp_model::parse_session_models(&res).1;
                acp_session_id = Some(existing_id);
            }
            Err(RpcError::Cancelled) => {
                proc.shutdown();
                return (FinishReason::Cancelled, String::new());
            }
            Err(_) => {
                // Fall back cleanly to creating a fresh ACP session.
            }
        }
    }

    if acp_session_id.is_none() {
        let append_context = build_appended_context(options, !mcp_servers.is_empty());
        let mut new_params = json!({
            "cwd": cwd_str,
            "mcpServers": mcp_servers,
        });
        if spec.capabilities.system_prompt_append && !append_context.is_empty() {
            new_params["_meta"] = json!({
                "antigravity": {
                    "systemPrompt": {
                        "append": append_context,
                    }
                }
            });
        }
        match proc.call("session/new", new_params, ctl, HANDSHAKE_TIMEOUT) {
            Ok(res) => {
                let Some(sid) = res
                    .get("sessionId")
                    .or_else(|| res.get("session_id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                else {
                    proc.shutdown();
                    out.send(Event::Error {
                        text: "Antigravity ACP returned no sessionId".into(),
                        retryable: false,
                    });
                    return (FinishReason::Failed, String::new());
                };
                out.record(&Record::AcpSession { session_id: sid.to_owned(), at: Timestamp::now() });
                out.resolved_model = acp_model::parse_session_models(&res).1;
                acp_session_id = Some(sid.to_owned());
            }
            Err(RpcError::Cancelled) => {
                proc.shutdown();
                return (FinishReason::Cancelled, String::new());
            }
            Err(RpcError::Server { code, message }) => {
                proc.shutdown();
                let friendly = if code == -32000 || message.to_ascii_lowercase().contains("auth") {
                    "Not signed in to Google (Antigravity ACP). Run `tasuke account login google` or connect Google in Models.".to_owned()
                } else {
                    format!("Antigravity ACP session/new failed: {message}")
                };
                out.send(Event::Error { text: friendly, retryable: false });
                return (FinishReason::Failed, String::new());
            }
            Err(RpcError::Transport(e)) => {
                proc.shutdown();
                out.send(Event::Error { text: e, retryable: true });
                return (FinishReason::Failed, String::new());
            }
        }
    }

    let acp_sid = acp_session_id.expect("acp_session_id set above");

    // 2b. Align the wrapped agent's ACP execution mode with Tasuke's Act / PermissionMode.
    if spec.capabilities.session_modes {
        let acp_mode_id = spec.acp_mode_id(options.act, perm_mode);
        let set_mode_params = json!({
            "sessionId": acp_sid,
            "modeId": acp_mode_id,
        });
        if let Err(RpcError::Cancelled) = proc.call("session/set_mode", set_mode_params, ctl, HANDSHAKE_TIMEOUT) {
            proc.shutdown();
            return (FinishReason::Cancelled, String::new());
        }
    }

    // 3. Optional model selection (only when user picked a specific model id).
    let model = options.model.trim();
    if !model.is_empty() && model != spec.default_model_slug {
        let set_params = json!({
            "sessionId": acp_sid,
            "modelId": model,
        });
        match proc.call("session/set_model", set_params, ctl, HANDSHAKE_TIMEOUT) {
            Ok(res) => out.resolved_model = acp_model::parse_session_models(&res).1.or_else(|| Some(model.to_owned())),
            Err(error) => {
                // Never credit a rejected selection with the answer.
                out.resolved_model.get_or_insert_with(|| spec.default_model_slug.to_owned());
                if let RpcError::Server { message, .. } = error {
                    out.send(Event::Notice {
                        level: Level::Warning,
                        text: format!("Antigravity kept its current model (could not select {model}: {message})."),
                    });
                }
            }
        }
    }

    // 4. Build prompt content blocks (text + user attachments + optional read-only vision frame).
    let mut prompt_blocks: Vec<Value> = Vec::new();
    let base_text = if text.trim().is_empty() && !options.attachments.is_empty() {
        "See the attached file(s)."
    } else {
        text
    };
    prompt_blocks.push(json!({"type": "text", "text": base_text}));
    for att in &options.attachments {
        if att.is_image() {
            match std::fs::read(&att.path) {
                Ok(bytes) => {
                    let mime = crate::vision::media_type_for(&bytes, &att.path);
                    prompt_blocks.push(json!({
                        "type": "text",
                        "text": format!("[Attached image: {} ({}, {} bytes) at {}]", att.name, mime, bytes.len(), att.path.display()),
                    }));
                    prompt_blocks.push(json!({
                        "type": "image",
                        "data": crate::llm::base64(&bytes),
                        "mimeType": mime,
                    }));
                }
                Err(_) => {
                    prompt_blocks.push(json!({
                        "type": "text",
                        "text": format!("[Attached image {} is no longer on disk at {}]", att.name, att.path.display()),
                    }));
                }
            }
        } else {
            let formatted = crate::chat::format_file_part_text(
                &att.path,
                &att.name,
                &att.mime,
                crate::chat::INLINE_TEXT_LIMIT,
            );
            prompt_blocks.push(json!({
                "type": "text",
                "text": formatted,
            }));
        }
    }
    if options.screen_vision
        && options.vision
        && options.vision_policy != crate::vision::VisionPolicy::Off
        && let Some(frame) = &options.preflight_frame
        && let Ok(encoded) = frame.encode_overview(options.vision_max_width, crate::vision::DEFAULT_JPEG_QUALITY)
    {
        prompt_blocks.push(json!({
            "type": "image",
            "data": crate::llm::base64(&encoded.bytes),
            "mimeType": "image/jpeg",
        }));
    }

    let prompt_id = proc.alloc_id();
    let prompt_req = json!({
        "jsonrpc": "2.0",
        "id": prompt_id,
        "method": "session/prompt",
        "params": {
            "sessionId": acp_sid,
            "prompt": prompt_blocks,
        }
    });
    if let Err(e) = proc.write_json(&prompt_req) {
        proc.shutdown();
        out.send(Event::Error { text: e, retryable: true });
        return (FinishReason::Failed, String::new());
    }

    // 5. Stream notifications, handle permission requests, and wait for prompt completion.
    let mut assistant_text = String::new();
    let mut announced_tools: HashSet<String> = HashSet::new();
    let mut cancel_deadline: Option<Instant> = None;
    let mut idle_deadline = Instant::now().checked_add(options.request_timeout);
    let wall_deadline = options.time_limit.and_then(|limit| Instant::now().checked_add(limit));

    let reason = loop {
        if ctl.cancelled() && cancel_deadline.is_none() {
            cancel_deadline = Some(Instant::now() + CANCEL_GRACE);
            send_session_cancel(&mut proc, &acp_sid);
        }
        if let Some(until) = cancel_deadline
            && Instant::now() >= until
        {
            break FinishReason::Cancelled;
        }
        if cancel_deadline.is_none()
            && let Some(timeout) = check_turn_timeout(Instant::now(), idle_deadline, wall_deadline)
        {
            send_session_cancel(&mut proc, &acp_sid);
            match timeout {
                TurnTimeout::Idle => {
                    out.send(Event::Error {
                        text: "Antigravity ACP turn timed out (no activity)".into(),
                        retryable: true,
                    });
                }
                TurnTimeout::WallClock => {
                    out.send(Event::Notice {
                        level: Level::Warning,
                        text: "Stopped at this request's time limit.".into(),
                    });
                }
            }
            break FinishReason::TimeLimit;
        }
        let msg = match proc.rx.recv_timeout(POLL_INTERVAL) {
            Ok(v) => {
                idle_deadline = Instant::now().checked_add(options.request_timeout);
                v
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if cancel_deadline.is_some() {
                    break FinishReason::Cancelled;
                }
                out.send(Event::Error {
                    text: "Antigravity ACP server disconnected before finishing the turn".into(),
                    retryable: true,
                });
                break FinishReason::Failed;
            }
        };

        // Final response to session/prompt.
        if msg.get("id").and_then(Value::as_u64) == Some(prompt_id) {
            if let Some(err) = msg.get("error") {
                let m = err.get("message").and_then(Value::as_str).unwrap_or("ACP prompt failed");
                out.send(Event::Error { text: format!("Antigravity ACP error: {m}"), retryable: false });
                break FinishReason::Failed;
            }
            let stop = msg
                .pointer("/result/stopReason")
                .or_else(|| msg.pointer("/result/stop_reason"))
                .and_then(Value::as_str)
                .unwrap_or("end_turn");
            break if stop == "cancelled" || cancel_deadline.is_some() {
                FinishReason::Cancelled
            } else {
                FinishReason::Answered
            };
        }

        // Incoming JSON-RPC method (notification or server->client request).
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            continue;
        };
        match method {
            "session/update" => {
                handle_session_update(&msg, &mut assistant_text, &mut announced_tools, out);
            }
            "session/request_permission" => {
                if let Some(req_id) = msg.get("id").cloned() {
                    handle_permission_request(
                        req_id,
                        msg.get("params").unwrap_or(&Value::Null),
                        options,
                        wall_deadline,
                        &mut proc,
                        &mut announced_tools,
                        out,
                    );
                    // Reset idle deadline after permission handling so time spent waiting
                    // for a user decision does not count as server inactivity.
                    idle_deadline = Instant::now().checked_add(options.request_timeout);
                }
            }
            _ => {
                // If the server sent a request (with an `id`), answer with JSON-RPC
                // Method Not Found so it doesn't stall waiting for a response.
                if let Some(req_id) = msg.get("id") {
                    let _ = proc.write_json(&json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": {
                            "code": -32601,
                            "message": format!("Method not found: {method}"),
                        }
                    }));
                }
            }
        }
    };

    proc.shutdown();
    (reason, assistant_text)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TurnTimeout {
    Idle,
    WallClock,
}

fn check_turn_timeout(
    now: Instant,
    idle_deadline: Option<Instant>,
    wall_deadline: Option<Instant>,
) -> Option<TurnTimeout> {
    if let Some(wall) = wall_deadline
        && now >= wall
    {
        return Some(TurnTimeout::WallClock);
    }
    if let Some(idle) = idle_deadline
        && now >= idle
    {
        return Some(TurnTimeout::Idle);
    }
    None
}

fn send_session_cancel(proc: &mut AcpProcess, session_id: &str) {
    let _ = proc.write_json(&json!({
        "jsonrpc": "2.0",
        "method": "session/cancel",
        "params": { "sessionId": session_id },
    }));
}

fn build_appended_context(options: &Options, mcp_attached: bool) -> String {
    let mut sections = Vec::new();
    if !options.act {
        sections.push(
            "Act is off (read-only mode): only inspect, explain, and answer questions. Do not modify files or run state-changing commands."
                .to_owned(),
        );
    }
    if mcp_attached {
        let mut note = "Tasuke's local MCP server (`tasuke`) is attached for Tasuke memory, Sekka skills, conversation search, and system usage.".to_owned();
        if options.fleet.is_some() && options.tools.generic.machines {
            note.push_str(
                " Fleet tools (`list_machines`, `machine_run`, `machine_read_file`, `machine_write_file`, `machine_edit_file`, `machine_dispatch`, `machine_session`) are also attached to inspect and act on the person's other Sekka machines.",
            );
        }
        sections.push(note);
    }
    if let Ok(mem) = Memory::load(&options.data_dir) {
        if let Some(pid) = options.project.as_deref()
            && let Some(proj) = mem.project(pid)
        {
            let block = crate::projects::project_context_block(proj);
            if !block.trim().is_empty() {
                sections.push(block);
            }
        }
        let mblock = mem.prompt_block_for(options.project.as_deref(), options.session.as_ref().map(|s| s.as_str()));
        if !mblock.trim().is_empty() {
            sections.push(mblock);
        }
    }
    sections.join("\n\n")
}

fn handle_session_update(
    msg: &Value,
    assistant_text: &mut String,
    announced_tools: &mut HashSet<String>,
    out: &mut AcpOut<'_>,
) {
    let update = msg
        .pointer("/params/update")
        .or_else(|| msg.get("params"))
        .unwrap_or(&Value::Null);
    let kind = update
        .get("sessionUpdate")
        .or_else(|| update.get("session_update"))
        .or_else(|| update.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("");
    match kind {
        "agent_thought_chunk" => {
            if let Some(t) = extract_content_text(update.get("content"))
                && !t.is_empty()
            {
                out.send(Event::ReasoningDelta { text: t });
            }
        }
        "agent_message_chunk" => {
            if let Some(t) = extract_content_text(update.get("content"))
                && !t.is_empty()
            {
                assistant_text.push_str(&t);
                out.send(Event::TextDelta { text: t });
            }
        }
        "tool_call" => {
            let tid = update
                .get("toolCallId")
                .or_else(|| update.get("tool_call_id"))
                .and_then(Value::as_str)
                .unwrap_or("acp-tool")
                .to_owned();
            if announced_tools.insert(tid.clone()) {
                let title = update.get("title").and_then(Value::as_str).unwrap_or("Antigravity action").to_owned();
                let tkind = update.get("kind").and_then(Value::as_str).unwrap_or("other").to_owned();
                let detail = summarize_raw_value(update.get("rawInput").or_else(|| update.get("raw_input")));
                let id = CallId::new(tid);
                out.send(Event::ToolCall {
                    id: id.clone(),
                    call: ToolCall::AcpTool { title, kind: tkind, detail },
                    needs: Approval::None,
                });
                out.send(Event::ToolStarted { id });
            }
        }
        "tool_call_update" => {
            let tid = update
                .get("toolCallId")
                .or_else(|| update.get("tool_call_id"))
                .and_then(Value::as_str)
                .unwrap_or("acp-tool")
                .to_owned();
            let status_str = update.get("status").and_then(Value::as_str).unwrap_or("");
            let status = match status_str {
                "completed" => Some(ToolStatus::Done),
                "failed" => Some(ToolStatus::Failed),
                "cancelled" => Some(ToolStatus::Cancelled),
                _ => None,
            };
            if let Some(status) = status {
                let text = extract_tool_output(update);
                out.send(Event::ToolOutput {
                    id: CallId::new(tid),
                    output: ToolOutput { status, text, exit_code: None, truncated: false, image: None },
                });
            }
        }
        _ => {}
    }
}

fn handle_permission_request(
    req_id: Value,
    params: &Value,
    options: &Options,
    wall_deadline: Option<Instant>,
    proc: &mut AcpProcess,
    announced_tools: &mut HashSet<String>,
    out: &mut AcpOut<'_>,
) {
    let tc = params.get("toolCall").or_else(|| params.get("tool_call")).unwrap_or(&Value::Null);
    let tid = tc
        .get("toolCallId")
        .or_else(|| tc.get("tool_call_id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("acp-perm-{req_id}"));
    let title = tc.get("title").and_then(Value::as_str).unwrap_or("Antigravity action").to_owned();
    let kind = tc.get("kind").and_then(Value::as_str).unwrap_or("other").to_owned();
    let detail = summarize_raw_value(tc.get("rawInput").or_else(|| tc.get("raw_input")));

    let opts = params.get("options").and_then(Value::as_array).cloned().unwrap_or_default();
    // Iterate `kinds` in preference order so `allow_once` always wins over `allow_always`
    // (and `reject_once` over `reject_always`) regardless of server ordering.
    let find_opt = |kinds: &[&str]| -> Option<String> {
        kinds.iter().find_map(|wanted| {
            opts.iter().find_map(|o| {
                let k = o.get("kind").and_then(Value::as_str).unwrap_or("");
                if k == *wanted {
                    o.get("optionId").or_else(|| o.get("option_id")).and_then(Value::as_str).map(str::to_owned)
                } else {
                    None
                }
            })
        })
    };
    let allow_id = find_opt(&["allow_once", "allow_always"]);
    let reject_id = find_opt(&["reject_once", "reject_always"]);

    let call_id = CallId::new(tid.clone());
    announced_tools.insert(tid);

    let mut options = std::borrow::Cow::Borrowed(options);
    out.ctl.refresh_mode(&mut options);
    if !options.act {
        let reason = "Act is off, so Tasuke only looks and explains.";
        let outcome = match reject_id {
            Some(oid) => json!({ "outcome": "selected", "optionId": oid }),
            None => json!({ "outcome": "cancelled" }),
        };
        let _ = proc.write_json(&json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": { "outcome": outcome },
        }));
        out.send(Event::ToolCall {
            id: call_id.clone(),
            call: ToolCall::AcpTool { title, kind, detail },
            needs: Approval::Refused { reason: reason.into() },
        });
        out.send(Event::ToolOutput {
            id: call_id,
            output: ToolOutput {
                status: ToolStatus::Refused,
                text: reason.into(),
                exit_code: None,
                truncated: false,
                image: None,
            },
        });
        return;
    }

    let bypass = options.effective_permission_mode() == PermissionMode::Bypass && allow_id.is_some();
    out.send(Event::ToolCall {
        id: call_id.clone(),
        call: ToolCall::AcpTool { title, kind, detail },
        needs: if bypass {
            Approval::None
        } else {
            Approval::Ask { reason: "Antigravity requested permission to run this action.".into() }
        },
    });

    let decision = if bypass {
        Some(Decision::Allow)
    } else {
        out.ctl.wait_decision_until(&call_id, wall_deadline)
    };
    // Sending the card or waking up can cross the deadline, even in bypass mode.
    // Leave the loop to distinguish a time limit from explicit cancellation.
    match (decision, allow_id) {
        (Some(Decision::Allow), Some(oid))
            if !out.ctl.cancelled() && wall_deadline.is_none_or(|until| Instant::now() < until) =>
        {
            let _ = proc.write_json(&json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "outcome": { "outcome": "selected", "optionId": oid } },
            }));
            out.send(Event::ToolStarted { id: call_id });
        }
        (Some(Decision::Deny { note }), _) => {
            let outcome = match reject_id {
                Some(oid) => json!({ "outcome": "selected", "optionId": oid }),
                None => json!({ "outcome": "cancelled" }),
            };
            let _ = proc.write_json(&json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "outcome": outcome },
            }));
            out.send(Event::ToolOutput {
                id: call_id,
                output: ToolOutput {
                    status: ToolStatus::Denied,
                    text: note.unwrap_or_else(|| "The person declined this action.".into()),
                    exit_code: None,
                    truncated: false,
                    image: None,
                },
            });
        }
        _ => {
            let _ = proc.write_json(&json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "outcome": { "outcome": "cancelled" } },
            }));
        }
    }
}

fn extract_content_text(content: Option<&Value>) -> Option<String> {
    let c = content?;
    if let Some(s) = c.as_str() {
        return Some(s.to_owned());
    }
    if let Some(t) = c.get("text").and_then(Value::as_str) {
        return Some(t.to_owned());
    }
    if let Some(arr) = c.as_array() {
        let joined: Vec<&str> = arr
            .iter()
            .filter_map(|item| {
                item.get("text")
                    .or_else(|| item.pointer("/content/text"))
                    .and_then(Value::as_str)
            })
            .collect();
        if !joined.is_empty() {
            return Some(joined.join("\n"));
        }
    }
    None
}

fn extract_tool_output(update: &Value) -> String {
    if let Some(t) = extract_content_text(update.get("content"))
        && !t.trim().is_empty()
    {
        return t;
    }
    summarize_raw_value(update.get("rawOutput").or_else(|| update.get("raw_output")))
}

fn summarize_raw_value(v: Option<&Value>) -> String {
    let Some(v) = v else { return String::new() };
    if v.is_null() {
        return String::new();
    }
    if let Some(s) = v.as_str() {
        return s.to_owned();
    }
    if let Some(cmd) = v.get("command").or_else(|| v.get("CommandLine")).and_then(Value::as_str) {
        return cmd.to_owned();
    }
    if let Some(path) = v.get("path").or_else(|| v.get("Path")).and_then(Value::as_str) {
        return path.to_owned();
    }
    let s = v.to_string();
    if s == "{}" || s == "[]" {
        String::new()
    } else {
        s.chars().take(400).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;

    use crate::Agent;
    use crate::options::DataDir;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn make_mock_acp(dir: &std::path::Path) -> PathBuf {
        let bin = dir.join("mock-antigravity");
        let log = dir.join("acp-seen.jsonl");
        let args_log = dir.join("acp-args.txt");
        let script = format!(
            r#"#!/bin/sh
printf '%s\n' "$*" > "{args_log}"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{log}"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentInfo":{{"name":"Mock Antigravity","version":"1.0"}}}}}}\n' "$id"
      ;;
    *'"method":"session/new"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"acp-sess-42","models":{{"currentModelId":"existing"}}}}}}\n' "$id"
      ;;
    *'"modelId":"unavailable"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32602,"message":"Unavailable"}}}}\n' "$id"
      ;;
    *'"method":"session/set_mode"'*|*'"method":"session/set_model"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-42","update":{{"sessionUpdate":"agent_thought_chunk","content":{{"type":"text","text":"Thinking via ACP"}}}}}}}}'
      printf '%s\n' '{{"jsonrpc":"2.0","id":98,"method":"fs/unsupported_probe","params":{{}}}}'
      IFS= read -r unknown_reply
      printf '%s\n' "$unknown_reply" >> "{log}"
      # Drain the final permission reply and session/cancel even if shutdown sends TERM.
      trap '' TERM
      # Put allow_always BEFORE allow_once to verify Tasuke strictly prefers allow_once.
      printf '%s\n' '{{"jsonrpc":"2.0","id":99,"method":"session/request_permission","params":{{"sessionId":"acp-sess-42","toolCall":{{"toolCallId":"tc-1","title":"List files","kind":"execute","rawInput":{{"command":"ls -la"}}}},"options":[{{"optionId":"allow-always-1","kind":"allow_always","name":"Always"}},{{"optionId":"allow-1","kind":"allow_once","name":"Allow"}},{{"optionId":"deny-1","kind":"reject_once","name":"Deny"}}]}} }}'
      IFS= read -r perm_reply
      printf '%s\n' "$perm_reply" >> "{log}"
      case "$perm_reply" in
        *'"outcome":"cancelled"'*)
          IFS= read -r cancel
          printf '%s\n' "$cancel" >> "{log}"
          exit 0
          ;;
      esac
      printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-42","update":{{"sessionUpdate":"tool_call_update","toolCallId":"tc-1","status":"completed","rawOutput":"README.md"}}}}}}'
      printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-42","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"Hello from Antigravity ACP!"}}}}}}}}'
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"stopReason":"end_turn"}}}}\n' "$id"
      ;;
  esac
done
"#,
            log = log.display(),
            args_log = args_log.display(),
        );
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    #[test]
    fn acp_turn_streams_thought_handles_permission_card_and_saves_session() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-agent-acp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bin = make_mock_acp(&root);
        let fake_tasuke = root.join("tasuke");
        fs::write(&fake_tasuke, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&fake_tasuke, fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin);
            std::env::set_var("TASUKE_MCP_BIN", &fake_tasuke);
        }

        let data_dir = DataDir::new(root.join("data"));
        let session = Session::create(&data_dir).unwrap();
        let mut opts = Options::new("", "gemini-3-pro");
        opts.data_dir = data_dir.clone();
        opts.use_cloud(tasuke_models::CloudProvider::Google, "gemini-3-pro");
        opts.request_timeout = Duration::from_millis(300);

        let handle = Agent::start(&session, "check files", opts);
        let mut saw_thought = false;
        let mut saw_text = String::new();
        let mut saw_perm_ask = false;
        let mut saw_output = false;
        let mut finished = None;

        for ev in handle.events() {
            match ev {
                Event::ReasoningDelta { text } if text.contains("Thinking via ACP") => saw_thought = true,
                Event::TextDelta { text } => saw_text.push_str(&text),
                Event::ToolCall { id, call: ToolCall::AcpTool { title, .. }, needs } if needs.asks() => {
                    assert_eq!(title, "List files");
                    saw_perm_ask = true;
                    // With no wall limit the idle timer must restart after a slow approval.
                    std::thread::sleep(Duration::from_millis(350));
                    handle.decide(&id, Decision::Allow);
                }
                Event::ToolOutput { output, .. } if output.text.contains("README.md") => saw_output = true,
                Event::TurnFinished { reason, .. } => finished = Some(reason),
                Event::Error { text, .. } => panic!("unexpected ACP error: {text}"),
                _ => {}
            }
        }
        handle.join();

        assert!(saw_thought, "expected reasoning delta from ACP");
        assert!(saw_perm_ask, "expected permission approval card");
        assert!(saw_output, "expected tool output update");
        assert_eq!(saw_text, "Hello from Antigravity ACP!");
        assert_eq!(finished, Some(FinishReason::Answered));

        // Verify honest clientInfo, default mode, -32601 reply on unknown RPC, and allow_once preferred over allow_always.
        let seen = fs::read_to_string(root.join("acp-seen.jsonl")).unwrap();
        assert!(seen.contains(r#""name":"tasuke""#), "{seen}");
        assert!(seen.contains(r#""mcp-serve""#), "expected local tasuke MCP server attached in session/new: {seen}");
        assert!(seen.contains(r#""modeId":"default""#), "{seen}");
        assert!(seen.contains(r#""code":-32601"#), "expected -32601 for unknown RPC: {seen}");
        assert!(seen.contains(r#""optionId":"allow-1""#), "expected allow_once selected: {seen}");
        assert!(!seen.contains(r#""optionId":"allow-always-1""#), "must not select allow_always when allow_once exists: {seen}");

        let args = fs::read_to_string(root.join("acp-args.txt")).unwrap();
        assert!(!args.contains("--dangerously-skip-permissions"), "manual mode must not pass bypass flag: {args}");

        // Verify ACP sessionId was persisted for subsequent turns.
        let reloaded = Session::load(&data_dir, session.id()).unwrap();
        assert_eq!(reloaded.acp_session_id().as_deref(), Some("acp-sess-42"));
        let entries = reloaded.transcript().unwrap();
        assert!(entries.iter().any(|e| matches!(e, crate::Entry::Event {
            event: Event::TurnFinished { resolved_model: Some(id), .. }, ..
        } if id == "gemini-3-pro")));

        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::remove_var("TASUKE_ANTIGRAVITY_BIN");
            std::env::remove_var("TASUKE_MCP_BIN");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn acp_permission_wait_distinguishes_time_limit_from_user_cancel() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-agent-acp-limit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bin = make_mock_acp(&root);
        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin) };

        for expected in [FinishReason::TimeLimit, FinishReason::Cancelled] {
            let data_dir = DataDir::new(root.join("data"));
            let session = Session::create(&data_dir).unwrap();
            let mut opts = Options::new("", "default");
            opts.data_dir = data_dir;
            let model = if expected == FinishReason::Cancelled { "unavailable" } else { "default" };
            opts.use_cloud(tasuke_models::CloudProvider::Google, model);
            opts.time_limit = Some(Duration::from_millis(300));
            let handle = Agent::start(&session, "check files", opts);
            let mut asked = false;
            let mut warned = false;
            loop {
                let Ok(event) = handle.events().recv_timeout(Duration::from_secs(5)) else {
                    handle.cancel();
                    handle.join();
                    panic!("turn did not finish");
                };
                match event {
                    Event::ToolCall { needs, .. } if needs.asks() => {
                        asked = true;
                        if expected == FinishReason::Cancelled {
                            handle.cancel();
                        }
                    }
                    Event::ToolStarted { .. } => panic!("unapproved tool started"),
                    Event::Notice { level: Level::Warning, text } if text.contains("time limit") => warned = true,
                    Event::Error { text, .. } => panic!("unexpected ACP error: {text}"),
                    Event::TurnFinished { reason, resolved_model, .. } => {
                        assert_eq!(resolved_model.as_deref(), Some("existing"));
                        assert_eq!(reason, expected);
                        break;
                    }
                    _ => {}
                }
            }
            handle.join();
            assert!(asked);
            assert_eq!(warned, expected == FinishReason::TimeLimit);
            let seen = fs::read_to_string(root.join("acp-seen.jsonl")).unwrap();
            let mut lines = seen.lines().rev();
            let cancel: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
            let reply: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
            assert_eq!(reply["id"], 99);
            assert_eq!(reply["result"]["outcome"], json!({"outcome": "cancelled"}));
            assert_eq!(cancel["method"], "session/cancel");
        }
        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::remove_var("TASUKE_ANTIGRAVITY_BIN") };
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn acp_turn_refuses_permission_when_act_is_off() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-agent-acp-ro-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bin = make_mock_acp(&root);
        let fake_tasuke = root.join("tasuke");
        fs::write(&fake_tasuke, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&fake_tasuke, fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin);
            std::env::set_var("TASUKE_MCP_BIN", &fake_tasuke);
        }

        let data_dir = DataDir::new(root.join("data"));
        let session = Session::create(&data_dir).unwrap();
        let mut opts = Options::new("", "gemini-3-pro");
        opts.data_dir = data_dir;
        opts.act = false;
        opts.set_permission_mode(PermissionMode::Bypass);
        opts.use_cloud(tasuke_models::CloudProvider::Google, "gemini-3-pro");

        let handle = Agent::start(&session, "check files", opts);
        let mut saw_ask = false;
        let mut saw_refused_call = false;
        let mut saw_refused_output = false;
        let mut finished = None;

        for ev in handle.events() {
            match ev {
                Event::ToolCall { needs, .. } => {
                    if needs.asks() {
                        saw_ask = true;
                    }
                    if matches!(needs, Approval::Refused { .. }) {
                        saw_refused_call = true;
                    }
                }
                Event::ToolOutput { output, .. } if output.status == ToolStatus::Refused => {
                    saw_refused_output = true;
                }
                Event::TurnFinished { reason, .. } => finished = Some(reason),
                Event::Error { text, .. } => panic!("unexpected ACP error: {text}"),
                _ => {}
            }
        }
        handle.join();

        assert!(!saw_ask, "read-only mode (act=false) must never prompt to allow an action");
        assert!(saw_refused_call, "expected Approval::Refused tool call event");
        assert!(saw_refused_output, "expected ToolStatus::Refused tool output event");
        assert_eq!(finished, Some(FinishReason::Answered));

        let seen = fs::read_to_string(root.join("acp-seen.jsonl")).unwrap();
        assert!(seen.contains(r#""modeId":"plan""#), "act=false should request plan mode: {seen}");
        assert!(seen.contains(r#""optionId":"deny-1""#), "expected reject option sent to ACP: {seen}");
        assert!(!seen.contains(r#""optionId":"allow-1""#), "must not send allow option: {seen}");
        let args = fs::read_to_string(root.join("acp-args.txt")).unwrap();
        assert!(!args.contains("--dangerously-skip-permissions"), "act=false must never pass bypass flag: {args}");

        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::remove_var("TASUKE_ANTIGRAVITY_BIN");
            std::env::remove_var("TASUKE_MCP_BIN");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn acp_permission_modes_set_mode_and_bypass_flag() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-agent-acp-modes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bin = make_mock_acp(&root);
        let fake_tasuke = root.join("tasuke");
        fs::write(&fake_tasuke, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&fake_tasuke, fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin);
            std::env::set_var("TASUKE_MCP_BIN", &fake_tasuke);
        }

        // 1. Auto mode: sends session/set_mode "auto", does NOT pass --dangerously-skip-permissions,
        //    and still prompts if ACP escalates a permission request.
        let data_dir = DataDir::new(root.join("data-auto"));
        let session = Session::create(&data_dir).unwrap();
        let mut opts = Options::new("", "default");
        opts.data_dir = data_dir;
        opts.set_permission_mode(PermissionMode::Auto);
        opts.use_cloud(tasuke_models::CloudProvider::Google, "default");
        let handle = Agent::start(&session, "edit file", opts);
        let mut auto_asked = false;
        for ev in handle.events() {
            if let Event::ToolCall { id, needs, .. } = ev
                && needs.asks()
            {
                auto_asked = true;
                handle.decide(&id, Decision::Allow);
            }
        }
        handle.join();
        assert!(auto_asked, "Auto mode should prompt when ACP escalates an irreversible action");
        let seen_auto = fs::read_to_string(root.join("acp-seen.jsonl")).unwrap();
        let args_auto = fs::read_to_string(root.join("acp-args.txt")).unwrap();
        assert!(seen_auto.contains(r#""modeId":"auto""#), "{seen_auto}");
        assert!(!args_auto.contains("--dangerously-skip-permissions"), "{args_auto}");

        // 2. Bypass mode: passes --dangerously-skip-permissions and auto-approves without prompting.
        let _ = fs::remove_file(root.join("acp-seen.jsonl"));
        let data_dir2 = DataDir::new(root.join("data-bypass"));
        let session2 = Session::create(&data_dir2).unwrap();
        let mut opts2 = Options::new("", "default");
        opts2.data_dir = data_dir2;
        opts2.set_permission_mode(PermissionMode::Bypass);
        opts2.use_cloud(tasuke_models::CloudProvider::Google, "default");
        let handle2 = Agent::start(&session2, "run everything", opts2);
        let mut bypass_asked = false;
        let mut finished = None;
        for ev in handle2.events() {
            match ev {
                Event::ToolCall { needs, .. } if needs.asks() => bypass_asked = true,
                Event::TurnFinished { reason, .. } => finished = Some(reason),
                _ => {}
            }
        }
        handle2.join();
        assert!(!bypass_asked, "Bypass mode must not prompt for approval");
        assert_eq!(finished, Some(FinishReason::Answered));
        let args_bypass = fs::read_to_string(root.join("acp-args.txt")).unwrap();
        let seen_bypass = fs::read_to_string(root.join("acp-seen.jsonl")).unwrap();
        assert!(args_bypass.contains("--dangerously-skip-permissions"), "{args_bypass}");
        assert!(seen_bypass.contains(r#""optionId":"allow-1""#), "{seen_bypass}");

        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::remove_var("TASUKE_ANTIGRAVITY_BIN");
            std::env::remove_var("TASUKE_MCP_BIN");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn acp_shutdown_kills_entire_process_group_on_cancel() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("tasuke-agent-acp-pgid-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let bin = root.join("mock-antigravity-hang");
        let log = root.join("acp-seen.jsonl");
        let child_pid_file = root.join("grandchild.pid");
        let script = format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> "{log}"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":1,"agentInfo":{{"name":"Mock Antigravity","version":"1.0"}}}}}}\n' "$id"
      ;;
    *'"method":"session/new"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"sessionId":"acp-sess-pgid"}}}}\n' "$id"
      ;;
    *'"method":"session/set_mode"'*|*'"method":"session/set_model"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      sleep 30 </dev/null >/dev/null 2>&1 &
      printf '%s\n' "$!" > "{pid_file}"
      printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-sess-pgid","update":{{"sessionUpdate":"agent_thought_chunk","content":{{"type":"text","text":"Working"}}}}}}}}'
      # Deliberately hang even after session/cancel so shutdown() must tear down the process group.
      while IFS= read -r extra; do
        printf '%s\n' "$extra" >> "{log}"
      done
      sleep 30
      ;;
  esac
done
"#,
            log = log.display(),
            pid_file = child_pid_file.display(),
        );
        fs::write(&bin, script).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();

        // SAFETY: guarded by ENV_LOCK.
        unsafe { std::env::set_var("TASUKE_ANTIGRAVITY_BIN", &bin) };

        let data_dir = DataDir::new(root.join("data"));
        let session = Session::create(&data_dir).unwrap();
        let mut opts = Options::new("", "default");
        opts.data_dir = data_dir;
        opts.use_cloud(tasuke_models::CloudProvider::Google, "default");

        let handle = Agent::start(&session, "run slow task", opts);
        let mut finished = None;
        for ev in handle.events() {
            match ev {
                Event::ReasoningDelta { .. } => {
                    handle.cancel();
                }
                Event::TurnFinished { reason, .. } => finished = Some(reason),
                _ => {}
            }
        }
        handle.join();

        assert_eq!(finished, Some(FinishReason::Cancelled));
        let seen = fs::read_to_string(&log).unwrap();
        assert!(seen.contains(r#""method":"session/cancel""#), "expected session/cancel sent: {seen}");

        let grandchild_pid: libc::pid_t = fs::read_to_string(&child_pid_file).unwrap().trim().parse().unwrap();
        // Give the OS a moment to finish reaping if SIGKILL just landed.
        let mut dead = false;
        for _ in 0..20 {
            // SAFETY: signal 0 only tests whether the PID still exists.
            if unsafe { libc::kill(grandchild_pid, 0) } != 0 {
                dead = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if !dead {
            // Clean up if the test fails so we don't leak `sleep 30`.
            unsafe { libc::kill(grandchild_pid, libc::SIGKILL) };
        }
        assert!(dead, "grandchild process {grandchild_pid} survived ACP shutdown");

        // SAFETY: guarded by ENV_LOCK.
        unsafe {
            std::env::remove_var("TASUKE_ANTIGRAVITY_BIN");
            std::env::remove_var("TASUKE_MCP_BIN");
        }
        let _ = fs::remove_dir_all(&root);
    }
}

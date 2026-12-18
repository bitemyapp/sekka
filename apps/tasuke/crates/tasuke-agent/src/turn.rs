//! The agent loop for one user turn: ask the model, run the tools it calls
//! (asking the person where the policy says so), until it answers without
//! a tool call, the step budget or time runs out, or the person stops it.
//!
//! Everything is written to the session as it happens: the person's text,
//! the events (streamed text coalesced), and the model's messages.

use std::time::Instant;

use crate::agent::Control;
use crate::chat::{Content, Message, Part, RawTurn, Role, WireCall};
use crate::context;
use crate::desktop::Desktop;
use crate::event::{Approval, Decision, Event, FinishReason, Level, ToolCall, ToolOutput, ToolStatus, Usage};
use crate::ids::{CallId, Timestamp, Tokens, TurnNumber, random_hex};
use crate::llm::{Client, Delta, LlmError};
use crate::memory::Memory;
use crate::options::Options;
use crate::session::{Record, Session, SessionTurnLock, Writer};
use crate::textcalls;
use crate::tools;

/// Malformed tool calls the model is told about before the turn gives up.
const MALFORMED_LIMIT: u32 = 3;
/// Screenshots kept in the context.
const KEEP_IMAGES: usize = 2;
/// Tool outputs kept whole when the context is trimmed.
const KEEP_OUTPUTS: usize = 4;
/// Trim old outputs above this share of the context; summarize above the next.
const TRIM_AT: f64 = 0.55;
const SUMMARIZE_AT: f64 = 0.75;

/// Sends events and writes them to the session. Streamed text is written
/// as one event per run of deltas, so a long answer is a line, not a
/// thousand.
struct Out<'a> {
    ctl: &'a Control,
    writer: Option<Writer>,
    turn: TurnNumber,
    pending: Option<Event>,
    /// Keeps other turns out of the session while this one writes to it.
    lock: Option<SessionTurnLock>,
}

impl Out<'_> {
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

    fn send_live(&self, event: Event) {
        self.ctl.send(event);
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
            log::warn!("tasuke: writing the session: {e}");
            self.writer = None;
        }
    }

    fn message(&mut self, history: &mut Vec<Message>, m: Message) {
        self.flush();
        self.record(&Record::Message { message: m.clone() });
        history.push(m);
    }

    /// End the turn. Whoever hears [`Event::TurnFinished`] may start the next
    /// turn at once, so by then this one is on disk and the session is unlocked.
    /// Takes `self`: nothing is written once the lock is let go.
    fn finish(mut self, reason: FinishReason, usage: Usage, decode_tps: Option<f32>) {
        let event = Event::TurnFinished { reason, usage, decode_tps, resolved_model: None };
        self.flush();
        self.record(&Record::Event { turn: self.turn, event: event.clone() });
        if let Some(w) = &mut self.writer {
            let _ = w.sync();
        }
        let Out { ctl, writer, lock, .. } = self;
        drop(writer);
        drop(lock);
        ctl.send(event);
    }
}

/// End a turn before it starts, saying why.
pub(crate) fn refuse(ctl: &Control, text: &str) {
    ctl.send(Event::Error { text: text.into(), retryable: false });
    ctl.send(Event::TurnFinished {
        resolved_model: None,
        reason: FinishReason::Cancelled,
        usage: Usage::default(),
        decode_tps: None,
    });
}

pub(crate) fn run(session: &Session, text: &str, mut options: Options, ctl: &Control) {
    let mut lock = match session.try_lock_turn() {
        Ok(Some(lock)) => Some(lock),
        Ok(None) => {
            ctl.send(Event::Error {
                text: "Another turn is already running in this conversation (for example from Jarvis voice or another Tasuke window). Wait for it to finish or stop it first.".into(),
                retryable: true,
            });
            ctl.send(Event::TurnFinished {
                resolved_model: None,
                reason: FinishReason::Cancelled,
                usage: Usage::default(),
                decode_tps: None,
            });
            return;
        }
        Err(e) => {
            log::warn!("tasuke: locking session {}: {e}", session.id());
            None
        }
    };
    options.session = Some(session.id().clone());
    if options.project.is_none() {
        options.project = session.project().map(str::to_owned);
    }
    if let Some(pid) = options.project.as_deref()
        && let Ok(mut mem) = Memory::load(&options.data_dir)
    {
        if options.working_dir.is_none()
            && let Some(proj) = mem.project(pid)
            && let Some(dir) = proj.primary_dir()
        {
            options.working_dir = Some(dir.to_path_buf());
        }
        let _ = mem.touch_project(pid);
    }
    // External wrapper harnesses (e.g. Google Antigravity over ACP) own their
    // own unmodified CLI, credentials, and tool loop, so Tasuke's HTTP harness
    // never runs `resolve_key()` or `Loop::new(...)` for them.
    if crate::harness::dispatch_if_wrapper(session, text, &options, ctl, &mut lock) {
        return;
    }
    // A cloud key is looked up here, on the turn's thread: a locked keyring may
    // ask to be unlocked, and the window mustn't wait for that.
    options.resolve_key();
    if let Err(e) = options.resolve_model_host() {
        options.auth_error = Some(e);
    }
    // Native call validation and execution must see the same tools as the request.
    if options.provider == Some(tasuke_models::CloudProvider::OpenAi)
        && let std::borrow::Cow::Owned(effective) =
            options.tools.openai.for_model(&options.model, options.subscription_auth)
    {
        options.tools.openai = effective;
    }
    let (mut history, last) = session.history().unwrap_or_else(|_| (Vec::new(), TurnNumber(0)));
    let turn = last.next();
    let writer = match Writer::open(session) {
        Ok(w) => Some(w),
        Err(e) => {
            ctl.send(Event::Notice { level: Level::Warning, text: format!("This conversation can't be saved: {e}") });
            None
        }
    };
    let mut out = Out { ctl, writer, turn, pending: None, lock };
    let attachments = crate::session::stage_attachments(&session.files_dir(), turn, &options.attachments);
    options.attachments = attachments.clone();
    out.record(&Record::User { turn, text: text.to_owned(), attachments, at: Timestamp::now() });
    out.send(Event::TurnStarted {
        turn,
        provider: options.provider,
        model: (!options.model.is_empty()).then(|| options.model.clone()),
        host: if options.provider.is_none() { options.model_host.clone() } else { None },
    });

    let first = history.is_empty();
    let base_text = if text.trim().is_empty() && !options.attachments.is_empty() {
        "See the attached file(s)."
    } else {
        text
    };
    let user = if first { format!("{}\n\n{base_text}", context::environment_block(&options)) } else { base_text.to_owned() };

    let mut usage = Usage::default();
    let (reason, tps) = Loop::new(&options, ctl, session, turn).run(text, user, &mut out, &mut history, &mut usage);
    out.finish(reason, usage, tps);
}

struct Loop<'a> {
    options: &'a Options,
    ctl: &'a Control,
    client: Client,
    desktop: Desktop<'a>,
    files_dir: std::path::PathBuf,
    started: Instant,
}

impl<'a> Loop<'a> {
    fn new(options: &'a Options, ctl: &'a Control, session: &Session, turn: TurnNumber) -> Loop<'a> {
        let client = Client::new(
            &options.base_url,
            &options.model,
            options.api_key.clone(),
            options.request_timeout,
            options.wire(),
        )
        .with_subscription_auth(options.subscription_auth)
        .with_tools_context(options.tools.clone(), options.desktop_control, options.act, (1440, 900));
        let files_dir = session.files_dir();
        let desktop = Desktop::new(options, ctl.cancel_flag(), files_dir.clone()).with_turn(turn.0);
        Loop { options, ctl, client, desktop, files_dir, started: Instant::now() }
    }

    /// Tasuke's own server is a user unit; if it isn't answering, start it
    /// (router mode loads the model on the first request).
    fn ensure_server(&self, out: &mut Out<'_>) {
        let own = format!("http://127.0.0.1:{}/v1", crate::options::DEFAULT_PORT);
        if self.options.provider.is_some()
            || self.options.model_host.is_some()
            || self.options.base_url.trim_end_matches('/') != own
            || self.client.reachable()
        {
            return;
        }
        out.send(Event::Notice { level: Level::Info, text: "Starting the model server…".into() });
        let argv: Vec<String> =
            ["systemctl", "--user", "start", "tasuke-llm.service"].iter().map(|s| (*s).to_owned()).collect();
        let _ = crate::exec::run(&argv, None, &[], None, std::time::Duration::from_secs(20), self.ctl.cancel_flag());
    }

    fn fill(&self, history: &[Message], system: &str, n_ctx: Tokens) -> f64 {
        let est = context::estimate(history).0 + system.len() as u64 / 3 + 1500;
        est as f64 / n_ctx.0.max(1) as f64
    }

    fn run(
        &mut self,
        user_text: &str,
        user_prompt: String,
        out: &mut Out<'_>,
        history: &mut Vec<Message>,
        usage: &mut Usage,
    ) -> (FinishReason, Option<f32>) {
        let o = self.options;
        if let Some(p) = o.provider
            && o.api_key.is_none()
        {
            let text = o.auth_error.clone().unwrap_or_else(|| {
                format!(
                    "No {} account is connected: connect it in Settings, or choose a local model.",
                    p.company()
                )
            });
            out.send(Event::Error { text, retryable: false });
            return (FinishReason::Failed, None);
        }
        if o.provider.is_none()
            && o.model_host.is_some()
            && let Some(err) = &o.auth_error
        {
            out.send(Event::Error { text: err.clone(), retryable: true });
            return (FinishReason::Failed, None);
        }
        self.ensure_server(out);
        let n_ctx = self.client.context_size().unwrap_or(o.context_fallback);
        usage.context_window = Some(n_ctx);
        let (project_block, memory) = context::remembered(o);
        // Fixed for the whole turn, so llama.cpp's prompt cache keeps hitting: a
        // note remembered now reaches the prompt from the next turn (the tool's
        // result already tells the model).
        let mut system = context::system_prompt(o, &project_block, &memory);
        let mut desktop_asked = false;
        let mut malformed = 0;
        let mut pause_continuations = 0u32;
        let mut empty_retried = false;
        let mut empty_retry_pending = false;
        let mut context_retried = false;
        let mut tps = None;
        let mut summarized = false;
        // Build the complete user message (including desktop observation or
        // read-only screen vision cue/image) *before* persisting to the session
        // file. Otherwise the persisted prefix differs from what was sent to the
        // model, breaking Anthropic's signed thinking blocks and prompt cache on
        // the next turn.
        let mut user_msg = Message::user(user_prompt);
        if !o.attachments.is_empty() {
            let mut parts = vec![Part::Text { text: user_msg.content.text() }];
            let mut warned_no_vision = false;
            for att in &o.attachments {
                if att.is_image() {
                    if o.vision {
                        parts.push(Part::Text {
                            text: format!("[Attached image: {} ({}, {} bytes) at {}]", att.name, att.mime, att.bytes, att.path.display()),
                        });
                        parts.push(Part::Image { path: att.path.clone() });
                    } else {
                        if !warned_no_vision {
                            warned_no_vision = true;
                            out.send(Event::Notice {
                                level: Level::Warning,
                                text: "The current model doesn't support images; sent the file name and path instead. Choose a vision model in Models to let it see pictures.".into(),
                            });
                        }
                        parts.push(Part::Text {
                            text: format!(
                                "[Attached image (not shown because this model has no vision): {} ({}, {} bytes) at {}]",
                                att.name,
                                att.mime,
                                att.bytes,
                                att.path.display()
                            ),
                        });
                    }
                } else {
                    parts.push(Part::File {
                        path: att.path.clone(),
                        name: att.name.clone(),
                        mime: att.mime.clone(),
                    });
                }
            }
            user_msg.content = Content::Parts(parts);
        }
        if o.desktop_control && o.act {
            let obs = self.desktop.observe();
            let mut parts = match std::mem::take(&mut user_msg.content) {
                Content::Text(t) => vec![Part::Text { text: format!("{t}\n\n{}", obs.text) }],
                Content::Parts(mut ps) => {
                    ps.push(Part::Text { text: obs.text });
                    ps
                }
            };
            if let Some(img) = obs.image {
                parts.push(Part::Image { path: img });
            }
            user_msg.content = Content::Parts(parts);
        } else if o.screen_vision && o.vision && o.vision_policy != crate::vision::VisionPolicy::Off {
            self.prepare_screen_vision(user_text, &mut user_msg);
        }
        let user_attached_images = user_msg.content.images();
        out.message(history, user_msg);
        let mut live = std::borrow::Cow::Borrowed(o);
        loop {
            self.ctl.refresh_mode(&mut live);
            let o = live.as_ref();
            if self.ctl.cancelled() {
                return (FinishReason::Cancelled, tps);
            }
            if usage.tool_calls >= o.step_budget.0 {
                out.send(Event::Notice {
                    level: Level::Warning,
                    text: format!("Stopped after {} steps, this request's limit.", o.step_budget.0),
                });
                return (FinishReason::StepBudget, tps);
            }
            if let Some(limit) = o.time_limit
                && self.started.elapsed() > limit
            {
                out.send(Event::Notice { level: Level::Warning, text: "Stopped at this request's time limit.".into() });
                return (FinishReason::TimeLimit, tps);
            }

            // Keep inside the context: drop old screenshots always, trim
            // old outputs once the context is half full, summarize at 3/4.
            // Not for Claude: an edited history voids its later thinking,
            // and its context is a million tokens, cached.
            if !o.wire().append_only() {
                context::drop_old_images(history, KEEP_IMAGES.max(user_attached_images));
                if self.fill(history, &system, n_ctx) > TRIM_AT && context::stub_old_outputs(history, KEEP_OUTPUTS) > 0
                {
                    out.send(Event::Notice {
                        level: Level::Info,
                        text: "Trimmed older command output to make room.".into(),
                    });
                }
                if self.fill(history, &system, n_ctx) > SUMMARIZE_AT && !summarized {
                    summarized = true;
                    self.summarize(out, history, &system, usage);
                }
            }

            let screen = self.screen_size();
            let offered = tools::schemas(o, screen);
            let names = tools::names(&offered);
            let accepted = tools::accepted_names(o, &offered);
            let mut messages = Vec::with_capacity(history.len() + 1);
            let mut request_system = system.clone();
            if empty_retry_pending {
                request_system.push_str("\n\nYour last reply was empty. Return the next tool call or an answer based on the observations already available.");
                empty_retry_pending = false;
            }
            messages.push(Message::system(request_system));
            messages.extend(history.iter().cloned());
            let body = self
                .client
                .clone()
                .with_tools_context(o.tools.clone(), o.desktop_control, o.act, screen)
                .body(&messages, &offered, o.max_output_tokens, &o.request_params, o.keep_reasoning);
            let reply = {
                let ctl = self.ctl;
                let base_usage = *usage;
                let mut deltas = Vec::new();
                let mut notices = Vec::new();
                let mut on_delta = |d: Delta| match d {
                    Delta::Text(t) => {
                        let e = Event::TextDelta { text: t };
                        ctl.send(e.clone());
                        deltas.push(e);
                    }
                    Delta::Reasoning(t) => {
                        let e = Event::ReasoningDelta { text: t };
                        ctl.send(e.clone());
                        deltas.push(e);
                    }
                    Delta::Notice(t) => {
                        let e = Event::Notice { level: Level::Info, text: t };
                        ctl.send(e.clone());
                        deltas.push(e);
                    }
                    Delta::Usage { prompt_tokens, cached_tokens, cache_write_tokens, completion_tokens } => {
                        let mut live_usage = base_usage;
                        live_usage.requests += 1;
                        live_usage.prompt_tokens += prompt_tokens;
                        live_usage.cached_tokens += cached_tokens;
                        live_usage.cache_write_tokens += cache_write_tokens;
                        live_usage.completion_tokens += completion_tokens;
                        live_usage.max_prompt_tokens = live_usage.max_prompt_tokens.max(prompt_tokens);
                        live_usage.context_window = Some(n_ctx);
                        ctl.send(Event::UsageUpdate { usage: live_usage });
                    }
                    Delta::RateLimit(windows) => {
                        if let Some(provider) = o.provider {
                            let (auth_kind, account_key, account_label) = if o.subscription_auth {
                                (
                                    tasuke_models::LimitAuthKind::Subscription,
                                    "chatgpt".to_owned(),
                                    Some("ChatGPT subscription".to_owned()),
                                )
                            } else {
                                let hint = o
                                    .api_key
                                    .as_deref()
                                    .and_then(tasuke_models::ApiKey::new)
                                    .map(|k| k.hint())
                                    .unwrap_or_else(|| "api-key".to_owned());
                                (tasuke_models::LimitAuthKind::ApiKey, hint.clone(), Some(hint))
                            };
                            let snap = tasuke_models::RateLimitSnapshot {
                                provider,
                                auth_kind,
                                account_key,
                                account_label,
                                source: Some("API headers".into()),
                                plan: None,
                                note: None,
                                windows,
                                observed_at: tasuke_models::limits::now_unix(),
                            };
                            let path = o.data_dir.path().join("limits.json");
                            let merged = tasuke_models::RateLimitStore::record(&path, snap.clone()).unwrap_or(snap);
                            ctl.send(Event::RateLimitUpdated { snapshot: merged });
                        }
                    }
                };
                let mut on_notice = |t: String| {
                    ctl.send(Event::Notice { level: Level::Info, text: t.clone() });
                    notices.push(t);
                };
                let r = self.client.chat(&body, ctl.cancel_flag(), &mut on_delta, &mut on_notice);
                // Recorded after the fact (sent live above), coalesced.
                for t in notices {
                    out.record(&Record::Event { turn: out.turn, event: Event::Notice { level: Level::Info, text: t } });
                }
                for e in deltas {
                    out.coalesce(e);
                }
                r
            };
            let reply = match reply {
                Ok(r) => r,
                Err(LlmError::Cancelled) => return (FinishReason::Cancelled, tps),
                // Only a pre-stream HTTP rejection reaches here. Each retry
                // removes a distinct built-in for the rest of this turn.
                Err(LlmError::UnsupportedTool(tool)) if o.tools.openai.get(tool.id) == Some(true) => {
                    let updated = live.to_mut();
                    updated.tools.openai.set(tool.id, false);
                    system = context::system_prompt(updated, &project_block, &memory);
                    self.client = self.client.clone().with_tools_context(
                        updated.tools.clone(),
                        updated.desktop_control,
                        updated.act,
                        screen,
                    );
                    out.send(Event::Notice {
                        level: Level::Info,
                        text: format!("{} is unavailable for this model. Continuing without it.", tool.label),
                    });
                    continue;
                }
                Err(LlmError::ToolCallParse(e)) if malformed < MALFORMED_LIMIT => {
                    malformed += 1;
                    log::info!("tasuke: unparseable tool call: {e}");
                    out.message(history, Message::user(context::PARSE_RETRY));
                    continue;
                }
                Err(LlmError::ContextFull(_)) if !summarized && !o.wire().append_only() => {
                    summarized = true;
                    self.summarize(out, history, &system, usage);
                    continue;
                }
                // A single ongoing request cannot be summarized at a user-turn
                // boundary, and binary/log output can defeat character-based
                // token estimates. After the normal compaction attempt, trim
                // even recent long outputs once. Keep every call/result pair
                // and the person's words; no tool is executed again here.
                Err(LlmError::ContextFull(_))
                    if !o.wire().is_cloud() && !context_retried && context::stub_old_outputs(history, 0) > 0 =>
                {
                    context_retried = true;
                    out.send(Event::Notice {
                        level: Level::Info,
                        text: "Trimmed command output after the model's context limit; trying once more.".into(),
                    });
                    continue;
                }
                Err(e) => {
                    out.send(Event::Error { text: e.to_string(), retryable: e.retryable() });
                    return (FinishReason::Failed, tps);
                }
            };
            usage.requests += 1;
            usage.prompt_tokens += reply.prompt_tokens;
            usage.cached_tokens += reply.cached_tokens;
            usage.cache_write_tokens += reply.cache_write_tokens;
            usage.completion_tokens += reply.completion_tokens;
            usage.max_prompt_tokens = usage.max_prompt_tokens.max(reply.prompt_tokens);
            usage.context_window = Some(n_ctx);
            usage.llm_seconds += reply.elapsed.as_secs_f32();
            tps = reply.decode_tps.or(tps);
            if usage.prompt_tokens.0 > 0 || usage.completion_tokens.0 > 0 || usage.max_prompt_tokens.0 > 0 {
                out.send_live(Event::UsageUpdate { usage: *usage });
            }

            // Calls: the API's, else ones written in the text (a local model's
            // habit; a cloud model's reply goes back as it came).
            let mut calls = reply.calls.clone();
            let mut content = reply.content.clone();
            if calls.is_empty() && !o.wire().is_cloud() {
                let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
                let found = textcalls::find(&reply.content, &name_refs);
                if !found.is_empty() {
                    content = strip_text_calls(&reply.content);
                    calls = found
                        .into_iter()
                        .map(|c| WireCall {
                            id: CallId::new(format!("call_{}", random_hex(4))),
                            name: c.name,
                            arguments: c.arguments,
                        })
                        .collect();
                }
            }
            for c in &mut calls {
                if c.id.as_str().is_empty() {
                    c.id = CallId::new(format!("call_{}", random_hex(4)));
                }
            }
            // Some local templates occasionally end immediately after a tool
            // result. A bounded retry repairs that protocol failure without
            // rerunning tools, inventing a diagnosis or overriding a refusal.
            if calls.is_empty()
                && content.trim().is_empty()
                && !o.wire().is_cloud()
                && !matches!(reply.finish_reason.as_deref(), Some("length" | "refusal" | "content_filter"))
                && !empty_retried
            {
                empty_retried = true;
                empty_retry_pending = true;
                out.send(Event::Notice {
                    level: Level::Info,
                    text: "The model returned an empty reply; trying once more.".into(),
                });
                continue;
            }
            let mut assistant = Message::assistant(content.clone());
            assistant.reasoning = (!reply.reasoning.is_empty()).then(|| reply.reasoning.clone());
            assistant.tool_calls = calls.clone();
            assistant.raw = reply.raw.clone().map(|items| RawTurn { wire: o.wire(), model: o.model.clone(), items });
            out.message(history, assistant);

            for (img_id, b64) in &reply.generated_images {
                match crate::provider_tools::save_generated_image(&self.files_dir, img_id, b64) {
                    Ok(path) => out.send(Event::Notice {
                        level: Level::Info,
                        text: format!("Saved generated image: {}", path.display()),
                    }),
                    Err(e) => out.send(Event::Notice {
                        level: Level::Warning,
                        text: format!("Could not save generated image: {e}"),
                    }),
                }
            }

            if reply.finish_reason.as_deref() == Some("refusal") {
                out.send(Event::Error {
                    text: "The model declined this request. Try rephrasing it, or another model.".into(),
                    retryable: false,
                });
                return (FinishReason::Failed, tps);
            }
            if calls.is_empty() {
                if reply.finish_reason.as_deref() == Some("pause_turn") && pause_continuations < 6 {
                    pause_continuations += 1;
                    continue;
                }
                if reply.finish_reason.as_deref() == Some("length") {
                    out.send(Event::Notice {
                        level: Level::Warning,
                        text: "The answer was cut off: it reached the model's length limit.".into(),
                    });
                    return (FinishReason::Length, tps);
                }
                if content.trim().is_empty() && reply.generated_images.is_empty() {
                    out.send(Event::Error { text: "The model gave an empty answer.".into(), retryable: true });
                    return (FinishReason::Failed, tps);
                }
                return (FinishReason::Answered, tps);
            }

            let mut images = Vec::new();
            for c in calls {
                if self.ctl.cancelled() {
                    // Every call needs a result, or the next request is malformed.
                    out.message(history, Message::tool(c.id.clone(), "Not run: the person stopped the request."));
                    continue;
                }
                usage.tool_calls += 1;
                let call = tools::parse(&c.name, &c.arguments, &accepted, &self.desktop);
                if matches!(call, ToolCall::Invalid { .. }) {
                    malformed += 1;
                }
                // A click may arrive during inference or between calls in one response.
                self.ctl.refresh_mode(&mut live);
                let o = live.as_ref();
                let needs = tools::approval(&call, o, desktop_asked);
                if needs == Approval::None
                    && let Some((machine, rname, rargs, rproj)) = tools::remote_tool_spec(&call)
                {
                    let machine = machine.to_owned();
                    let Some(fleet) = o.fleet.as_ref() else {
                        let output = ToolOutput::with_status(
                            ToolStatus::Refused,
                            "Multi-machine tools aren't available in this turn.",
                        );
                        let for_model = tools::outcome_for_model(&output);
                        out.send(Event::ToolCall {
                            id: c.id.clone(),
                            call: call.clone(),
                            needs: Approval::Refused { reason: output.text.clone() },
                        });
                        out.send(Event::ToolOutput { id: c.id.clone(), output });
                        out.message(history, Message::tool(c.id.clone(), for_model));
                        continue;
                    };
                    match fleet.run_tool(&machine, rname, rargs, o.act, o.effective_permission_mode(), rproj) {
                        Err(err) => {
                            out.send(Event::ToolCall {
                                id: c.id.clone(),
                                call: call.clone(),
                                needs: Approval::None,
                            });
                            out.send(Event::ToolStarted { id: c.id.clone() });
                            let output = ToolOutput::failed(err);
                            let for_model = tools::outcome_for_model(&output);
                            out.send(Event::ToolOutput { id: c.id.clone(), output });
                            out.message(history, Message::tool(c.id.clone(), for_model));
                        }
                        Ok(crate::fleet_bridge::FleetToolOutcome::Completed { call: target_call, output }) => {
                            let hydrated = tools::hydrate_remote_call(&call, &target_call);
                            if output.status == ToolStatus::Refused {
                                out.send(Event::ToolCall {
                                    id: c.id.clone(),
                                    call: hydrated,
                                    needs: Approval::Refused { reason: output.text.clone() },
                                });
                            } else {
                                out.send(Event::ToolCall {
                                    id: c.id.clone(),
                                    call: hydrated,
                                    needs: Approval::None,
                                });
                                out.send(Event::ToolStarted { id: c.id.clone() });
                            }
                            let for_model = tools::outcome_for_model(&output);
                            out.send(Event::ToolOutput { id: c.id.clone(), output });
                            out.message(history, Message::tool(c.id.clone(), for_model));
                        }
                        Ok(crate::fleet_bridge::FleetToolOutcome::NeedsApproval {
                            approval_id,
                            call: target_call,
                            reason,
                        }) => {
                            let hydrated = tools::hydrate_remote_call(&call, &target_call);
                            out.send(Event::ToolCall {
                                id: c.id.clone(),
                                call: hydrated,
                                needs: Approval::Ask { reason: format!("[{machine}] {reason}") },
                            });
                            let (output, for_model) = match self.ctl.wait_decision(&c.id) {
                                Some(Decision::Allow) => {
                                    out.send(Event::ToolStarted { id: c.id.clone() });
                                    let output = match fleet.approve_tool(&machine, &approval_id, Decision::Allow) {
                                        Ok(o) => o,
                                        Err(e) => ToolOutput::failed(e),
                                    };
                                    let for_model = tools::outcome_for_model(&output);
                                    (output, for_model)
                                }
                                Some(Decision::Deny { note }) => {
                                    let _ = fleet.approve_tool(
                                        &machine,
                                        &approval_id,
                                        Decision::Deny { note: note.clone() },
                                    );
                                    let mut text = "The person chose not to run this.".to_owned();
                                    if let Some(n) = note.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                                        text.push_str(&format!(" They said: {n}"));
                                    }
                                    (ToolOutput::with_status(ToolStatus::Denied, text.clone()), text)
                                }
                                None => {
                                    let _ = fleet.approve_tool(
                                        &machine,
                                        &approval_id,
                                        Decision::Deny { note: Some("stopped".into()) },
                                    );
                                    (
                                        ToolOutput::with_status(ToolStatus::Cancelled, "stopped"),
                                        "Not run: the person stopped the request.".into(),
                                    )
                                }
                            };
                            out.send(Event::ToolOutput { id: c.id.clone(), output });
                            out.message(history, Message::tool(c.id.clone(), for_model));
                        }
                    }
                    continue;
                }
                out.send(Event::ToolCall { id: c.id.clone(), call: call.clone(), needs: needs.clone() });
                let mut approved_mcp = false;
                let decided = match &needs {
                    Approval::Refused { reason } => Some((
                        ToolOutput::with_status(ToolStatus::Refused, reason.clone()),
                        format!("Not run: {reason} Tell the person what you wanted to do, or find another way."),
                    )),
                    a if a.asks() => match self.ctl.wait_decision(&c.id) {
                        None => Some((
                            ToolOutput::with_status(ToolStatus::Cancelled, "stopped"),
                            "Not run: the person stopped the request.".into(),
                        )),
                        Some(Decision::Deny { note }) => {
                            let mut text = "The person chose not to run this.".to_owned();
                            if let Some(n) = note.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                                text.push_str(&format!(" They said: {n}"));
                            }
                            Some((ToolOutput::with_status(ToolStatus::Denied, text.clone()), text))
                        }
                        Some(Decision::Allow) => {
                            if call.is_desktop_action() {
                                desktop_asked = true;
                            }
                            if matches!(call, ToolCall::McpApproval { .. }) {
                                approved_mcp = true;
                            }
                            None
                        }
                    },
                    _ => None,
                };
                let (output, for_model, image) = match decided {
                    Some((output, for_model)) => (output, for_model, None),
                    None => {
                        out.send(Event::ToolStarted { id: c.id.clone() });
                        let r = tools::execute(&call, o, &mut self.desktop, self.ctl.cancel_flag(), needs.asks());
                        if r.memory_changed {
                            out.send(Event::MemoryChanged);
                        }
                        (r.output, r.for_model, r.image)
                    }
                };
                let ok_status = output.status == ToolStatus::Done;
                let exit_code = output.exit_code.unwrap_or(if ok_status { 0 } else { 1 });
                out.send(Event::ToolOutput { id: c.id.clone(), output });

                let tool_msg = match c.name.as_str() {
                    "__openai_local_shell" => Message::tool_with_wire(
                        c.id.clone(),
                        for_model.clone(),
                        serde_json::json!({
                            "type": "local_shell_call_output",
                            "call_id": c.id.as_str(),
                            "output": for_model,
                        }),
                    ),
                    "__openai_shell" => Message::tool_with_wire(
                        c.id.clone(),
                        for_model.clone(),
                        serde_json::json!({
                            "type": "shell_call_output",
                            "call_id": c.id.as_str(),
                            "output": [{
                                "stdout": for_model,
                                "stderr": "",
                                "outcome": {"type": "exit", "exit_code": exit_code},
                            }],
                        }),
                    ),
                    "__openai_apply_patch" => Message::tool_with_wire(
                        c.id.clone(),
                        for_model.clone(),
                        serde_json::json!({
                            "type": "apply_patch_call_output",
                            "call_id": c.id.as_str(),
                            "status": if ok_status { "completed" } else { "failed" },
                            "output": for_model,
                        }),
                    ),
                    "__openai_mcp_approval" => Message::tool_with_wire(
                        c.id.clone(),
                        for_model.clone(),
                        serde_json::json!({
                            "type": "mcp_approval_response",
                            "approval_request_id": c.id.as_str(),
                            "approve": approved_mcp,
                        }),
                    ),
                    "__openai_computer" => {
                        let wire = if let Some(ref img_path) = image
                            && let Ok(bytes) = std::fs::read(img_path)
                        {
                            let mime = crate::vision::media_type_for(&bytes, img_path);
                            let url = format!("data:{mime};base64,{}", crate::llm::base64(&bytes));
                            serde_json::json!({
                                "type": "computer_call_output",
                                "call_id": c.id.as_str(),
                                "output": {"type": "input_image", "image_url": url},
                            })
                        } else {
                            serde_json::json!({
                                "type": "computer_call_output",
                                "call_id": c.id.as_str(),
                                "output": {"type": "input_text", "text": for_model},
                            })
                        };
                        Message::tool_with_wire(c.id.clone(), for_model, wire)
                    }
                    "computer" if image.is_some() => {
                        let img_path = image.as_ref().unwrap().clone();
                        Message::tool_parts(
                            c.id.clone(),
                            vec![Part::Text { text: for_model }, Part::Image { path: img_path }],
                        )
                    }
                    _ => Message::tool(c.id.clone(), for_model),
                };
                out.message(history, tool_msg);
                if let Some(img) = image
                    && !matches!(c.name.as_str(), "__openai_computer" | "computer")
                {
                    images.push(img);
                }
            }
            if malformed > MALFORMED_LIMIT * 2 {
                out.send(Event::Error {
                    text: "The model kept making tool calls that don't work.".into(),
                    retryable: false,
                });
                return (FinishReason::Failed, tps);
            }
            // Screenshots go after the results: chat templates take images
            // in user messages.
            if let Some(img) = images.pop() {
                let parts = vec![Part::Text { text: context::SCREEN_NOW.into() }, Part::Image { path: img }];
                out.message(history, Message::new(Role::User, Content::Parts(parts)));
            }
        }
    }

    fn screen_size(&self) -> (u32, u32) {
        self.desktop
            .vision_overview_size()
            .or_else(|| self.desktop.frame.map(|f| (f.width, f.height)))
            .unwrap_or((1440, 900))
    }

    /// Intelligent read-only vision: seed from any speech-start preflight frame,
    /// gate attachment by policy + visual intent + perceptual change so we only
    /// spend vision tokens when needed, and leave the native frame warm in RAM
    /// for instant `look_at_screen` / `zoom_screen`.
    fn prepare_screen_vision(&mut self, user_text: &str, last: &mut Message) {
        use crate::vision::{self, CaptureTarget, DEFAULT_PREFLIGHT_MAX_AGE, VisionPolicy};
        let o = self.options;
        if let Some(frame) = o
            .preflight_frame
            .clone()
            .or_else(|| o.vision_buffer.as_ref().and_then(|b| b.latest_if_fresh(DEFAULT_PREFLIGHT_MAX_AGE)))
        {
            self.desktop.attach_preflight(frame);
        }

        let want_attach = match o.vision_policy {
            VisionPolicy::Off | VisionPolicy::OnDemand => false,
            VisionPolicy::Auto => vision::looks_visual(user_text),
            VisionPolicy::Always => true,
        };

        let append_text = |content: &mut Content, extra: String| match content {
            Content::Text(t) => {
                t.push_str("\n\n");
                t.push_str(&extra);
            }
            Content::Parts(parts) => parts.push(Part::Text { text: extra }),
        };

        if !want_attach {
            let win = self
                .desktop
                .cached_vision_frame()
                .and_then(|f| f.window.clone())
                .or_else(|| vision::focused_window_context(&o.aizomectl, self.ctl.cancel_flag()));
            if let Some(w) = win {
                let note = format!(
                    "[Active window: {} — call look_at_screen if you need to see it]",
                    w.summary()
                );
                append_text(&mut last.content, note);
            }
            return;
        }

        // Check whether a cached preflight frame is unchanged since the last
        // image sent in this session; if so, skip re-uploading identical pixels.
        if let Some(frame) = self.desktop.cached_vision_frame()
            && let Some(buf) = &o.vision_buffer
            && let Some(sid) = &o.session
            && !buf.has_changed_for(sid, &frame)
        {
            let place = frame.window.as_ref().map(|w| w.summary()).unwrap_or_else(|| "screen".into());
            let note = format!(
                "[Screen unchanged since last frame: {place}. Call look_at_screen(fresh=true) if you need a new capture.]"
            );
            append_text(&mut last.content, note);
            return;
        }

        if let Ok((obs, _)) = self.desktop.look_at_screen(CaptureTarget::FocusedWindow, false, o.vision_max_width) {
            let mut parts = match std::mem::take(&mut last.content) {
                Content::Text(t) => vec![Part::Text { text: format!("{t}\n\n{}", obs.text) }],
                Content::Parts(mut ps) => {
                    ps.push(Part::Text { text: obs.text });
                    ps
                }
            };
            if let Some(img) = obs.image {
                parts.push(Part::Image { path: img });
            }
            last.content = Content::Parts(parts);
        }
    }

    /// Replace the older part of the conversation with the model's summary of it.
    fn summarize(&mut self, out: &mut Out<'_>, history: &mut Vec<Message>, system: &str, usage: &mut Usage) {
        let Some(cut) = context::summary_cut(history, 6) else { return };
        let mut messages = vec![Message::system(system.to_owned())];
        messages.extend(history[..cut].iter().cloned());
        messages.push(Message::user(context::SUMMARY_REQUEST));
        let mut params = self.options.request_params.clone();
        // Thinking only slows a summary down.
        params.insert("chat_template_kwargs".into(), serde_json::json!({"enable_thinking": false}));
        let body = self.client.body(&messages, &[], Tokens(800), &params, false);
        let reply = self.client.chat(&body, self.ctl.cancel_flag(), &mut |_| {}, &mut |_| {});
        // The model's summary, or one built here when it fails (the context is
        // full, the server is struggling): a turn must not die of a long conversation.
        let summary = match reply {
            Ok(reply) => {
                usage.requests += 1;
                usage.prompt_tokens += reply.prompt_tokens;
                usage.completion_tokens += reply.completion_tokens;
                Some(reply.content).filter(|c| !c.trim().is_empty())
            }
            Err(LlmError::Cancelled) => return,
            Err(_) => None,
        };
        let summary = summary.unwrap_or_else(|| context::fallback_summary(&history[..cut]));
        let keep = history.len() - cut;
        let text = context::summary_message(&summary);
        out.flush();
        out.record(&Record::Summary { text: text.clone(), keep });
        let tail = history.split_off(cut);
        *history = vec![Message::user(text)];
        history.extend(tail);
        out.send(Event::Notice {
            level: Level::Info,
            text: "Summarized the earlier part of this conversation to make room.".into(),
        });
    }
}

impl Out<'_> {
    /// Record a streamed delta that was already sent.
    fn coalesce(&mut self, event: Event) {
        match (&mut self.pending, &event) {
            (Some(Event::TextDelta { text: a }), Event::TextDelta { text: b }) => a.push_str(b),
            (Some(Event::ReasoningDelta { text: a }), Event::ReasoningDelta { text: b }) => a.push_str(b),
            _ => {
                self.flush();
                self.pending = Some(event);
            }
        }
    }
}

/// The message without the tool calls written into it.
fn strip_text_calls(content: &str) -> String {
    let mut s = content.to_owned();
    while let (Some(a), Some(b)) = (s.find("<tool_call>"), s.find("</tool_call>")) {
        if b < a {
            break;
        }
        s.replace_range(a..b + "</tool_call>".len(), "");
    }
    if let Some(a) = s.find("```") {
        s.truncate(a);
    }
    let t = s.trim();
    if t.starts_with('{') && t.ends_with('}') { String::new() } else { t.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::TurnHandle;
    use crate::options::DataDir;
    use crate::session::Entry;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::Receiver;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// A server that answers each chat request with the next scripted SSE
    /// body (404 to anything else) and returns the request bodies it saw.
    fn serve(replies: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        let h = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let total = replies.len();
            let mut replies = replies.into_iter();
            for stream in l.incoming() {
                let mut s = stream.unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut first = String::new();
                r.read_line(&mut first).unwrap();
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                if first.starts_with("GET") {
                    let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                    continue;
                }
                seen.push(String::from_utf8(body).unwrap());
                let Some(reply) = replies.next() else {
                    let _ =
                        s.write_all(b"HTTP/1.1 400 Bad Request\r\ncontent-length: 2\r\nconnection: close\r\n\r\nno");
                    break;
                };
                let status = if reply.starts_with('{') { "400 Bad Request" } else { "200 OK" };
                let head = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    reply.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(reply.as_bytes());
                if seen.len() == total {
                    break;
                }
            }
            seen
        });
        (url, h)
    }

    fn sse_text(text: &str) -> String {
        let chunk = serde_json::json!({"choices": [{"delta": {"content": text}, "finish_reason": null}]});
        let end = serde_json::json!({"choices": [{"delta": {}, "finish_reason": "stop"}],
                                      "usage": {"prompt_tokens": 100, "completion_tokens": 5}});
        format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n")
    }

    fn sse_call(name: &str, args: serde_json::Value) -> String {
        let chunk = serde_json::json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": format!("c{}", random_hex(2)),
            "type": "function", "function": {"name": name, "arguments": args.to_string()}}]}, "finish_reason": null}]});
        let end = serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]});
        format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n")
    }

    #[test]
    fn an_empty_local_reply_retries_once_without_replaying_a_tool() {
        let (url, server) = serve(vec![
            sse_call("run_command", serde_json::json!({"command": "echo observed", "purpose": "inspect"})),
            sse_text(""),
            sse_text("Observed the result."),
        ]);
        let (o, dir) = options(&url);
        let session = Session::create(&dir).unwrap();
        let turn = crate::Agent::start(&session, "inspect", o);
        let events = drain(&turn, |_| Some(Decision::Allow));
        assert_eq!(events.iter().filter(|e| matches!(e, Event::ToolCall { .. })).count(), 1);
        assert!(events.iter().any(|e| matches!(e, Event::TurnFinished { reason: FinishReason::Answered, .. })));
        let seen = server.join().unwrap();
        assert_eq!(seen.len(), 3);
        let last: serde_json::Value = serde_json::from_str(&seen[2]).unwrap();
        assert!(last["messages"].as_array().unwrap().iter().any(|m| m["role"] == "tool"));
        assert_eq!(last["messages"].as_array().unwrap().last().unwrap()["role"], "tool");
        assert!(last["messages"][0]["content"].as_str().unwrap().contains("last reply was empty"));
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn repeated_empty_replies_stop_instead_of_looping() {
        let (url, server) = serve(vec![sse_text(""), sse_text("")]);
        let (o, dir) = options(&url);
        let session = Session::create(&dir).unwrap();
        let turn = crate::Agent::start(&session, "hello", o);
        let events = drain(&turn, |_| Some(Decision::Allow));
        assert!(events.iter().any(|e| matches!(e, Event::TurnFinished { reason: FinishReason::Failed, .. })));
        assert_eq!(server.join().unwrap().len(), 2);
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn a_recent_large_tool_result_can_recover_from_context_rejection_without_replay() {
        let overflow = "data: {\"error\":{\"message\":\"request exceeds the available context size\"}}\n\n";
        let (url, server) = serve(vec![
            sse_call("run_command", serde_json::json!({"command": "printf '%02000d' 0", "purpose": "inspect"})),
            overflow.into(), // The existing summary attempt cannot cut this single user turn.
            overflow.into(),
            sse_text("Observed the result."),
        ]);
        let (o, dir) = options(&url);
        let session = Session::create(&dir).unwrap();
        let turn = crate::Agent::start(&session, "inspect this once", o);
        let events = drain(&turn, |_| Some(Decision::Allow));
        assert_eq!(events.iter().filter(|e| matches!(e, Event::ToolCall { .. })).count(), 1);
        assert!(events.iter().any(|e| matches!(e, Event::TurnFinished { reason: FinishReason::Answered, .. })));
        let seen = server.join().unwrap();
        assert_eq!(seen.len(), 4);
        let last: serde_json::Value = serde_json::from_str(&seen[3]).unwrap();
        let messages = last["messages"].as_array().unwrap();
        assert!(
            messages
                .iter()
                .any(|m| m["role"] == "user" && m["content"].as_str().unwrap().contains("inspect this once"))
        );
        assert_eq!(messages.last().unwrap()["role"], "tool");
        assert!(messages.last().unwrap()["content"].as_str().unwrap().contains("trimmed to save room"));
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn persistent_context_rejection_stops_after_bounded_recovery() {
        let overflow = "data: {\"error\":{\"message\":\"request exceeds the available context size\"}}\n\n";
        let (url, server) = serve(vec![
            sse_call("run_command", serde_json::json!({"command": "printf '%02000d' 0", "purpose": "inspect"})),
            overflow.into(),
            overflow.into(),
            overflow.into(),
        ]);
        let (o, dir) = options(&url);
        let session = Session::create(&dir).unwrap();
        let turn = crate::Agent::start(&session, "inspect", o);
        let events = drain(&turn, |_| Some(Decision::Allow));
        assert_eq!(events.iter().filter(|e| matches!(e, Event::ToolCall { .. })).count(), 1);
        assert!(events.iter().any(|e| matches!(e, Event::TurnFinished { reason: FinishReason::Failed, .. })));
        assert_eq!(server.join().unwrap().len(), 4);
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn empty_length_limits_and_refusals_are_not_retried() {
        for reason in ["length", "refusal", "content_filter"] {
            let reply = sse_text("").replace("\"stop\"", &format!("\"{reason}\""));
            let (url, server) = serve(vec![reply]);
            let (o, dir) = options(&url);
            let session = Session::create(&dir).unwrap();
            let turn = crate::Agent::start(&session, "hello", o);
            let events = drain(&turn, |_| Some(Decision::Allow));
            assert!(
                !events.iter().any(|e| matches!(e,
                Event::Notice { text, .. } if text.contains("empty reply"))),
                "{reason}"
            );
            assert_eq!(server.join().unwrap().len(), 1, "{reason}");
            std::fs::remove_dir_all(dir.path()).ok();
        }
    }

    fn options(url: &str) -> (Options, DataDir) {
        let dir = DataDir::new(std::env::temp_dir().join(format!("tasuke-turn-{}", random_hex(4))));
        let mut o = Options::new(url, "fake");
        o.data_dir = dir.clone();
        o.skills = crate::skills::Skills::default();
        o.request_timeout = Duration::from_secs(20);
        (o, dir)
    }

    fn drain(turn: &TurnHandle, mut decide: impl FnMut(&Event) -> Option<Decision>) -> Vec<Event> {
        let mut events = Vec::new();
        for e in turn.events() {
            if let Event::ToolCall { id, needs, .. } = &e
                && needs.asks()
                && let Some(d) = decide(&e)
            {
                turn.decide(id, d);
            }
            events.push(e);
        }
        events
    }

    /// A Claude reply as Anthropic streams it: thinking, then a call or text.
    fn sse_claude(call: Option<(&str, serde_json::Value)>, text: &str) -> String {
        let ev = |v: serde_json::Value| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap_or(""));
        let mut s = ev(
            serde_json::json!({"type": "message_start", "message": {"usage": {"input_tokens": 50, "output_tokens": 1}}}),
        );
        s += &ev(
            serde_json::json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
        );
        s += &ev(
            serde_json::json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "Look first."}}),
        );
        s += &ev(
            serde_json::json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "c2lnbmVk"}}),
        );
        s += &ev(serde_json::json!({"type": "content_block_stop", "index": 0}));
        let stop = match call {
            Some((name, args)) => {
                s += &ev(
                    serde_json::json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "toolu_01", "name": name, "input": {}}}),
                );
                s += &ev(
                    serde_json::json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": args.to_string()}}),
                );
                s += &ev(serde_json::json!({"type": "content_block_stop", "index": 1}));
                "tool_use"
            }
            None => {
                s += &ev(
                    serde_json::json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
                );
                s += &ev(
                    serde_json::json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": text}}),
                );
                s += &ev(serde_json::json!({"type": "content_block_stop", "index": 1}));
                "end_turn"
            }
        };
        s += &ev(
            serde_json::json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 30}}),
        );
        s += &ev(serde_json::json!({"type": "message_stop"}));
        s
    }

    #[test]
    fn a_claude_turn_replays_its_signed_thinking_unchanged() {
        let (url, server) = serve(vec![
            sse_claude(Some(("run_command", serde_json::json!({"command": "echo looked", "purpose": "look"}))), ""),
            sse_claude(None, "All done."),
        ]);
        let (mut o, dir) = options(&url);
        o.provider = Some(tasuke_models::CloudProvider::Anthropic);
        o.model = "claude-sonnet-5-5".into();
        o.api_key = Some("sk-ant-test".into());
        let session = Session::create(&dir).unwrap();
        let turn = crate::Agent::start(&session, "check things", o);
        let events = drain(&turn, |_| Some(Decision::Allow));
        assert!(
            events.iter().any(|e| matches!(e, Event::TurnFinished { reason: FinishReason::Answered, .. })),
            "{events:?}"
        );
        let seen = server.join().unwrap();
        let first: serde_json::Value = serde_json::from_str(&seen[0]).unwrap();
        assert!(first["system"].as_str().unwrap().contains("in Anthropic's cloud"), "the prompt says where it runs");
        assert!(!first["system"].as_str().unwrap().contains("nothing you see leaves it"));
        let second: serde_json::Value = serde_json::from_str(&seen[1]).unwrap();
        let m = second["messages"].as_array().unwrap();
        assert_eq!(m[1]["role"], "assistant");
        assert_eq!(
            m[1]["content"][0],
            serde_json::json!({"type": "thinking", "thinking": "Look first.", "signature": "c2lnbmVk"})
        );
        assert_eq!(m[1]["content"][1]["input"]["command"], "echo looked");
        assert_eq!(m[2]["content"][0]["type"], "tool_result");
        assert_eq!(m[2]["content"][0]["tool_use_id"], "toolu_01");
        assert!(m[2]["content"][0]["content"].as_str().unwrap().contains("looked"));
        // The first request's turns are the second's prefix, byte for byte.
        let a = serde_json::to_string(&first["messages"][0]).unwrap();
        let b = serde_json::to_string(&m[0]).unwrap();
        assert_eq!(a, b, "append-only: the opening message unchanged");
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn claude_second_turn_with_screen_vision_preserves_opening_message_prefix() {
        let (url, server) = serve(vec![
            sse_claude(None, "First answer."),
            sse_claude(None, "Second answer."),
            sse_claude(None, "Third answer."),
        ]);
        let (mut o, dir) = options(&url);
        o.provider = Some(tasuke_models::CloudProvider::Anthropic);
        o.model = "claude-haiku-5-5".into();
        o.api_key = Some("sk-ant-test".into());
        o.vision = true;
        o.screen_vision = true;
        o.vision_policy = crate::vision::VisionPolicy::Auto;

        let make_frame = |id: u64, luma: u8| {
            Arc::new(crate::vision::CapturedFrame::from_rgba(
                id,
                crate::vision::CaptureTarget::FocusedWindow,
                16,
                16,
                vec![luma; 16 * 16 * 4],
                Some(crate::vision::WindowContext {
                    id: Some(7),
                    title: "World of Warcraft".into(),
                    app_id: "wow".into(),
                    output: Some("DP-1".into()),
                    x: 0.0,
                    y: 0.0,
                    w: 1920.0,
                    h: 1080.0,
                }),
                4,
            ))
        };

        // Turn 1: non-visual prompt -> appends `[Active window: ...]` text cue.
        o.preflight_frame = Some(make_frame(1, 100));
        let session = Session::create(&dir).unwrap();
        let t1 = crate::Agent::start(&session, "How much free disk space do I have?", o.clone());
        let ev1 = drain(&t1, |_| Some(Decision::Allow));
        assert!(ev1.iter().any(|e| matches!(e, Event::TurnFinished { reason: FinishReason::Answered, .. })));

        // Turn 2: visually grounded prompt -> attaches `t2-vision-001.jpg` with luma=120.
        o.preflight_frame = Some(make_frame(2, 120));
        let session2 = Session::load(&dir, session.id()).unwrap();
        let t2 = crate::Agent::start(&session2, "What quests are on my screen?", o.clone());
        let ev2 = drain(&t2, |_| Some(Decision::Allow));
        assert!(ev2.iter().any(|e| matches!(e, Event::TurnFinished { reason: FinishReason::Answered, .. })));

        // Turn 3: another visual prompt with different pixels -> attaches `t3-vision-001.jpg`
        // without overwriting `t2-vision-001.jpg`.
        o.preflight_frame = Some(make_frame(3, 210));
        let session3 = Session::load(&dir, session.id()).unwrap();
        let t3 = crate::Agent::start(&session3, "What does this tooltip say?", o);
        let ev3 = drain(&t3, |_| Some(Decision::Allow));
        assert!(ev3.iter().any(|e| matches!(e, Event::TurnFinished { reason: FinishReason::Answered, .. })));

        let seen = server.join().unwrap();
        assert_eq!(seen.len(), 3);
        let req1: serde_json::Value = serde_json::from_str(&seen[0]).unwrap();
        let req2: serde_json::Value = serde_json::from_str(&seen[1]).unwrap();
        let req3: serde_json::Value = serde_json::from_str(&seen[2]).unwrap();
        assert!(
            req1["messages"][0]["content"][0]["text"].as_str().unwrap().contains("[Active window: \"World of Warcraft\""),
            "turn 1 carried active-window cue: {}",
            req1["messages"][0]
        );
        assert_eq!(
            serde_json::to_string(&req1["messages"][0]).unwrap(),
            serde_json::to_string(&req2["messages"][0]).unwrap(),
            "turn 2 reloaded from JSONL must replay messages[0] byte-for-byte identically"
        );
        assert_eq!(
            serde_json::to_string(&req2["messages"][2]).unwrap(),
            serde_json::to_string(&req3["messages"][2]).unwrap(),
            "turn 3 must not overwrite turn 2's saved image bytes on disk"
        );
        assert!(session3.files_dir().join("t2-vision-001.jpg").exists());
        assert!(session3.files_dir().join("t3-vision-001.jpg").exists());
        std::fs::remove_dir_all(dir.path()).ok();
    }

    /// A GPT reply as the Responses API streams it: reasoning, then a call or text.
    fn sse_gpt(call: Option<(&str, serde_json::Value)>, text: &str) -> String {
        let ev = |v: serde_json::Value| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap_or(""));
        let reasoning =
            serde_json::json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "gAAA"});
        let mut s = ev(
            serde_json::json!({"type": "response.output_item.added", "output_index": 0, "item": {"type": "reasoning", "id": "rs_1"}}),
        );
        s += &ev(serde_json::json!({"type": "response.output_item.done", "output_index": 0, "item": reasoning}));
        match call {
            Some((name, args)) => {
                let item = serde_json::json!({"type": "function_call", "id": "fc_1", "call_id": "call_9", "name": name, "arguments": args.to_string(), "status": "completed"});
                s += &ev(
                    serde_json::json!({"type": "response.output_item.added", "output_index": 1, "item": {"type": "function_call", "id": "fc_1", "call_id": "call_9", "name": name, "arguments": ""}}),
                );
                s += &ev(
                    serde_json::json!({"type": "response.function_call_arguments.delta", "output_index": 1, "delta": args.to_string()}),
                );
                s += &ev(serde_json::json!({"type": "response.output_item.done", "output_index": 1, "item": item}));
            }
            None => {
                s += &ev(
                    serde_json::json!({"type": "response.output_item.added", "output_index": 1, "item": {"type": "message", "id": "msg_1"}}),
                );
                s += &ev(serde_json::json!({"type": "response.output_text.delta", "output_index": 1, "delta": text}));
                s += &ev(
                    serde_json::json!({"type": "response.output_item.done", "output_index": 1, "item": {"type": "message", "id": "msg_1", "role": "assistant", "content": [{"type": "output_text", "text": text}]}}),
                );
            }
        }
        s += &ev(
            serde_json::json!({"type": "response.completed", "response": {"usage": {"input_tokens": 80, "output_tokens": 20}}}),
        );
        s
    }

    #[test]
    fn a_new_model_rejection_drops_only_that_tool_and_its_include() {
        let (url, server) = serve(vec![
            r#"{"error":{"message":"Tool 'code_interpreter' is not supported with this model."}}"#.into(),
            sse_gpt(None, "Hello!"),
        ]);
        let (mut o, dir) = options(&url);
        o.provider = Some(tasuke_models::CloudProvider::OpenAi);
        o.model = "gpt-future".into();
        o.api_key = Some("test".into());
        o.tools.openai.code_interpreter = true;
        o.tools.openai.image_generation = true;
        let session = Session::create(&dir).unwrap();
        let turn = crate::Agent::start(&session, "say hello", o);
        let events = drain(&turn, |_| None);
        assert!(events.iter().any(|e| matches!(e, Event::TurnFinished { reason: FinishReason::Answered, .. })));
        let seen = server.join().unwrap();
        assert!(seen[0].contains("code_interpreter_call.outputs"));
        assert!(!seen[1].contains("code_interpreter"));
        assert!(seen[1].contains("image_generation"));
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn chatgpt_turn_keeps_functions_and_search_with_every_builtin_selected() {
        let (url, server) = serve(vec![sse_gpt(None, "Hello!")]);
        let (mut o, dir) = options(&url);
        o.provider = Some(tasuke_models::CloudProvider::OpenAi);
        o.model = "gpt-6.3-astra".into();
        o.api_key = Some("test-subscription".into());
        o.subscription_auth = true;
        for spec in tasuke_models::OPENAI_TOOL_SPECS {
            assert!(o.tools.openai.set(spec.id, true));
        }
        o.tools.openai.file_search_vector_store_ids.push("vs_test".into());
        let session = Session::create(&dir).unwrap();
        let turn = crate::Agent::start(&session, "say hello", o);
        let events = drain(&turn, |_| None);
        assert!(events.iter().any(|e| matches!(e, Event::TurnFinished { reason: FinishReason::Answered, .. })));
        let seen = server.join().unwrap();
        let body: serde_json::Value = serde_json::from_str(&seen[0]).unwrap();
        let tools = body["tools"].as_array().unwrap();
        assert!(tools.iter().any(|t| t["type"] == "function"));
        assert!(tools.iter().any(|t| t["type"] == "web_search"));
        assert!(tools.iter().all(|t| t["type"] == "function" || t["type"] == "web_search"));
        assert_eq!(
            body["include"],
            serde_json::json!(["reasoning.encrypted_content", "web_search_call.action.sources"])
        );
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn a_gpt_turn_sends_back_its_reasoning_and_the_call_output() {
        let (url, server) = serve(vec![
            sse_gpt(Some(("run_command", serde_json::json!({"command": "echo looked", "purpose": "look"}))), ""),
            sse_gpt(None, "All done."),
        ]);
        let (mut o, dir) = options(&url);
        o.provider = Some(tasuke_models::CloudProvider::OpenAi);
        o.model = "gpt-6-luna".into();
        o.api_key = Some("sk-test".into());
        let session = Session::create(&dir).unwrap();
        let turn = crate::Agent::start(&session, "check things", o);
        let events = drain(&turn, |_| Some(Decision::Allow));
        assert!(
            events.iter().any(|e| matches!(e, Event::TurnFinished { reason: FinishReason::Answered, .. })),
            "{events:?}"
        );
        let seen = server.join().unwrap();
        let first: serde_json::Value = serde_json::from_str(&seen[0]).unwrap();
        assert_eq!(first["store"], false);
        assert!(first["instructions"].as_str().unwrap().contains("in OpenAI's cloud"));
        let second: serde_json::Value = serde_json::from_str(&seen[1]).unwrap();
        let input = second["input"].as_array().unwrap();
        assert_eq!(input[1], serde_json::json!({"type": "reasoning", "summary": [], "encrypted_content": "gAAA"}));
        assert_eq!(input[2]["type"], "function_call");
        assert_eq!(input[2]["call_id"], "call_9");
        assert!(input[2].get("id").is_none() && input[2].get("status").is_none(), "{}", input[2]);
        assert_eq!(input[3]["type"], "function_call_output");
        assert_eq!(input[3]["call_id"], "call_9");
        assert!(input[3]["output"].as_str().unwrap().contains("looked"));
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn live_command_mode_changes_apply_to_the_next_call() {
        use tasuke_models::PermissionMode;
        let call = |n| sse_call("run_command", serde_json::json!({"command": format!("touch /dev/null/test{n}"), "purpose": "test"}));
        let (url, server) = serve(vec![call(1), call(2), sse_text("Done.")]);
        let (mut o, dir) = options(&url);
        o.act = true;
        o.set_permission_mode(PermissionMode::Manual);
        let session = Session::create(&dir).unwrap();
        let turn = crate::Agent::start(&session, "check things", o);
        let events = drain(&turn, |_| {
            turn.control().set_command_mode(true, PermissionMode::Bypass);
            Some(Decision::Deny { note: None })
        });
        let asks: Vec<_> = events.iter().filter_map(|e| match e {
            Event::ToolCall { needs, .. } => Some(needs.asks()),
            _ => None,
        }).collect();
        assert_eq!(asks, [true, false], "{events:?}");
        assert_eq!(events.iter().filter(|e| matches!(e, Event::ToolStarted { .. })).count(), 1);
        server.join().unwrap();
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn a_turn_runs_tools_asks_and_answers() {
        let (url, server) = serve(vec![
            sse_call("run_command", serde_json::json!({"command": "echo looked", "purpose": "look"})),
            sse_call("run_command", serde_json::json!({"command": "touch /nonexistent-dir/x", "purpose": "change"})),
            sse_text("All done."),
        ]);
        let (o, dir) = options(&url);
        let session = Session::create(&dir).unwrap();
        let expected_model = o.model.clone();
        let turn = crate::Agent::start(&session, "check things", o);
        let events = drain(&turn, |_| Some(Decision::Deny { note: Some("not now".into()) }));
        let kinds: Vec<&str> = events
            .iter()
            .map(|e| match e {
                Event::TurnStarted { .. } => "start",
                Event::ToolCall { needs: Approval::None, .. } => "call",
                Event::ToolCall { .. } => "ask",
                Event::ToolStarted { .. } => "run",
                Event::ToolOutput { .. } => "out",
                Event::TextDelta { .. } => "text",
                Event::UsageUpdate { .. } => "usage",
                Event::TurnFinished { reason: FinishReason::Answered, .. } => "end",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["start", "call", "run", "out", "ask", "out", "text", "usage", "end"], "{events:?}");
        let Event::ToolOutput { output, .. } = &events[3] else { panic!() };
        assert!(output.text.contains("looked"));
        let Event::ToolOutput { output, .. } = &events[5] else { panic!() };
        assert_eq!(output.status, ToolStatus::Denied);
        let seen = server.join().unwrap();
        assert!(seen[0].contains("<environment>"));
        assert!(seen[2].contains("looked") && seen[2].contains("They said: not now"));
        // The session can be read back and continued.
        let again = Session::load(&dir, session.id()).unwrap();
        assert_eq!(again.title(), "Check things");
        let (history, last) = again.history().unwrap();
        assert_eq!(last, TurnNumber(1));
        assert_eq!(history.len(), 6);
        let transcript = again.transcript().unwrap();
        assert!(transcript.iter().any(|e| matches!(e, crate::Entry::Event {
            event: Event::TurnStarted { provider: None, model: Some(id), .. }, ..
        } if id == &expected_model)));
        assert!(transcript.len() < 12, "deltas are coalesced: {}", transcript.len());
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn text_calls_run_and_cancel_stops_at_a_question() {
        let (url, _server) = serve(vec![
            sse_text(
                "<tool_call>{\"name\": \"run_command\", \"arguments\": {\"command\": \"echo hi\", \"purpose\": \"x\"}}</tool_call>",
            ),
            sse_call("run_as_root", serde_json::json!({"command": "systemctl restart x", "purpose": "fix"})),
        ]);
        let (o, dir) = options(&url);
        let session = Session::create(&dir).unwrap();
        let turn = crate::Agent::start(&session, "hi", o);
        let mut events = Vec::new();
        for e in turn.events() {
            if let Event::ToolCall { needs, .. } = &e
                && needs.asks()
            {
                turn.cancel();
            }
            events.push(e);
        }
        assert!(events.iter().any(|e| matches!(e, Event::ToolOutput { output, .. } if output.text.contains("hi"))));
        assert!(
            matches!(events.last(), Some(Event::TurnFinished { reason: FinishReason::Cancelled, .. })),
            "{events:?}"
        );
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn the_step_budget_ends_a_turn() {
        let call = || sse_call("run_command", serde_json::json!({"command": "true", "purpose": "x"}));
        let (url, _server) = serve(vec![call(), call(), call(), call()]);
        let (mut o, dir) = options(&url);
        o.step_budget = crate::StepBudget(2);
        let session = Session::create(&dir).unwrap();
        let events = drain(&crate::Agent::start(&session, "loop", o), |_| None);
        assert!(
            matches!(events.last(), Some(Event::TurnFinished { reason: FinishReason::StepBudget, .. })),
            "{events:?}"
        );
        std::fs::remove_dir_all(dir.path()).ok();
    }

    /// Run a turn on this thread and try the session's lock the moment its
    /// `TurnFinished` can be heard: the waker runs on the turn's own thread,
    /// right after each event is sent. Gives the events, whether the lock was
    /// free then, and what the session file held then.
    fn run_and_lock_when_finished(session: &Session, options: Options) -> (Vec<Event>, bool, Vec<Entry>) {
        let (ctl, handle) = Control::for_test();
        let arriving = Arc::new(Mutex::new(None::<Receiver<Event>>));
        let heard = Arc::new(Mutex::new((Vec::new(), None)));
        handle.set_waker({
            let (arriving, heard, session) = (arriving.clone(), heard.clone(), session.clone());
            move || {
                let (arriving, mut heard) = (arriving.lock().unwrap(), heard.lock().unwrap());
                for e in arriving.iter().flat_map(|events| events.try_iter()) {
                    if matches!(e, Event::TurnFinished { .. }) {
                        let free = session.try_lock_turn().unwrap().is_some();
                        heard.1 = Some((free, session.transcript().unwrap_or_default()));
                    }
                    heard.0.push(e);
                }
            }
        });
        *arriving.lock().unwrap() = Some(handle.split().1);
        run(session, "hi", options, &ctl);
        let mut heard = heard.lock().unwrap();
        let (free, saved) = heard.1.take().expect("the turn said it finished");
        (std::mem::take(&mut heard.0), free, saved)
    }

    #[test]
    fn a_finished_turn_is_saved_and_unlocked_before_anyone_hears_of_it() {
        let refusal = sse_text("").replace("\"stop\"", "\"refusal\"");
        let (url, server) = serve(vec![sse_text("Hello."), refusal, sse_text("Hello again.")]);
        let (o, dir) = options(&url);
        let session = Session::create(&dir).unwrap();
        for (turn, reason) in [(1, FinishReason::Answered), (2, FinishReason::Failed)] {
            let (events, free, saved) = run_and_lock_when_finished(&session, o.clone());
            assert!(matches!(events.last(), Some(Event::TurnFinished { reason: r, .. }) if *r == reason), "{events:?}");
            assert!(free, "{reason:?}: the session was still locked");
            // The whole turn is in the file by then, in the order it happened.
            let saved: Vec<Event> = saved
                .into_iter()
                .filter_map(|e| match e {
                    Entry::Event { turn: t, event } if t == TurnNumber(turn) => Some(event),
                    _ => None,
                })
                .collect();
            let persisted_live: Vec<Event> = events
                .into_iter()
                .filter(|e| !matches!(e, Event::UsageUpdate { .. } | Event::RateLimitUpdated { .. }))
                .collect();
            assert_eq!(saved, persisted_live, "{reason:?}");
        }

        // A conversation that can't be saved still ends, and lets go.
        std::fs::remove_file(session.path()).unwrap();
        let (events, free, _) = run_and_lock_when_finished(&session, o);
        assert!(matches!(&events[0], Event::Notice { text, .. } if text.contains("can't be saved")), "{events:?}");
        assert!(free, "unsaved: the session was still locked");
        server.join().unwrap();
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn a_message_sent_as_soon_as_a_turn_ends_is_answered() {
        const TURNS: usize = 25;
        let (url, server) = serve(vec![sse_text("Hello."); TURNS]);
        let (o, dir) = options(&url);
        let session = Session::create(&dir).unwrap();
        for i in 1..=TURNS {
            // Like the window: the next message goes out on `TurnFinished`,
            // without waiting for this turn's thread.
            let turn = crate::Agent::start(&session, "And now?", o.clone());
            let mut events = Vec::new();
            for e in turn.events() {
                events.push(e);
                if matches!(events.last(), Some(Event::TurnFinished { .. })) {
                    break;
                }
            }
            assert!(
                matches!(events.last(), Some(Event::TurnFinished { reason: FinishReason::Answered, .. })),
                "message {i}: {events:?}"
            );
        }
        assert_eq!(server.join().unwrap().len(), TURNS);
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn a_turn_is_refused_while_another_runs_and_writes_nothing() {
        let (o, dir) = options("http://127.0.0.1:9/v1");
        let session = Session::create(&dir).unwrap();
        let before = std::fs::read(session.path()).unwrap();
        let running = session.try_lock_turn().unwrap().expect("the running turn's lock");
        let (events, free, _) = run_and_lock_when_finished(&session, o);
        assert!(
            matches!(
                &events[..],
                [Event::Error { text, retryable: true }, Event::TurnFinished { reason: FinishReason::Cancelled, .. }]
                    if text.contains("Another turn is already running")
            ),
            "{events:?}"
        );
        assert!(!free, "the running turn keeps its lock");
        assert_eq!(std::fs::read(session.path()).unwrap(), before);
        drop(running);
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn text_calls_are_stripped_from_the_answer() {
        assert_eq!(strip_text_calls("Let me look.\n<tool_call>{\"name\":\"x\"}</tool_call>"), "Let me look.");
        assert_eq!(strip_text_calls("{\"name\": \"x\"}"), "");
        assert_eq!(strip_text_calls("Checking.\n```json\n{}\n```"), "Checking.");
    }

    #[test]
    fn fleet_remote_tools_hydrate_target_diffs_and_honor_allow_and_deny() {
        use std::path::PathBuf;
        use std::sync::{Arc, Mutex};
        use crate::SessionId;
        use crate::fleet_bridge::{
            FleetBridge, FleetDispatchOptions, FleetDispatchResult, FleetMachineSummary, FleetSessionDetail,
            FleetSessionSummary, FleetToolOutcome,
        };

        #[derive(Debug, Default)]
        struct TestFleet {
            approvals: Mutex<Vec<(String, String, Decision)>>,
        }

        impl FleetBridge for TestFleet {
            fn list_machines(&self) -> Result<Vec<FleetMachineSummary>, String> {
                Ok(Vec::new())
            }

            fn run_tool(
                &self,
                _machine: &str,
                tool: &str,
                _arguments: serde_json::Value,
                _act: bool,
                _permission_mode: tasuke_models::PermissionMode,
                _project: Option<&str>,
            ) -> Result<FleetToolOutcome, String> {
                match tool {
                    "run_command" => Ok(FleetToolOutcome::Completed {
                        call: ToolCall::RunCommand {
                            command: "uname -r".into(),
                            purpose: "kernel".into(),
                            timeout_seconds: 60,
                        },
                        output: ToolOutput::done("Linux 6.12"),
                    }),
                    "edit_file" => Ok(FleetToolOutcome::NeedsApproval {
                        approval_id: "rt_tok_edit".into(),
                        call: ToolCall::EditFile {
                            path: PathBuf::from("/home/alice/app.conf"),
                            old: "a=1".into(),
                            new: "a=2".into(),
                            diff: "--- /home/alice/app.conf\n+++ /home/alice/app.conf\n-a=1\n+a=2\n".into(),
                        },
                        reason: "It changes a file.".into(),
                    }),
                    "write_file" => Ok(FleetToolOutcome::NeedsApproval {
                        approval_id: "rt_tok_write".into(),
                        call: ToolCall::WriteFile {
                            path: PathBuf::from("/home/alice/new.txt"),
                            content: "hi\n".into(),
                            diff: "--- /dev/null\n+++ /home/alice/new.txt\n+hi\n".into(),
                        },
                        reason: "It creates a file.".into(),
                    }),
                    other => Err(format!("unexpected tool {other}")),
                }
            }

            fn approve_tool(&self, machine: &str, approval_id: &str, decision: Decision) -> Result<ToolOutput, String> {
                self.approvals
                    .lock()
                    .unwrap()
                    .push((machine.to_owned(), approval_id.to_owned(), decision.clone()));
                Ok(match decision {
                    Decision::Allow => ToolOutput::done("applied on target"),
                    Decision::Deny { .. } => ToolOutput::with_status(ToolStatus::Denied, "denied"),
                })
            }

            fn dispatch_turn(
                &self,
                _machine: &str,
                _request: &str,
                _opts: &FleetDispatchOptions,
                _cancel: &std::sync::atomic::AtomicBool,
            ) -> Result<FleetDispatchResult, String> {
                Err("unused".into())
            }

            fn list_sessions(&self, _machine: &str) -> Result<Vec<FleetSessionSummary>, String> {
                Ok(Vec::new())
            }

            fn read_session(&self, _machine: &str, _session_id: &SessionId) -> Result<FleetSessionDetail, String> {
                Err("unused".into())
            }
        }

        let (url, server) = serve(vec![
            sse_call(
                "machine_run",
                serde_json::json!({"machine": "sekka-5090", "command": "uname -r", "purpose": "kernel"}),
            ),
            sse_call(
                "machine_edit_file",
                serde_json::json!({"machine": "sekka-5090", "path": "~/app.conf", "old": "a=1", "new": "a=2"}),
            ),
            sse_call(
                "machine_write_file",
                serde_json::json!({"machine": "sekka-5090", "path": "~/new.txt", "content": "hi\n"}),
            ),
            sse_text("Done."),
        ]);
        let fleet = Arc::new(TestFleet::default());
        let (mut o, dir) = options(&url);
        o.fleet = Some(fleet.clone());
        let session = Session::create(&dir).unwrap();
        let turn = crate::Agent::start(&session, "update remote config", o);

        let mut ask_idx = 0usize;
        let events = drain(&turn, |ev| match ev {
            Event::ToolCall { call: ToolCall::MachineEditFile { machine, path, diff, .. }, .. } => {
                ask_idx += 1;
                assert_eq!(machine, "sekka-5090");
                assert_eq!(path, "/home/alice/app.conf");
                assert!(diff.contains("-a=1") && diff.contains("+a=2"), "{diff}");
                Some(Decision::Allow)
            }
            Event::ToolCall { call: ToolCall::MachineWriteFile { machine, path, diff, .. }, .. } => {
                ask_idx += 1;
                assert_eq!(machine, "sekka-5090");
                assert_eq!(path, "/home/alice/new.txt");
                assert!(diff.contains("+hi"), "{diff}");
                Some(Decision::Deny { note: Some("skip".into()) })
            }
            other => panic!("unexpected approval call: {other:?}"),
        });

        assert_eq!(ask_idx, 2);
        assert!(events.iter().any(|e| matches!(e, Event::TurnFinished { reason: FinishReason::Answered, .. })));
        assert!(events.iter().any(|e| matches!(
            e,
            Event::ToolCall { needs: Approval::Ask { reason }, call: ToolCall::MachineEditFile { .. }, .. }
            if reason.contains("[sekka-5090]")
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            Event::ToolOutput { output, .. } if output.status == ToolStatus::Done && output.text.contains("Linux 6.12")
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            Event::ToolOutput { output, .. } if output.status == ToolStatus::Done && output.text.contains("applied on target")
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            Event::ToolOutput { output, .. } if output.status == ToolStatus::Denied && output.text.contains("skip")
        )));

        let approvals = fleet.approvals.lock().unwrap().clone();
        assert_eq!(
            approvals,
            vec![
                ("sekka-5090".into(), "rt_tok_edit".into(), Decision::Allow),
                ("sekka-5090".into(), "rt_tok_write".into(), Decision::Deny { note: Some("skip".into()) }),
            ]
        );
        let _ = server.join();
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn cloud_http_rate_limit_headers_emit_live_event_and_persist_redacted_account() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            let mut len = 0usize;
            loop {
                line.clear();
                r.read_line(&mut line).unwrap();
                if let Some((k, v)) = line.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    len = v.trim().parse().unwrap_or(0);
                }
                if line.trim().is_empty() {
                    break;
                }
            }
            let mut body = vec![0u8; len];
            r.read_exact(&mut body).unwrap();
            let sse = concat!(
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi there.\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":320,\"input_tokens_details\":{\"cached_tokens\":200},\"output_tokens\":14}}}\n\n",
                "data: [DONE]\n\n"
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: text/event-stream\r\n\
                 x-ratelimit-limit-requests: 500\r\n\
                 x-ratelimit-remaining-requests: 120\r\n\
                 x-ratelimit-reset-requests: 30s\r\n\
                 x-ratelimit-limit-tokens: 200000\r\n\
                 x-ratelimit-remaining-tokens: 180000\r\n\
                 x-ratelimit-reset-tokens: 12s\r\n\
                 Content-Length: {}\r\n\
                 Connection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            s.write_all(resp.as_bytes()).unwrap();
        });

        let root = std::env::temp_dir().join(format!("tasuke-rl-http-{}", random_hex(4)));
        let dir = DataDir::new(root.clone());
        let session = Session::create(&dir).unwrap();
        let mut o = Options::new(&url, "gpt-5.4-mini");
        o.data_dir = dir.clone();
        o.provider = Some(tasuke_models::CloudProvider::OpenAi);
        o.api_key = Some("sk-proj-supersecretkeyvalue9876".into());
        o.base_url = url;
        o.context_fallback = Tokens(272_000);

        let handle = crate::Agent::start(&session, "hello", o);
        let events: Vec<Event> = handle.events().into_iter().collect();
        handle.join();
        server.join().unwrap();

        let rl = events
            .iter()
            .find_map(|e| match e {
                Event::RateLimitUpdated { snapshot } => Some(snapshot.clone()),
                _ => None,
            })
            .expect("expected live RateLimitUpdated event");
        assert_eq!(rl.provider, tasuke_models::CloudProvider::OpenAi);
        assert_eq!(rl.auth_kind, tasuke_models::LimitAuthKind::ApiKey);
        assert!(!rl.account_key.contains("supersecret"), "raw API key must never leak: {}", rl.account_key);
        assert_eq!(rl.windows.len(), 2);
        assert_eq!(rl.windows[0].id, "requests");
        assert_eq!(rl.windows[0].remaining, Some(120));
        assert_eq!(rl.windows[0].limit, Some(500));

        // Persisted to limits.json without raw key, and excluded from session JSONL.
        let limits_raw = std::fs::read_to_string(root.join("limits.json")).unwrap();
        assert!(!limits_raw.contains("supersecret"), "{limits_raw}");
        let loaded = tasuke_models::RateLimitStore::load(&root.join("limits.json"));
        assert_eq!(loaded.snapshots.len(), 1);
        let session_raw = std::fs::read_to_string(session.path()).unwrap();
        assert!(!session_raw.contains("rate_limit_updated"), "{session_raw}");

        std::fs::remove_dir_all(root).ok();
    }
}

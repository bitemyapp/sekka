//! A conversation as it reads: the agent's events folded into items, in
//! the order they happened. Answers are Markdown, parsed as they stream;
//! reasoning keeps when it began and ended ("Thought for 4 s"); each tool
//! call is one item from its card or row to its output; notices and
//! errors stand where they arose.
//!
//! Folding is the whole of it: [`Transcript::apply`] takes one event and
//! the time it came, so a session read from disk and a turn arriving live
//! make the same transcript.

use std::sync::Arc;

use crate::agent::{Approval, Described, Event, FinishReason, Level, Outcome, ToolCall, ToolOutput, Usage};
use crate::approval::Gate;
use crate::attachments::Attachment;
use crate::markdown::{self, Doc};

/// Milliseconds since the Unix epoch.
pub type Millis = i64;

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Stable within its transcript: the key its widgets keep state by.
    pub id: u64,
    pub body: Body,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    User {
        text: String,
        attachments: Vec<Attachment>,
        at: Millis,
    },
    Answer(Answer),
    Reasoning(Reasoning),
    /// Boxed: a call, its description and its output are much larger than
    /// the other items.
    Tool(Box<Tool>),
    Notice {
        level: Level,
        text: String,
    },
    Error {
        text: String,
        retryable: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub model: Option<crate::app::ModelChoice>,
    pub text: String,
    pub doc: Arc<Doc>,
    /// Still being written.
    pub open: bool,
    /// The turn's first answer, which carries its heading.
    pub first: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reasoning {
    pub text: String,
    pub started: Millis,
    pub ended: Option<Millis>,
}

impl Reasoning {
    /// "Thought for 4 s": whole seconds, at least one.
    pub fn seconds(&self) -> Option<i64> {
        self.ended.map(|e| ((e - self.started + 500) / 1000).max(1))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub call_id: String,
    pub call: ToolCall,
    pub described: Described,
    /// Its approval, if it needed one.
    pub gate: Option<Gate>,
    /// It only looks (see [`ToolCall::looks_only`]).
    pub looks: bool,
    pub state: ToolState,
    pub output: Option<ToolOutput>,
    pub started: Millis,
    pub ended: Option<Millis>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolState {
    /// Not started: waiting for its approval, or for the agent.
    Waiting,
    Running,
    Done {
        exit: Option<i32>,
    },
    /// It ran and failed (a command's non-zero exit), or couldn't run.
    Failed {
        exit: Option<i32>,
    },
    TimedOut,
    Denied,
    /// The policy never runs it: why.
    Refused {
        reason: String,
    },
    /// The turn ended before it ran or finished.
    Stopped,
}

impl ToolState {
    /// Its state in words, as the row says it.
    pub fn words(&self) -> String {
        match self {
            ToolState::Waiting => "waiting".into(),
            ToolState::Running => "running".into(),
            ToolState::Done { exit: Some(code) } => format!("done (exit {code})"),
            ToolState::Done { exit: None } => "done".into(),
            ToolState::Failed { exit: Some(code) } => format!("failed (exit {code})"),
            ToolState::Failed { exit: None } => "failed".into(),
            ToolState::TimedOut => "timed out".into(),
            ToolState::Denied => "not run".into(),
            ToolState::Refused { .. } => "never run".into(),
            ToolState::Stopped => "stopped".into(),
        }
    }

    /// Still to finish: waiting or running.
    pub fn is_open(&self) -> bool {
        matches!(self, ToolState::Waiting | ToolState::Running)
    }

    /// It went wrong (not a person's no).
    pub fn is_failure(&self) -> bool {
        matches!(self, ToolState::Failed { .. } | ToolState::TimedOut)
    }
}

/// Cumulative and in-flight token/context usage for one conversation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConversationUsage {
    /// Sums across all completed turns.
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub cache_write_tokens: u64,
    pub completion_tokens: u64,
    pub requests: u32,
    pub tool_calls: u32,
    pub turns: u32,
    /// The most recently completed turn's usage (when non-empty).
    pub last_turn: Option<Usage>,
    /// Live usage for the currently running turn, updated mid-turn.
    pub live_turn: Option<Usage>,
    /// Latest known context fill in tokens.
    pub context_tokens: u64,
    /// Latest known context window size in tokens, as reported by the backend.
    pub context_window: Option<u64>,
}

impl ConversationUsage {
    pub fn has_data(&self) -> bool {
        self.turns > 0
            || self.context_tokens > 0
            || self.live_turn.as_ref().is_some_and(|u| !u.is_empty())
            || self.last_turn.as_ref().is_some_and(|u| !u.is_empty())
    }

    /// The live turn's usage while streaming, else the last completed turn.
    pub fn active_turn(&self) -> Option<&Usage> {
        self.live_turn.as_ref().or(self.last_turn.as_ref())
    }

    pub fn is_live(&self) -> bool {
        self.live_turn.is_some()
    }

    pub fn current_context_tokens(&self) -> u64 {
        if let Some(live) = &self.live_turn {
            let live_ctx = live.context_tokens();
            if live_ctx > 0 {
                return live_ctx;
            }
        }
        self.context_tokens
    }

    pub fn total_prompt_tokens(&self) -> u64 {
        self.prompt_tokens.saturating_add(self.live_turn.map_or(0, |u| u.prompt_tokens))
    }

    pub fn total_cached_tokens(&self) -> u64 {
        self.cached_tokens.saturating_add(self.live_turn.map_or(0, |u| u.cached_tokens))
    }

    pub fn total_cache_write_tokens(&self) -> u64 {
        self.cache_write_tokens.saturating_add(self.live_turn.map_or(0, |u| u.cache_write_tokens))
    }

    pub fn total_completion_tokens(&self) -> u64 {
        self.completion_tokens.saturating_add(self.live_turn.map_or(0, |u| u.completion_tokens))
    }

    pub fn total_tokens(&self) -> u64 {
        self.total_prompt_tokens().saturating_add(self.total_completion_tokens())
    }

    pub fn total_turns(&self) -> u32 {
        self.turns + u32::from(self.live_turn.as_ref().is_some_and(|u| !u.is_empty()))
    }

    fn on_turn_started(&mut self) {
        self.live_turn = None;
    }

    fn on_usage_update(&mut self, usage: Usage) {
        if let Some(w) = usage.context_window.filter(|&w| w > 0) {
            self.context_window = Some(w);
        }
        let ctx = usage.context_tokens();
        if ctx > 0 {
            self.context_tokens = ctx;
        }
        if !usage.is_empty() || usage.context_window.is_some() {
            self.live_turn = Some(usage);
        }
    }

    fn on_turn_finished(&mut self, usage: Usage) {
        let fallback_live = self.live_turn.take();
        let effective = if !usage.is_empty() {
            usage
        } else if let Some(live) = fallback_live {
            live
        } else {
            if let Some(w) = usage.context_window.filter(|&w| w > 0) {
                self.context_window = Some(w);
            }
            return;
        };
        if let Some(w) = effective.context_window.filter(|&w| w > 0) {
            self.context_window = Some(w);
        }
        let ctx = effective.context_tokens();
        if ctx > 0 {
            self.context_tokens = ctx;
        }
        self.prompt_tokens = self.prompt_tokens.saturating_add(effective.prompt_tokens);
        self.cached_tokens = self.cached_tokens.saturating_add(effective.cached_tokens);
        self.cache_write_tokens = self.cache_write_tokens.saturating_add(effective.cache_write_tokens);
        self.completion_tokens = self.completion_tokens.saturating_add(effective.completion_tokens);
        self.requests = self.requests.saturating_add(effective.requests);
        self.tool_calls = self.tool_calls.saturating_add(effective.tool_calls);
        self.turns = self.turns.saturating_add(1);
        self.last_turn = Some(effective);
    }

    fn on_error(&mut self) {
        if let Some(live) = self.live_turn.take()
            && !live.is_empty()
        {
            self.on_turn_finished(live);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transcript {
    pub items: Vec<Item>,
    /// Identity from this turn's events. Legacy sessions can lack it.
    pub model: Option<crate::app::ModelChoice>,
    turn_start: usize,
    /// A turn is under way.
    pub busy: bool,
    /// The last finished turn's decode speed, in tokens a second.
    pub decode_tps: Option<f32>,
    /// Cumulative and live token / context usage for this conversation.
    pub usage: ConversationUsage,
    /// The notes changed during the last events applied.
    pub memory_changed: bool,
    /// Bumped with every change, for views that cache by it.
    pub revision: u64,
    next_id: u64,
    /// The pull requests and issues linked to, as far as they were looked for.
    pub(crate) links: crate::links::Links,
}

impl Transcript {
    pub fn new() -> Transcript {
        Transcript::default()
    }

    /// Replay events, as a session's file holds them, with their times.
    pub fn replay(events: impl IntoIterator<Item = (Millis, Event)>) -> Transcript {
        let mut t = Transcript::new();
        for (at, e) in events {
            t.apply(e, at);
        }
        t
    }

    fn push(&mut self, body: Body) {
        self.next_id += 1;
        self.items.push(Item { id: self.next_id, body });
    }

    /// The person's message, as it's sent.
    pub fn user(&mut self, text: &str, at: Millis) {
        self.user_with_attachments(text, Vec::new(), at);
    }

    /// The person's message with optional photo/file attachments.
    pub fn user_with_attachments(&mut self, text: &str, attachments: Vec<Attachment>, at: Millis) {
        self.end_reasoning(at);
        self.close_answer();
        self.model = None;
        self.push(Body::User { text: text.to_owned(), attachments, at });
        self.revision += 1;
    }

    /// The person's last message: what Retry sends again.
    pub fn last_prompt(&self) -> Option<&str> {
        self.items.iter().rev().find_map(|i| match &i.body {
            Body::User { text, .. } => Some(text.as_str()),
            _ => None,
        })
    }

    /// The person's last message and its attachments: what Retry sends again.
    pub fn last_user(&self) -> Option<(&str, &[Attachment])> {
        self.items.iter().rev().find_map(|i| match &i.body {
            Body::User { text, attachments, .. } => Some((text.as_str(), attachments.as_slice())),
            _ => None,
        })
    }

    /// Timestamp of the person's most recent message, if any.
    pub fn last_user_at(&self) -> Option<Millis> {
        self.items.iter().rev().find_map(|i| match &i.body {
            Body::User { at, .. } => Some(*at),
            _ => None,
        })
    }

    pub fn tool_mut(&mut self, call_id: &str) -> Option<&mut Tool> {
        self.items.iter_mut().rev().find_map(|i| match &mut i.body {
            Body::Tool(t) if t.call_id == call_id => Some(&mut **t),
            _ => None,
        })
    }

    pub fn tool(&self, call_id: &str) -> Option<&Tool> {
        self.items.iter().rev().find_map(|i| match &i.body {
            Body::Tool(t) if t.call_id == call_id => Some(&**t),
            _ => None,
        })
    }

    /// The approval waiting for the person, if one is.
    pub fn pending_approval(&self) -> Option<&Tool> {
        self.items.iter().rev().find_map(|i| match &i.body {
            Body::Tool(t) if t.gate.as_ref().is_some_and(Gate::is_pending) => Some(&**t),
            _ => None,
        })
    }

    fn end_reasoning(&mut self, at: Millis) {
        if let Some(Item { body: Body::Reasoning(r), .. }) = self.items.last_mut()
            && r.ended.is_none()
        {
            r.ended = Some(at);
        }
    }

    fn close_answer(&mut self) {
        for i in self.items.iter_mut().rev() {
            match &mut i.body {
                Body::Answer(a) => {
                    a.open = false;
                    return;
                }
                Body::User { .. } => return,
                _ => {}
            }
        }
    }

    /// Whether this turn has an answer yet (since the last message).
    fn answered(&self) -> bool {
        for i in self.items.iter().rev() {
            match &i.body {
                Body::Answer(_) => return true,
                Body::User { .. } => return false,
                _ => {}
            }
        }
        false
    }

    pub fn apply(&mut self, event: Event, at: Millis) {
        self.revision += 1;
        match event {
            Event::TurnStarted { model, .. } => {
                self.busy = true;
                self.turn_start = self.items.len();
                self.model = model;
                self.usage.on_turn_started();
            }
            Event::ReasoningDelta { text } => {
                self.close_answer();
                match self.items.last_mut() {
                    Some(Item { body: Body::Reasoning(r), .. }) if r.ended.is_none() => r.text.push_str(&text),
                    _ => self.push(Body::Reasoning(Reasoning { text, started: at, ended: None })),
                }
            }
            Event::TextDelta { text } => {
                self.end_reasoning(at);
                if let Some(Item { body: Body::Answer(a), .. }) = self.items.last_mut()
                    && a.open
                {
                    a.text.push_str(&text);
                    a.doc = Arc::new(markdown::parse(&a.text));
                    return;
                }
                // Whitespace between a tool's output and the next answer
                // isn't an answer of its own.
                if text.trim().is_empty() {
                    return;
                }
                let first = !self.answered();
                let text = text.trim_start().to_owned();
                let doc = Arc::new(markdown::parse(&text));
                self.push(Body::Answer(Answer { text, doc, open: true, first, model: self.model.clone() }));
            }
            Event::ToolCall { id, call, needs } => {
                self.end_reasoning(at);
                self.close_answer();
                let looks = call.looks_only(&needs);
                let (gate, state) = match &needs {
                    Approval::None => (None, ToolState::Waiting),
                    Approval::Ask { reason } => (Some(Gate::pending(reason.clone(), false)), ToolState::Waiting),
                    Approval::AskRoot { reason } => (Some(Gate::pending(reason.clone(), true)), ToolState::Waiting),
                    Approval::Refused { reason } => (None, ToolState::Refused { reason: reason.clone() }),
                };
                let described = call.describe();
                let refused = matches!(state, ToolState::Refused { .. });
                if let Some(existing) = self.tool_mut(&id) {
                    existing.call = call;
                    existing.described = described;
                    existing.looks = looks;
                    if gate.is_some() || refused {
                        existing.gate = gate;
                        existing.state = state;
                    }
                    if refused && existing.ended.is_none() {
                        existing.ended = Some(at);
                    }
                    return;
                }
                self.push(Body::Tool(Box::new(Tool {
                    call_id: id,
                    call,
                    described,
                    gate,
                    looks,
                    state,
                    output: None,
                    started: at,
                    ended: refused.then_some(at),
                })));
            }
            Event::ToolStarted { id } => {
                if let Some(t) = self.tool_mut(&id) {
                    if let Some(g) = &mut t.gate {
                        g.started();
                    }
                    if !matches!(t.state, ToolState::Denied | ToolState::Refused { .. }) {
                        t.state = ToolState::Running;
                    }
                }
            }
            Event::ToolOutput { id, output } => {
                if let Some(t) = self.tool_mut(&id) {
                    if output.refused() {
                        if let Some(g) = &mut t.gate {
                            g.refused();
                        }
                        if !matches!(t.state, ToolState::Refused { .. }) {
                            t.state = ToolState::Denied;
                        }
                    } else {
                        if let Some(g) = &mut t.gate {
                            g.started();
                        }
                        t.state = match (output.outcome, output.exit) {
                            (Outcome::TimedOut, _) => ToolState::TimedOut,
                            (Outcome::Cancelled, _) => ToolState::Stopped,
                            (Outcome::Failed, exit) => ToolState::Failed { exit },
                            (_, Some(code)) if code != 0 => ToolState::Failed { exit: Some(code) },
                            (_, exit) => ToolState::Done { exit },
                        };
                    }
                    t.output = Some(output);
                    if t.ended.is_none() {
                        t.ended = Some(at);
                    }
                }
            }
            Event::MemoryChanged => self.memory_changed = true,
            Event::Notice { level, text } => {
                self.end_reasoning(at);
                self.push(Body::Notice { level, text });
            }
            Event::UsageUpdate { usage } => {
                self.usage.on_usage_update(usage);
            }
            Event::RateLimitUpdated { .. } => {}
            Event::TurnFinished { reason, usage, decode_tps, resolved_model } => {
                // ACP can retain a different model than the one requested.
                if let (Some(id), Some(crate::app::ModelChoice::Cloud(r))) = (resolved_model, &mut self.model) {
                    r.id = id;
                    for item in &mut self.items[self.turn_start..] {
                        if let Body::Answer(a) = &mut item.body {
                            a.model.clone_from(&self.model);
                        }
                    }
                }
                self.usage.on_turn_finished(usage);
                self.finish(at);
                if decode_tps.is_some() {
                    self.decode_tps = decode_tps;
                }
                if reason == FinishReason::Cancelled {
                    self.push(Body::Notice { level: Level::Info, text: "Stopped.".into() });
                }
            }
            Event::Error { text, retryable } => {
                self.usage.on_error();
                self.finish(at);
                self.push(Body::Error { text, retryable });
            }
        }
    }

    /// The turn is over: whatever was open closes, and whatever waited
    /// won't run.
    fn finish(&mut self, at: Millis) {
        self.busy = false;
        self.end_reasoning(at);
        self.close_answer();
        for i in &mut self.items {
            if let Body::Tool(t) = &mut i.body {
                if let Some(g) = &mut t.gate {
                    g.turn_ended();
                }
                if matches!(t.state, ToolState::Waiting | ToolState::Running) {
                    t.state = ToolState::Stopped;
                    if t.ended.is_none() {
                        t.ended = Some(at);
                    }
                }
            }
        }
    }

    /// The person answered a card: the decision to send, if it was theirs
    /// to make (once).
    pub fn decide(&mut self, call_id: &str, decision: crate::agent::Decision) -> Option<crate::agent::Decision> {
        let t = self.tool_mut(call_id)?;
        let gate = t.gate.as_mut()?;
        let sent = gate.decide(decision).ok()?;
        if matches!(sent, crate::agent::Decision::Deny { .. }) {
            t.state = ToolState::Denied;
        }
        self.revision += 1;
        Some(sent)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::agent::{Decision, Usage};

    fn finished() -> Event {
        Event::TurnFinished {
            reason: FinishReason::Done,
            usage: Usage::default(),
            decode_tps: Some(70.4),
            resolved_model: None,
        }
    }

    fn texts(t: &Transcript) -> Vec<String> {
        t.items
            .iter()
            .map(|i| match &i.body {
                Body::User { text, .. } => format!("user: {text}"),
                Body::Answer(a) => format!("answer{}: {}", if a.open { " (open)" } else { "" }, a.text),
                Body::Reasoning(r) => format!("reasoning: {}", r.text),
                Body::Tool(t) => format!("tool {}: {}", t.call_id, t.state.words()),
                Body::Notice { text, .. } => format!("notice: {text}"),
                Body::Error { text, .. } => format!("error: {text}"),
            })
            .collect()
    }

    #[test]
    fn deltas_fold_into_reasoning_then_an_answer() {
        let mut t = Transcript::new();
        t.user("Why is it slow?", 0);
        t.apply(Event::TurnStarted { turn: 1, model: None }, 10);
        t.apply(Event::ReasoningDelta { text: "Let me ".into() }, 100);
        t.apply(Event::ReasoningDelta { text: "look.".into() }, 900);
        t.apply(Event::TextDelta { text: "It's **swap**".into() }, 4100);
        t.apply(Event::TextDelta { text: " pressure.".into() }, 4200);
        assert!(t.busy);
        assert_eq!(
            texts(&t),
            ["user: Why is it slow?", "reasoning: Let me look.", "answer (open): It's **swap** pressure."]
        );
        let Body::Reasoning(r) = &t.items[1].body else { panic!() };
        assert_eq!(r.seconds(), Some(4), "from its first delta to the answer's");
        t.apply(finished(), 4300);
        assert!(!t.busy);
        assert_eq!(t.decode_tps, Some(70.4));
        let Body::Answer(a) = &t.items[2].body else { panic!() };
        assert!(!a.open && a.first);
        assert!(matches!(a.doc.blocks.first(), Some(markdown::Block::Paragraph(_))));
    }

    #[test]
    fn a_tool_call_ends_the_answer_before_it_and_the_next_text_is_a_new_one() {
        let mut t = Transcript::new();
        t.user("Is the sound on?", 0);
        t.apply(Event::TextDelta { text: "I'll check.".into() }, 10);
        t.apply(
            Event::ToolCall {
                id: "c1".into(),
                call: ToolCall::new("run_command", json!({"command": "wpctl status"})),
                needs: Approval::None,
            },
            20,
        );
        t.apply(Event::ToolStarted { id: "c1".into() }, 30);
        assert_eq!(t.tool("c1").unwrap().state, ToolState::Running);
        t.apply(
            Event::ToolOutput {
                id: "c1".into(),
                output: ToolOutput { text: "ok".into(), exit: Some(0), ..Default::default() },
            },
            40,
        );
        t.apply(Event::TextDelta { text: "\n\n".into() }, 45);
        t.apply(Event::TextDelta { text: "It's muted.".into() }, 50);
        t.apply(finished(), 60);
        assert_eq!(
            texts(&t),
            ["user: Is the sound on?", "answer: I'll check.", "tool c1: done (exit 0)", "answer: It's muted."]
        );
        let Body::Answer(second) = &t.items[3].body else { panic!() };
        assert!(!second.first, "only the turn's first answer carries the heading");
    }

    #[test]
    fn exit_codes_and_refusals_are_told_apart() {
        let mut t = Transcript::new();
        for (id, exit) in [("a", Some(0)), ("b", Some(1)), ("c", None)] {
            t.apply(
                Event::ToolCall { id: id.into(), call: ToolCall::new("run_command", json!({})), needs: Approval::None },
                0,
            );
            t.apply(Event::ToolOutput { id: id.into(), output: ToolOutput { exit, ..Default::default() } }, 1);
        }
        assert_eq!(t.tool("a").unwrap().state.words(), "done (exit 0)");
        assert_eq!(t.tool("b").unwrap().state.words(), "failed (exit 1)");
        assert_eq!(t.tool("c").unwrap().state.words(), "done");
    }

    #[test]
    fn an_approval_waits_then_runs_once_allowed() {
        let mut t = Transcript::new();
        t.apply(Event::TurnStarted { turn: 1, model: None }, 0);
        t.apply(
            Event::ToolCall {
                id: "fix".into(),
                call: ToolCall::new("run_command", json!({"command": "systemctl --user restart wireplumber"})),
                needs: Approval::Ask { reason: "It restarts a service".into() },
            },
            10,
        );
        assert_eq!(t.pending_approval().map(|t| t.call_id.as_str()), Some("fix"));
        assert_eq!(t.decide("fix", Decision::Allow), Some(Decision::Allow));
        assert_eq!(t.decide("fix", Decision::Allow), None, "answered once");
        assert!(t.pending_approval().is_none());
        t.apply(Event::ToolStarted { id: "fix".into() }, 20);
        let tool = t.tool("fix").unwrap();
        assert_eq!((tool.gate.clone(), tool.state.clone()), (Some(Gate::Allowed), ToolState::Running));
    }

    #[test]
    fn dont_run_denies_and_stopping_withdraws_an_open_card() {
        let mut t = Transcript::new();
        let ask = |id: &str| Event::ToolCall {
            id: id.into(),
            call: ToolCall::new("write_file", json!({"path": "/tmp/x", "content": "y"})),
            needs: Approval::Ask { reason: "It writes a file".into() },
        };
        t.apply(Event::TurnStarted { turn: 1, model: None }, 0);
        t.apply(ask("one"), 1);
        t.decide("one", Decision::Deny { note: None });
        assert_eq!(t.tool("one").unwrap().state, ToolState::Denied);
        // The agent reports the refusal back; it stays denied.
        t.apply(
            Event::ToolOutput {
                id: "one".into(),
                output: ToolOutput { outcome: Outcome::Denied, ..Default::default() },
            },
            2,
        );
        assert_eq!(t.tool("one").unwrap().state, ToolState::Denied);
        t.apply(ask("two"), 3);
        t.apply(
            Event::TurnFinished {
                reason: FinishReason::Cancelled,
                usage: Usage::default(),
                decode_tps: None,
                resolved_model: None,
            },
            4,
        );
        let two = t.tool("two").unwrap();
        assert_eq!((two.gate.clone(), two.state.clone()), (Some(Gate::Withdrawn), ToolState::Stopped));
        assert_eq!(texts(&t).last().unwrap(), "notice: Stopped.");
        assert_eq!(t.decode_tps, None, "a stopped turn keeps the speed before it");
    }

    #[test]
    fn an_error_ends_the_turn_and_retry_sends_the_last_message_again() {
        let mut t = Transcript::new();
        t.user("Free some disk space", 0);
        t.apply(Event::TurnStarted { turn: 1, model: None }, 1);
        t.apply(Event::Error { text: "The model server stopped answering.".into(), retryable: true }, 2);
        assert!(!t.busy);
        assert_eq!(t.last_prompt(), Some("Free some disk space"));
        assert!(matches!(t.items.last().unwrap().body, Body::Error { retryable: true, .. }));
    }

    #[test]
    fn a_session_replays_to_the_same_transcript() {
        let events = vec![
            (0, Event::TurnStarted { turn: 1, model: None }),
            (5, Event::TextDelta { text: "Hello".into() }),
            (9, finished()),
        ];
        let mut live = Transcript::new();
        for (at, e) in events.clone() {
            live.apply(e, at);
        }
        assert_eq!(Transcript::replay(events).items, live.items);
    }

    #[test]
    fn duplicate_tool_call_id_updates_in_place() {
        let mut t = Transcript::new();
        t.apply(
            Event::ToolCall {
                id: "tc-1".into(),
                call: ToolCall::new("acp_tool", json!({"title": "git status", "kind": "execute", "read_only": true})),
                needs: Approval::None,
            },
            1,
        );
        t.apply(
            Event::ToolCall {
                id: "tc-1".into(),
                call: ToolCall::new("acp_tool", json!({"title": "rm -rf /tmp/x", "kind": "execute", "read_only": false})),
                needs: Approval::Ask { reason: "needs confirmation".into() },
            },
            2,
        );
        assert_eq!(t.items.len(), 1);
        let tool = t.tool("tc-1").unwrap();
        assert!(!tool.looks);
        assert!(tool.gate.is_some());
        assert_eq!(tool.described.target, "rm -rf /tmp/x");
    }

    #[test]
    fn transcript_tracks_live_usage_and_cumulative_totals() {
        let mut t = Transcript::new();
        assert!(!t.usage.has_data());

        t.user("First question", 0);
        t.apply(Event::TurnStarted { turn: 1, model: None }, 1);
        t.apply(
            Event::UsageUpdate {
                usage: Usage {
                    prompt_tokens: 4_000,
                    cached_tokens: 3_000,
                    completion_tokens: 150,
                    max_prompt_tokens: 4_000,
                    context_window: Some(200_000),
                    requests: 1,
                    tool_calls: 0,
                    ..Usage::default()
                },
            },
            2,
        );
        assert!(t.usage.has_data());
        assert!(t.usage.is_live());
        assert_eq!(t.usage.current_context_tokens(), 4_000);
        assert_eq!(t.usage.context_window, Some(200_000));
        assert_eq!(t.usage.total_tokens(), 4_150);

        t.apply(
            Event::TurnFinished {
                reason: FinishReason::Done,
                usage: Usage {
                    prompt_tokens: 9_000,
                    cached_tokens: 7_200,
                    completion_tokens: 420,
                    max_prompt_tokens: 5_000,
                    context_window: Some(200_000),
                    requests: 2,
                    tool_calls: 1,
                    ..Usage::default()
                },
                decode_tps: Some(64.0),
                resolved_model: None,
            },
            3,
        );
        assert!(!t.usage.is_live());
        assert_eq!(t.usage.turns, 1);
        assert_eq!(t.usage.current_context_tokens(), 5_000);
        assert_eq!(t.usage.total_prompt_tokens(), 9_000);
        assert_eq!(t.usage.total_completion_tokens(), 420);

        // Second turn streams live on top of turn 1 totals.
        t.user("Follow up", 4);
        t.apply(Event::TurnStarted { turn: 2, model: None }, 5);
        t.apply(
            Event::UsageUpdate {
                usage: Usage {
                    prompt_tokens: 6_200,
                    cached_tokens: 5_100,
                    completion_tokens: 80,
                    max_prompt_tokens: 6_200,
                    context_window: Some(200_000),
                    requests: 1,
                    tool_calls: 0,
                    ..Usage::default()
                },
            },
            6,
        );
        assert_eq!(t.usage.current_context_tokens(), 6_200);
        assert_eq!(t.usage.total_turns(), 2);
        assert_eq!(t.usage.total_prompt_tokens(), 15_200);
        assert_eq!(t.usage.total_completion_tokens(), 500);
    }
}

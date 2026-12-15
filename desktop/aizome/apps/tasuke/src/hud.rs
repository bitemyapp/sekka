//! The voice overlay: click-through, and never taking the focus (`aizome-tasuke --hud`).
//!
//! Subscribes to `tasuke-daemon` over `$XDG_RUNTIME_DIR/tasuke/agent.sock` and
//! renders a compact status pill + streaming response card on Aizome's
//! `Layer::Overlay` with `KeyboardInteractivity::None` and an empty pointer
//! input region (`set_input_region(window, Some(Vec::new()))`), so mouse clicks
//! and keyboard focus pass straight through to fullscreen/borderless games.

use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use aizome_kit::prelude::*;
use aizome_kit::{Anchors, KeyboardInteractivity, Layer, LayerOptions, Margins, row};
use tasuke_agent::{Event, Level, SessionId};
use tasuke_daemon::{DaemonClient, DaemonEvent, VoiceState, default_socket_path};
pub use tasuke_daemon::{HudInstanceLock, acquire_hud_lock, hud_pid_path, running_hud_pid, stop_running_hud};

pub const HUD_WIDTH: f64 = 380.0;
pub const HUD_COMPACT_HEIGHT: f64 = 58.0;
pub const HUD_MAX_HEIGHT: f64 = 372.0;
const AUTO_HIDE_REPLY: Duration = Duration::from_secs(6);
const AUTO_HIDE_ALERT: Duration = Duration::from_secs(8);
const MAX_REPLY_CHARS: usize = 320;

#[derive(Clone, Debug)]
pub enum HudMsg {
    Connected(bool),
    Daemon(DaemonEvent),
    AutoHide(u64),
}

/// Pure-Rust HUD state machine (unit-tested independently of Wayland).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HudState {
    pub connected: bool,
    pub voice_state: VoiceState,
    pub active_session: Option<SessionId>,
    pub prompt: Option<String>,
    pub reply: String,
    pub tool_note: Option<String>,
    pub vision_badge: Option<String>,
    pub alert: Option<(Level, String, String)>,
    pub notice: Option<String>,
    pub visible: bool,
    pub hide_generation: u64,
}

impl HudState {
    /// Apply a daemon event and return an optional auto-hide delay if the HUD
    /// should dismiss itself after remaining quiet.
    pub fn apply(&mut self, event: DaemonEvent) -> Option<Duration> {
        match event {
            DaemonEvent::VoiceStateChanged { state, detail } => {
                self.voice_state = state;
                match state {
                    VoiceState::Listening => {
                        self.visible = true;
                        self.active_session = None;
                        self.reply.clear();
                        self.tool_note = None;
                        self.alert = None;
                        self.notice = None;
                        self.prompt = None;
                        self.hide_generation += 1;
                        None
                    }
                    VoiceState::Transcribing => {
                        self.visible = true;
                        self.hide_generation += 1;
                        None
                    }
                    VoiceState::Thinking => {
                        self.visible = true;
                        self.alert = None;
                        self.notice = None;
                        // Only clear the previous reply when starting a new voice prompt
                        // (`detail` carries the prompt text). Mid-turn transitions back to
                        // Thinking (e.g. between TTS sentences or after tool approval) must
                        // keep the streamed reply visible.
                        if let Some(p) = detail.filter(|s| !s.trim().is_empty()) {
                            self.reply.clear();
                            self.prompt = Some(truncate_chars(&p, 96));
                        }
                        self.hide_generation += 1;
                        None
                    }
                    VoiceState::AwaitingApproval => {
                        self.visible = true;
                        self.alert = None;
                        self.notice = detail
                            .filter(|s| !s.trim().is_empty())
                            .map(|s| truncate_chars(&s, 140))
                            .or_else(|| Some("Open Tasuke to approve or decline.".into()));
                        self.hide_generation += 1;
                        None
                    }
                    VoiceState::Speaking => {
                        self.visible = true;
                        self.alert = None;
                        self.notice = None;
                        self.hide_generation += 1;
                        None
                    }
                    VoiceState::Idle => {
                        if let Some(d) = detail.filter(|s| !s.trim().is_empty()) {
                            self.notice = Some(truncate_chars(&d, 140));
                            self.visible = true;
                        }
                        if self.visible {
                            self.hide_generation += 1;
                            Some(AUTO_HIDE_REPLY)
                        } else {
                            None
                        }
                    }
                }
            }
            DaemonEvent::VisionCaptured { info } => {
                let place = info
                    .window
                    .as_ref()
                    .map(|w| {
                        if !w.title.is_empty() {
                            truncate_chars(&w.title, 36)
                        } else if !w.app_id.is_empty() {
                            w.app_id.clone()
                        } else {
                            "Active window".into()
                        }
                    })
                    .unwrap_or_else(|| "Screen".into());
                self.vision_badge = Some(place);
                None
            }
            DaemonEvent::TurnPrompt { session_id, source, .. } => {
                if source == tasuke_daemon::TurnSource::Voice || self.active_session.is_none() {
                    self.active_session = Some(session_id);
                }
                None
            }
            DaemonEvent::TurnEvent { session_id, event, .. } => {
                if let Some(active) = &self.active_session
                    && active != &session_id
                {
                    return None;
                }
                if self.active_session.is_none() {
                    self.active_session = Some(session_id);
                }
                match event {
                    Event::TurnStarted { turn, .. } => {
                        if turn.0 <= 1 {
                            self.reply.clear();
                        }
                        self.tool_note = None;
                        self.notice = None;
                        self.alert = None;
                        self.visible = true;
                        self.hide_generation += 1;
                        None
                    }
                    Event::TextDelta { text } => {
                        self.visible = true;
                        self.tool_note = None;
                        self.reply.push_str(&text);
                        self.hide_generation += 1;
                        None
                    }
                    Event::ToolCall { call, .. } => {
                        self.visible = true;
                        self.tool_note = Some(truncate_chars(&call.summary(), 72));
                        self.hide_generation += 1;
                        None
                    }
                    Event::TurnFinished { .. } => {
                        self.tool_note = None;
                        self.active_session = None;
                        if self.voice_state == VoiceState::Idle && self.visible {
                            self.hide_generation += 1;
                            Some(AUTO_HIDE_REPLY)
                        } else {
                            None
                        }
                    }
                    Event::Error { text, .. } => {
                        self.visible = true;
                        self.tool_note = None;
                        self.active_session = None;
                        self.notice = Some(truncate_chars(&text, 160));
                        self.hide_generation += 1;
                        Some(AUTO_HIDE_ALERT)
                    }
                    _ => None,
                }
            }
            DaemonEvent::WatcherAlert { level, title, body, .. } => {
                self.visible = true;
                self.alert = Some((level, truncate_chars(&title, 60), truncate_chars(&body, 180)));
                self.hide_generation += 1;
                Some(AUTO_HIDE_ALERT)
            }
            DaemonEvent::SessionUpdated { .. }
            | DaemonEvent::SessionProjectChanged { .. }
            | DaemonEvent::VoiceSessionChanged { .. } => None,
        }
    }

    /// Reset active state when the daemon connection drops so the HUD never
    /// stays frozen over a game in "Thinking…" or "Listening" state.
    pub fn on_disconnected(&mut self) -> Option<Duration> {
        self.connected = false;
        if self.visible && self.voice_state != VoiceState::Idle {
            self.voice_state = VoiceState::Idle;
            self.tool_note = None;
            self.notice = Some("Voice stopped: its background service disconnected.".into());
            self.hide_generation += 1;
            Some(AUTO_HIDE_REPLY)
        } else if self.visible {
            self.hide_generation += 1;
            Some(AUTO_HIDE_REPLY)
        } else {
            self.voice_state = VoiceState::Idle;
            None
        }
    }

    pub fn try_auto_hide(&mut self, generation: u64) -> bool {
        if self.hide_generation == generation && self.voice_state == VoiceState::Idle {
            self.visible = false;
            self.active_session = None;
            self.vision_badge = None;
            self.prompt = None;
            self.reply.clear();
            self.tool_note = None;
            self.notice = None;
            self.alert = None;
            true
        } else {
            false
        }
    }

    pub fn has_body(&self) -> bool {
        !self.reply.trim().is_empty()
            || self.prompt.is_some()
            || self.tool_note.is_some()
            || self.alert.is_some()
            || self.notice.is_some()
    }

    pub fn has_turn_content(&self) -> bool {
        !self.reply.trim().is_empty() || self.prompt.is_some() || self.tool_note.is_some() || self.notice.is_some()
    }

    pub fn pill(&self) -> (Icon, Role, &'static str) {
        if let Some((level, _, _)) = &self.alert
            && (self.voice_state == VoiceState::Idle || !self.has_turn_content())
        {
            return match level {
                Level::Warning => (Icon::CircleAlert, Role::Warning, "Alert"),
                Level::Info => (Icon::Bell, Role::Accent, "Update"),
            };
        }
        match self.voice_state {
            VoiceState::Listening => (Icon::Mic, Role::Accent, "Listening"),
            VoiceState::Transcribing => (Icon::Activity, Role::Accent, "Writing it down…"),
            VoiceState::Thinking => (Icon::Activity, Role::Accent, "Thinking…"),
            VoiceState::AwaitingApproval => (Icon::TriangleAlert, Role::Warning, "Waiting for you"),
            VoiceState::Speaking => (Icon::Volume2, Role::Accent, "Speaking"),
            VoiceState::Idle => {
                if self.notice.is_some() {
                    (Icon::CircleAlert, Role::Warning, "Tasuke")
                } else {
                    (Icon::MessageSquare, Role::Accent, "Tasuke")
                }
            }
        }
    }

    /// The surface's height: an estimate of the card's, with room to spare.
    /// What the card doesn't fill is see-through.
    pub fn preferred_height(&self) -> f64 {
        if !self.has_body() {
            return HUD_COMPACT_HEIGHT;
        }
        // The tab (26), the body's padding (22), and room to spare.
        let mut h = 72.0;
        let line_count = |s: &str, chars_per_line: usize| -> f64 {
            let n = s.chars().count();
            n.div_ceil(chars_per_line).max(1) as f64
        };
        if let Some((_, title, body)) = &self.alert {
            if self.has_turn_content() {
                h += 24.0 + line_count(title, 44) * 18.0 + line_count(body, 50) * 17.5;
            } else {
                h += 7.0 + line_count(title, 46) * 18.0;
                h += 7.0 + line_count(body, 50) * 18.0;
            }
        }
        if let Some(prompt) = &self.prompt {
            h += 7.0 + line_count(prompt, 44) * 18.5;
        }
        if let Some(tool) = &self.tool_note {
            h += 7.0 + line_count(tool, 52) * 17.5;
        }
        if !self.reply.trim().is_empty() {
            let shown = tail_chars(self.reply.trim(), MAX_REPLY_CHARS);
            h += 7.0 + line_count(&shown, 48) * 18.5;
        }
        if let Some(notice) = &self.notice {
            // A command waiting has a box of its own.
            let boxed = if self.voice_state == VoiceState::AwaitingApproval { 40.0 } else { 0.0 };
            h += 7.0 + boxed + line_count(notice, 46) * 18.0;
        }
        h.clamp(HUD_COMPACT_HEIGHT + 24.0, HUD_MAX_HEIGHT).ceil()
    }
}

/// Live `aizome-kit` layer-shell program drawing the voice overlay.
pub struct HudApp {
    socket: PathBuf,
    state: HudState,
    window: Option<WindowKey>,
    window_height: f64,
}

impl HudApp {
    pub fn new(socket: Option<PathBuf>) -> HudApp {
        HudApp {
            socket: socket.unwrap_or_else(default_socket_path),
            state: HudState::default(),
            window: None,
            window_height: HUD_COMPACT_HEIGHT,
        }
    }

    fn sync_window(&mut self, cx: &mut Cx<HudMsg>) {
        if !self.state.visible {
            if let Some(w) = self.window.take() {
                cx.close_window(w);
            }
            self.window_height = HUD_COMPACT_HEIGHT;
            return;
        }
        let height = self.state.preferred_height();
        if let Some(w) = self.window {
            if (self.window_height - height).abs() >= 1.0 {
                cx.set_layer_size(w, Size::new(HUD_WIDTH, height));
                self.window_height = height;
            }
            return;
        }
        let opts = LayerOptions::new(Layer::Overlay, "aizome-tasuke-hud")
            .anchors(Anchors::TOP | Anchors::RIGHT)
            .margins(Margins::new(36, 20, 0, 0))
            .keyboard(KeyboardInteractivity::None);
        let mut spec = WindowSpec::layer(opts, HUD_WIDTH, height);
        spec.title = "Tasuke".to_owned();
        let w = cx.open_window(spec);
        // Empty input region => 100% click-through over fullscreen/borderless games.
        cx.set_input_region(w, Some(Vec::new()));
        self.window = Some(w);
        self.window_height = height;
    }
}

impl Program for HudApp {
    type Msg = HudMsg;

    fn info(&self) -> AppInfo {
        AppInfo::new("org.sekka.TasukeHud", "Tasuke", "Voice overlay").icon(Icon::Mic)
    }

    fn quit_when_last_window_closes(&self) -> bool {
        // The HUD closes its layer surface whenever it auto-hides between turns;
        // it must stay resident waiting for the next voice turn or watcher alert.
        false
    }

    fn launched(&mut self, cx: &mut Cx<HudMsg>) {
        let stream = cx.stream();
        let socket = self.socket.clone();
        let _ = thread::Builder::new().name("tasuke-hud-sub".into()).spawn(move || {
            let client = DaemonClient::new(socket);
            loop {
                match client.subscribe(None) {
                    Ok(sub) => {
                        if !stream.send(HudMsg::Connected(true)) {
                            return;
                        }
                        for ev in sub {
                            match ev {
                                Ok(event) => {
                                    if !stream.send(HudMsg::Daemon(event)) {
                                        return;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        if !stream.send(HudMsg::Connected(false)) {
                            return;
                        }
                    }
                    Err(_) => {
                        if !stream.send(HudMsg::Connected(false)) {
                            return;
                        }
                    }
                }
                thread::sleep(Duration::from_millis(1500));
            }
        });
    }

    fn update(&mut self, msg: HudMsg, cx: &mut Cx<HudMsg>) {
        match msg {
            HudMsg::Connected(true) => {
                self.state.connected = true;
            }
            HudMsg::Connected(false) => {
                if let Some(delay) = self.state.on_disconnected() {
                    cx.after(delay, HudMsg::AutoHide(self.state.hide_generation));
                }
                self.sync_window(cx);
            }
            HudMsg::Daemon(ev) => {
                if let Some(delay) = self.state.apply(ev) {
                    cx.after(delay, HudMsg::AutoHide(self.state.hide_generation));
                }
                self.sync_window(cx);
            }
            HudMsg::AutoHide(generation) => {
                if self.state.try_auto_hide(generation) {
                    self.sync_window(cx);
                }
            }
        }
    }

    fn view(&self, _window: WindowKey) -> Element<HudMsg> {
        render_hud_card(&self.state)
    }
}

/// The overlay's card, for any program's messages (the overlay draws it,
/// and the golden look tests do): a tab saying how it is, amber when the
/// next move is the person's; what was asked, as a heading; then what's
/// being said. It's as tall as what's in it: the surface around it is
/// see-through.
pub fn render_hud_card<M: 'static>(state: &HudState) -> Element<M> {
    use aizome_kit::widgets::layout::column as column_of;
    let (glyph, _, label) = state.pill();
    let waits = state.voice_state == VoiceState::AwaitingApproval;
    let (tone, ink) = if waits { (Tone::Focus, Role::OnFocus) } else { (Tone::Selection, Role::OnSelection) };
    let tab = container(
        row![icon(glyph).size(14.0).role(ink), text(label).size(12.5).weight(650.0).role(ink)]
            .spacing(7.0)
            .align(Align::Center),
    )
    .padding([5.0, 12.0])
    .fill(tone);
    let mut head = row![tab].align(Align::Center).width(Fill);
    if let Some(seen) = &state.vision_badge {
        head = head.push(spacer()).push(
            row![icon(Icon::Camera).size(12.0).role(Role::Text3), text(seen.clone()).size(11.5).role(Role::Text3)]
                .spacing(5.0)
                .align(Align::Center)
                .padding([0.0, 12.0]),
        );
    }

    let para = |words: String, size: f64, role: Role| -> Element<M> {
        text(words).size(size).role(role).wrap().line_height(1.42).into()
    };
    let mut body: Vec<Element<M>> = Vec::new();
    if let Some((level, title, words)) = &state.alert {
        let (a_glyph, a_role) = match level {
            Level::Warning => (Icon::TriangleAlert, Role::Warning),
            Level::Info => (Icon::Bell, Role::Accent),
        };
        let title = text(title.clone()).size(13.0).weight(650.0).wrap();
        if state.has_turn_content() {
            let alert = column_of(vec![
                row![icon(a_glyph).size(13.0).role(a_role), title].spacing(7.0).align(Align::Center).into(),
                para(words.clone(), 12.0, Role::Text2),
            ])
            .spacing(2.0)
            .width(Fill);
            body.push(container(alert).padding([7.0, 10.0]).fill(Tone::Sunk).border(Edge::Line).width(Fill).into());
        } else {
            body.push(title.into());
            body.push(para(words.clone(), 12.5, Role::Text2));
        }
    }
    if let Some(prompt) = &state.prompt {
        body.push(text(prompt.clone()).size(13.5).weight(650.0).wrap().line_height(1.35).into());
    }
    if let Some(tool) = &state.tool_note {
        body.push(para(tool.clone(), 12.0, Role::Text3));
    }
    if !state.reply.trim().is_empty() {
        body.push(para(tail_chars(state.reply.trim(), MAX_REPLY_CHARS), 13.0, Role::Text));
    }
    if let Some(notice) = &state.notice {
        match notice.split_once(" — ") {
            Some((command, then)) if waits => {
                let command = command.strip_prefix("Run ").unwrap_or(command);
                body.push(
                    container(text(command.to_owned()).mono().size(12.0).wrap().line_height(1.4))
                        .padding([7.0, 10.0])
                        .fill(Tone::Sunk)
                        .border(Edge::Line)
                        .width(Fill)
                        .into(),
                );
                let mut c = then.chars();
                let then: String = c.next().into_iter().flat_map(char::to_uppercase).chain(c).collect();
                body.push(para(then, 12.0, Role::Text2));
            }
            _ => body.push(para(notice.clone(), 12.5, if waits { Role::Text } else { Role::Text2 })),
        }
    }

    let mut card = vec![head.into()];
    if !body.is_empty() {
        card.push(column_of(body).spacing(7.0).padding([9.0, 14.0, 13.0, 14.0]).width(Fill).into());
    }
    container(container(column_of(card).width(Fill)).floating().width(Fill)).width(Fill).height(Fill).into()
}

fn truncate_chars(s: &str, max: usize) -> String {
    let clean = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= max {
        clean
    } else {
        format!("{}…", clean.chars().take(max.saturating_sub(1)).collect::<String>())
    }
}

fn tail_chars(s: &str, max: usize) -> String {
    let clean = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let total = clean.chars().count();
    if total <= max {
        clean
    } else {
        let skip = total - max.saturating_sub(1);
        format!("…{}", clean.chars().skip(skip).collect::<String>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tasuke_agent::{CallId, CaptureTarget, FinishReason, PreflightInfo, SessionId, ToolCall, Usage, WindowContext};

    #[test]
    fn hud_state_tracks_voice_vision_streaming_and_auto_hide() {
        let mut hud = HudState::default();
        assert!(!hud.visible);

        // The shortcut -> immediately visible tab, no auto-hide yet.
        assert!(hud.apply(DaemonEvent::VoiceStateChanged { state: VoiceState::Listening, detail: None }).is_none());
        assert!(hud.visible);
        assert_eq!(hud.pill().2, "Listening");

        // Preflight vision attaches active game title badge.
        hud.apply(DaemonEvent::VisionCaptured {
            info: PreflightInfo {
                frame_id: 1,
                target: CaptureTarget::FocusedWindow,
                width: 2560,
                height: 1440,
                capture_ms: 18,
                changed: true,
                window: Some(WindowContext {
                    id: Some(7),
                    title: "World of Warcraft".into(),
                    app_id: "wow.exe".into(),
                    output: None,
                    x: 0.0,
                    y: 0.0,
                    w: 2560.0,
                    h: 1440.0,
                }),
            },
        });
        assert_eq!(hud.vision_badge.as_deref(), Some("World of Warcraft"));

        // Thinking + tool call + streaming text.
        hud.apply(DaemonEvent::VoiceStateChanged {
            state: VoiceState::Thinking,
            detail: Some("Where should I level next?".into()),
        });
        assert!(hud.has_body());
        let sid = SessionId::parse("2026-12-06-a1b2c3d4").unwrap();
        hud.apply(DaemonEvent::TurnEvent {
            session_id: sid.clone(),
            turn_id: 1,
            event: Event::ToolCall {
                id: CallId::new("c1"),
                call: ToolCall::LookAtScreen { target: CaptureTarget::FocusedWindow, fresh: false },
                needs: tasuke_agent::Approval::None,
            },
        });
        assert!(hud.tool_note.as_deref().is_some_and(|t| t.contains("active window")));

        hud.apply(DaemonEvent::TurnEvent {
            session_id: sid.clone(),
            turn_id: 1,
            event: Event::TextDelta { text: "Head to Stranglethorn Vale.".into() },
        });
        assert_eq!(hud.reply, "Head to Stranglethorn Vale.");
        assert!(hud.tool_note.is_none());

        // Speaking keeps HUD visible; finishing speech schedules auto-hide.
        assert!(hud.apply(DaemonEvent::VoiceStateChanged { state: VoiceState::Speaking, detail: None }).is_none());
        let delay = hud.apply(DaemonEvent::VoiceStateChanged { state: VoiceState::Idle, detail: None });
        assert_eq!(delay, Some(AUTO_HIDE_REPLY));
        let generation = hud.hide_generation;

        // Stale timer does not hide; matching generation hides cleanly.
        assert!(!hud.try_auto_hide(generation - 1));
        assert!(hud.visible);
        assert!(hud.try_auto_hide(generation));
        assert!(!hud.visible);

        // Proactive watcher alert re-opens HUD cleanly.
        let alert_delay = hud.apply(DaemonEvent::WatcherAlert {
            source: "thermals".into(),
            level: Level::Warning,
            title: "GPU warm".into(),
            body: "RTX 5090 at 85 C".into(),
        });
        assert_eq!(alert_delay, Some(AUTO_HIDE_ALERT));
        assert!(hud.visible);
        assert_eq!(hud.pill().2, "Alert");

        // TurnFinished while idle does not panic or lose state.
        let _ = hud.apply(DaemonEvent::TurnEvent {
            session_id: sid,
            turn_id: 1,
            event: Event::TurnFinished {
                reason: FinishReason::Answered,
                usage: Usage::default(),
                decode_tps: None,
                resolved_model: None,
            },
        });

        // AwaitingApproval surfaces warning pill and expanded height without auto-hiding.
        assert!(
            hud.apply(DaemonEvent::VoiceStateChanged {
                state: VoiceState::AwaitingApproval,
                detail: Some("Run command needs your approval in Tasuke".into()),
            })
            .is_none()
        );
        assert!(hud.visible);
        assert_eq!(hud.pill().2, "Waiting for you");
        assert!(hud.preferred_height() > HUD_COMPACT_HEIGHT);

        // Long 320-char reply grows preferred_height above legacy 188 px cap to prevent clipping.
        hud.prompt = Some("Explain what is taking up VRAM on my GPU right now.".into());
        hud.reply = "Your RTX 5090 currently has 16.0 GiB allocated across active processes. ".repeat(6);
        assert!(hud.preferred_height() >= 210.0, "height was {}", hud.preferred_height());
    }

    #[test]
    fn disconnect_while_thinking_resets_to_idle_and_schedules_auto_hide() {
        let mut hud = HudState::default();
        hud.connected = true;
        hud.apply(DaemonEvent::VoiceStateChanged {
            state: VoiceState::Thinking,
            detail: Some("Where is the dungeon entrance?".into()),
        });
        assert!(hud.visible);
        assert_eq!(hud.voice_state, VoiceState::Thinking);

        let delay = hud.on_disconnected();
        assert_eq!(delay, Some(AUTO_HIDE_REPLY));
        assert_eq!(hud.voice_state, VoiceState::Idle);
        assert!(hud.notice.as_deref().is_some_and(|n| n.contains("disconnected")));
        let generation = hud.hide_generation;
        assert!(hud.try_auto_hide(generation));
        assert!(!hud.visible);
    }

    #[test]
    fn watcher_alert_during_streaming_turn_keeps_reply_visible() {
        let mut hud = HudState::default();
        let sid = SessionId::parse("2026-12-06-a1b2c3d4").unwrap();
        hud.apply(DaemonEvent::VoiceStateChanged { state: VoiceState::Thinking, detail: None });
        hud.apply(DaemonEvent::TurnEvent {
            session_id: sid,
            turn_id: 1,
            event: Event::TextDelta { text: "Head north along the ridge.".into() },
        });
        hud.apply(DaemonEvent::WatcherAlert {
            source: "thermals".into(),
            level: Level::Warning,
            title: "GPU warm".into(),
            body: "RTX 5090 at 86 C".into(),
        });
        assert!(hud.alert.is_some());
        assert_eq!(hud.reply, "Head north along the ridge.");
        assert!(hud.has_turn_content());
        assert_eq!(hud.pill().2, "Thinking…");
    }

    #[test]
    fn hud_program_stays_alive_when_overlay_hides() {
        let app = HudApp::new(None);
        assert!(!app.quit_when_last_window_closes(), "HUD process must not exit when its layer surface auto-hides");
    }

    #[test]
    fn speaking_to_thinking_mid_turn_preserves_streamed_reply() {
        let mut hud = HudState::default();
        let sid = SessionId::parse("2026-12-06-a1b2c3d4").unwrap();
        hud.apply(DaemonEvent::VoiceStateChanged {
            state: VoiceState::Thinking,
            detail: Some("Explain the next quest".into()),
        });
        hud.apply(DaemonEvent::TurnEvent {
            session_id: sid.clone(),
            turn_id: 1,
            event: Event::TextDelta { text: "First sentence of the answer. ".into() },
        });
        hud.apply(DaemonEvent::VoiceStateChanged { state: VoiceState::Speaking, detail: None });
        // TTS queue drains while model is still streaming -> daemon emits Thinking(None).
        hud.apply(DaemonEvent::VoiceStateChanged { state: VoiceState::Thinking, detail: None });
        assert_eq!(hud.reply, "First sentence of the answer. ");
        assert_eq!(hud.prompt.as_deref(), Some("Explain the next quest"));
        // Next sentence appends seamlessly instead of restarting mid-sentence.
        hud.apply(DaemonEvent::TurnEvent {
            session_id: sid,
            turn_id: 1,
            event: Event::TextDelta { text: "Second sentence.".into() },
        });
        assert_eq!(hud.reply, "First sentence of the answer. Second sentence.");
    }
}

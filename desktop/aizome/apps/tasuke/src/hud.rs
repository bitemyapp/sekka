//! Click-through, non-focus-stealing Jarvis HUD overlay (`aizome-tasuke --hud`).
//!
//! Subscribes to `tasuke-daemon` over `$XDG_RUNTIME_DIR/tasuke/agent.sock` and
//! renders a compact status pill + streaming response card on Aizome's
//! `Layer::Overlay` with `KeyboardInteractivity::None` and an empty pointer
//! input region (`set_input_region(window, Some(Vec::new()))`), so mouse clicks
//! and keyboard focus pass straight through to fullscreen/borderless games.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use aizome_kit::prelude::*;
use aizome_kit::{Anchors, KeyboardInteractivity, Layer, LayerOptions, Margins, row};
use tasuke_agent::{Event, Level};
use tasuke_daemon::{DaemonClient, DaemonEvent, VoiceState, default_socket_path};

pub const HUD_WIDTH: f64 = 380.0;
pub const HUD_COMPACT_HEIGHT: f64 = 58.0;
pub const HUD_MAX_HEIGHT: f64 = 292.0;
const AUTO_HIDE_REPLY: Duration = Duration::from_secs(6);
const AUTO_HIDE_ALERT: Duration = Duration::from_secs(8);
const MAX_REPLY_CHARS: usize = 320;

/// Path to the single-instance Jarvis HUD PID/lock file.
pub fn hud_pid_path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("tasuke")
        .join("hud.pid")
}

/// Exclusive advisory lock ensuring only one `--hud` overlay runs per user.
pub struct HudInstanceLock {
    _file: File,
    path: PathBuf,
}

impl Drop for HudInstanceLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Acquire the single-instance HUD lock and record our PID. Returns `None` if
/// another `aizome-tasuke --hud` instance already holds the lock.
pub fn acquire_hud_lock() -> Option<HudInstanceLock> {
    let path = hud_pid_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut file = OpenOptions::new().create(true).read(true).write(true).open(&path).ok()?;
    // SAFETY: `file.as_raw_fd()` is an open descriptor owned by `file`.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        return None;
    }
    let _ = file.set_len(0);
    let _ = write!(file, "{}", std::process::id());
    let _ = file.flush();
    Some(HudInstanceLock { _file: file, path })
}

/// Return the PID of a live single-instance HUD process, if one is running.
pub fn running_hud_pid() -> Option<u32> {
    let path = hud_pid_path();
    let file = OpenOptions::new().read(true).write(true).open(&path).ok()?;
    // Try non-blocking lock: if EWOULDBLOCK, a live HUD holds it!
    // SAFETY: `file.as_raw_fd()` is valid for this call.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        // Stale PID file — unlock immediately and ignore.
        unsafe {
            libc::flock(file.as_raw_fd(), libc::LOCK_UN);
        }
        return None;
    }
    let raw = std::fs::read_to_string(&path).ok()?;
    raw.trim().parse::<u32>().ok().filter(|&pid| pid > 1)
}

/// Stop the running HUD overlay cleanly with `SIGTERM`, returning `true` if a
/// live HUD process was signalled.
pub fn stop_running_hud() -> bool {
    let Some(pid) = running_hud_pid() else {
        return false;
    };
    // SAFETY: sending SIGTERM to our own user's recorded HUD PID.
    let ok = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) == 0 };
    if ok {
        let _ = std::fs::remove_file(hud_pid_path());
    }
    ok
}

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
                        self.reply.clear();
                        self.alert = None;
                        self.notice = None;
                        if let Some(p) = detail.filter(|s| !s.trim().is_empty()) {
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
            DaemonEvent::TurnEvent { event, .. } => match event {
                Event::TurnStarted { .. } => {
                    self.reply.clear();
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
                    self.notice = Some(truncate_chars(&text, 160));
                    self.hide_generation += 1;
                    Some(AUTO_HIDE_ALERT)
                }
                _ => None,
            },
            DaemonEvent::WatcherAlert { level, title, body, .. } => {
                self.visible = true;
                self.alert = Some((level, truncate_chars(&title, 60), truncate_chars(&body, 180)));
                self.hide_generation += 1;
                Some(AUTO_HIDE_ALERT)
            }
            DaemonEvent::TurnPrompt { .. }
            | DaemonEvent::SessionUpdated { .. }
            | DaemonEvent::SessionProjectChanged { .. }
            | DaemonEvent::VoiceSessionChanged { .. } => None,
        }
    }

    pub fn try_auto_hide(&mut self, generation: u64) -> bool {
        if self.hide_generation == generation && self.voice_state == VoiceState::Idle {
            self.visible = false;
            self.vision_badge = None;
            self.tool_note = None;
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

    pub fn pill(&self) -> (Icon, Role, &'static str) {
        if let Some((level, _, _)) = &self.alert {
            return match level {
                Level::Warning => (Icon::CircleAlert, Role::Warning, "Alert"),
                Level::Info => (Icon::Bell, Role::Accent, "Update"),
            };
        }
        match self.voice_state {
            VoiceState::Listening => (Icon::Mic, Role::Accent, "Listening"),
            VoiceState::Transcribing => (Icon::Activity, Role::Accent, "Transcribing…"),
            VoiceState::Thinking => (Icon::Activity, Role::Accent, "Thinking…"),
            VoiceState::AwaitingApproval => (Icon::TriangleAlert, Role::Warning, "Needs approval"),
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

    /// Estimated height in points that fits the current HUD content without
    /// clipping the newest text at the bottom.
    pub fn preferred_height(&self) -> f64 {
        if !self.has_body() {
            return HUD_COMPACT_HEIGHT;
        }
        // Padding (24) + header row (~22) + subtle breathing margin (12).
        let mut h = 58.0;
        let line_count = |s: &str, chars_per_line: usize| -> f64 {
            let n = s.chars().count();
            n.div_ceil(chars_per_line).max(1) as f64
        };
        if let Some((_, title, body)) = &self.alert {
            h += 6.0 + line_count(title, 44) * 18.0;
            h += 6.0 + line_count(body, 48) * 17.5;
        } else {
            if let Some(prompt) = &self.prompt {
                h += 6.0 + line_count(prompt, 48) * 16.5;
            }
            if let Some(tool) = &self.tool_note {
                h += 6.0 + line_count(tool, 48) * 16.5;
            }
            if !self.reply.trim().is_empty() {
                let shown = tail_chars(self.reply.trim(), MAX_REPLY_CHARS);
                h += 6.0 + line_count(&shown, 44) * 18.5;
            }
            if let Some(notice) = &self.notice {
                h += 6.0 + line_count(notice, 46) * 17.5;
            }
        }
        h.clamp(HUD_COMPACT_HEIGHT + 36.0, HUD_MAX_HEIGHT).ceil()
    }
}

/// Live `aizome-kit` layer-shell program rendering the Jarvis HUD.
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
        spec.title = "Tasuke HUD".to_owned();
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
        AppInfo::new("org.sekka.TasukeHud", "Tasuke HUD", "Assistant Overlay").icon(Icon::Mic)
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
            HudMsg::Connected(c) => {
                self.state.connected = c;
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

/// Render the Jarvis HUD card for any program message type (used live and by
/// golden look tests).
pub fn render_hud_card<M: 'static>(state: &HudState) -> Element<M> {
    let (glyph, role, label) = state.pill();
    let mut header_items: Vec<Element<M>> = vec![
        icon(glyph).size(15.0).role(role).into(),
        text(label).size(13.0).weight(700.0).into(),
    ];
    if let Some(win) = &state.vision_badge {
        header_items.push(spacer().into());
        header_items.push(
            row![icon(Icon::Camera).size(12.0).role(Role::Text3), text(win.clone()).size(11.0).role(Role::Text3)]
                .spacing(4.0)
                .into(),
        );
    }
    let header = aizome_kit::widgets::layout::row(header_items).spacing(8.0);

    let mut body_rows: Vec<Element<M>> = vec![header.into()];
    if let Some((_, title, body)) = &state.alert {
        body_rows.push(text(title.clone()).size(12.5).weight(600.0).wrap().into());
        body_rows.push(text(body.clone()).size(12.0).role(Role::Text2).wrap().line_height(1.35).into());
    } else {
        if let Some(prompt) = &state.prompt {
            body_rows.push(text(format!("“{prompt}”")).size(11.5).role(Role::Text3).wrap().into());
        }
        if let Some(tool) = &state.tool_note {
            body_rows.push(text(tool.clone()).size(11.5).role(Role::Accent).wrap().into());
        }
        if !state.reply.trim().is_empty() {
            let shown = tail_chars(state.reply.trim(), MAX_REPLY_CHARS);
            body_rows.push(text(shown).size(12.5).wrap().line_height(1.38).into());
        }
        if let Some(notice) = &state.notice {
            body_rows.push(text(notice.clone()).size(12.0).role(Role::Warning).wrap().into());
        }
    }

    container(aizome_kit::widgets::layout::column(body_rows).spacing(6.0))
        .padding([12.0, 14.0])
        .floating()
        .width(Fill)
        .height(Fill)
        .into()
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

        // PTT starts -> immediately visible pill, no auto-hide yet.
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
            event: Event::TurnFinished { reason: FinishReason::Answered, usage: Usage::default(), decode_tps: None },
        });

        // AwaitingApproval surfaces warning pill and expanded height without auto-hiding.
        assert!(hud
            .apply(DaemonEvent::VoiceStateChanged {
                state: VoiceState::AwaitingApproval,
                detail: Some("Run command needs your approval in Tasuke".into()),
            })
            .is_none());
        assert!(hud.visible);
        assert_eq!(hud.pill().2, "Needs approval");
        assert!(hud.preferred_height() > HUD_COMPACT_HEIGHT);

        // Long 320-char reply grows preferred_height above legacy 188 px cap to prevent clipping.
        hud.prompt = Some("Explain what is taking up VRAM on my GPU right now.".into());
        hud.reply = "Your RTX 5090 currently has 16.0 GiB allocated across active processes. ".repeat(6);
        assert!(hud.preferred_height() >= 220.0, "height was {}", hud.preferred_height());
    }
}

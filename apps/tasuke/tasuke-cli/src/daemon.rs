//! `tasuke daemon`, `tasuke voice`, `tasuke vision`, `tasuke sessions`, and
//! `tasuke hud`: run/inspect the persistent agent daemon, control hands-free
//! Jarvis voice/TTS settings, list conversations, and toggle the Jarvis HUD.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tasuke_agent::vision::{self, CaptureTarget, DEFAULT_JPEG_QUALITY, DEFAULT_OVERVIEW_WIDTH};
use tasuke_agent::{DataDir, Level, Session, SessionId};
use tasuke_daemon::{
    ChimeStyle, DaemonClient, DaemonConfig, DaemonHandle, TtsBackend, VoiceConfig, VoiceTrigger, default_socket_path,
    format_daemon_error, restart_daemon_service, running_hud_pid, start_daemon_service, stop_daemon_service,
    stop_running_hud,
};
use tasuke_models::Paths;

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

enum CliErr {
    Usage(String),
    Failed(String),
}

fn usage(msg: impl Into<String>) -> CliErr {
    CliErr::Usage(msg.into())
}

fn failed(msg: impl ToString) -> CliErr {
    CliErr::Failed(msg.to_string())
}

fn daemon_err(socket: &Path, err: std::io::Error) -> CliErr {
    if socket == default_socket_path() {
        CliErr::Failed(format_daemon_error(&err))
    } else {
        CliErr::Failed(format!("{}: {err}", socket.display()))
    }
}

fn finish(prefix: &str, res: Result<(), CliErr>) -> i32 {
    match res {
        Ok(()) => 0,
        Err(CliErr::Usage(e)) => {
            eprintln!("tasuke {prefix}: {e}");
            2
        }
        Err(CliErr::Failed(e)) => {
            eprintln!("tasuke {prefix}: {e}");
            1
        }
    }
}

const DAEMON_USAGE: &str = "\
usage: tasuke daemon SUBCOMMAND [options]

  start                                   start Tasuke's background service (prefers systemd unit)
  stop [--socket PATH]                    stop the background service
  restart                                 restart Tasuke's background service
  run [--socket PATH] [--data-dir PATH]   run the daemon in the foreground
  status [--socket PATH] [--json]         show daemon status, sessions and latest vision frame
  watch [--socket PATH] [--session ID]    stream live daemon events as JSON lines";

const SESSIONS_USAGE: &str = "\
usage: tasuke sessions [list] [--data-dir PATH] [--json]

  list [--json]                           list saved conversations with IDs, projects and running state";

const HUD_USAGE: &str = "\
usage: tasuke hud [open|close|status]

  open                                    launch the click-through Jarvis HUD (single-instance)
  close                                   close the running Jarvis HUD
  status                                  report whether the Jarvis HUD is running";

const VISION_USAGE: &str = "\
usage: tasuke vision SUBCOMMAND [options]

  preflight [--window|--screen] [--socket PATH] [--json]
                                          trigger a preflight capture in tasuke-daemon
  capture [--window|--screen] [--max-width N] [--out PATH] [--json]
                                          capture once directly and report latency, JPEG size and token cost";

const VOICE_USAGE: &str = "\
usage: tasuke voice SUBCOMMAND [options]

  start [--socket PATH]                   start push-to-talk capture (interrupts speech if barge-in is on)
  stop [--socket PATH]                    stop push-to-talk capture and submit to the agent
  toggle [--socket PATH]                  toggle push-to-talk (ideal for a single global shortcut)
  interrupt [--socket PATH]               immediately silence TTS and cancel active capture/turn
  speak [--socket PATH] TEXT...           speak text through the daemon's TTS player
  chime [start|stop|cancel] [--socket P]  preview a listening chime cue
  session [status|new|use ID] [--socket P]
                                          show, reset (new chat on next voice turn), or pin voice target
  config [get|set KEY VALUE] [--json]     view or update voice trigger, phrases, chimes, or TTS settings
  engines [--socket PATH] [--json]        list speech engines with readiness and setup notes
  status [--socket PATH] [--json]         show current voice state, trigger mode, and TTS backend";

pub fn run_daemon(args: &[String]) -> i32 {
    let Some((sub, rest)) = args.split_first() else {
        eprintln!("{DAEMON_USAGE}");
        return 2;
    };
    let result = match sub.as_str() {
        "-h" | "--help" => {
            println!("{DAEMON_USAGE}");
            Ok(())
        }
        "start" => cmd_daemon_start(rest),
        "restart" => cmd_daemon_restart(rest),
        "run" => cmd_daemon_run(rest),
        "status" => cmd_daemon_status(rest),
        "stop" => cmd_daemon_stop(rest),
        "watch" => cmd_daemon_watch(rest),
        other => Err(usage(format!("unknown subcommand {other:?}\n{DAEMON_USAGE}"))),
    };
    finish("daemon", result)
}

pub fn run_sessions(args: &[String]) -> i32 {
    let mut data_dir = DataDir::user();
    let mut json = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => {
                println!("{SESSIONS_USAGE}");
                return 0;
            }
            "list" | "ls" => {}
            "--json" => json = true,
            "--data-dir" => {
                let Some(p) = it.next() else {
                    return finish("sessions", Err(usage("--data-dir needs a path")));
                };
                data_dir = DataDir::new(PathBuf::from(p));
            }
            other => return finish("sessions", Err(usage(format!("unknown option {other:?}\n{SESSIONS_USAGE}")))),
        }
    }
    let result = cmd_sessions_list(&data_dir, json);
    finish("sessions", result)
}

pub fn run_hud(args: &[String]) -> i32 {
    let sub = args.first().map(String::as_str).unwrap_or("status");
    let rest = if args.is_empty() { &[] } else { &args[1..] };
    if !rest.is_empty() && sub != "-h" && sub != "--help" {
        return finish("hud", Err(usage(format!("unexpected argument {:?}\n{HUD_USAGE}", rest[0]))));
    }
    let result = match sub {
        "-h" | "--help" => {
            println!("{HUD_USAGE}");
            Ok(())
        }
        "open" | "start" | "show" => cmd_hud_open(),
        "close" | "stop" | "hide" => cmd_hud_close(),
        "status" => cmd_hud_status(),
        other => Err(usage(format!("unknown subcommand {other:?}\n{HUD_USAGE}"))),
    };
    finish("hud", result)
}

pub fn run_vision(args: &[String]) -> i32 {
    let Some((sub, rest)) = args.split_first() else {
        eprintln!("{VISION_USAGE}");
        return 2;
    };
    let result = match sub.as_str() {
        "-h" | "--help" => {
            println!("{VISION_USAGE}");
            Ok(())
        }
        "preflight" => cmd_vision_preflight(rest),
        "capture" => cmd_vision_capture(rest),
        other => Err(usage(format!("unknown subcommand {other:?}\n{VISION_USAGE}"))),
    };
    finish("vision", result)
}

pub fn run_voice(args: &[String]) -> i32 {
    let Some((sub, rest)) = args.split_first() else {
        eprintln!("{VOICE_USAGE}");
        return 2;
    };
    let result = match sub.as_str() {
        "-h" | "--help" => {
            println!("{VOICE_USAGE}");
            Ok(())
        }
        "start" => cmd_voice_action(rest, VoiceAction::Start),
        "stop" => cmd_voice_action(rest, VoiceAction::Stop),
        "toggle" => cmd_voice_action(rest, VoiceAction::Toggle),
        "interrupt" | "barge-in" | "mute" => cmd_voice_action(rest, VoiceAction::Interrupt),
        "speak" => cmd_voice_speak(rest),
        "chime" => cmd_voice_chime(rest),
        "session" => cmd_voice_session(rest),
        "config" => cmd_voice_config(rest),
        "engines" => cmd_voice_engines(rest),
        "status" => cmd_voice_status(rest),
        other => Err(usage(format!("unknown subcommand {other:?}\n{VOICE_USAGE}"))),
    };
    finish("voice", result)
}

enum VoiceAction {
    Start,
    Stop,
    Toggle,
    Interrupt,
}

fn notify_desktop(summary: &str, body: &str) {
    let _ = Command::new("notify-send")
        .args(["-a", "Tasuke", summary, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn cmd_voice_action(args: &[String], action: VoiceAction) -> Result<(), CliErr> {
    let mut socket = default_socket_path();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or_else(|| usage("--socket needs a path"))?),
            other => return Err(usage(format!("unknown option {other:?}"))),
        }
    }
    let client = DaemonClient::new(&socket);
    let send = |c: &DaemonClient| match action {
        VoiceAction::Start => c.voice_start(),
        VoiceAction::Stop => c.voice_stop(),
        VoiceAction::Toggle => c.voice_toggle(),
        VoiceAction::Interrupt => c.voice_interrupt(),
    };
    let report_voice_error = |c: &DaemonClient, sock: &Path, e: std::io::Error| -> CliErr {
        let msg = if sock == default_socket_path() {
            format_daemon_error(&e)
        } else {
            format!("{}: {e}", sock.display())
        };
        notify_desktop("Tasuke voice", &msg);
        // Also surface on the Jarvis HUD (useful over fullscreen games) when the daemon is reachable.
        let _ = c
            .clone()
            .with_timeout(Duration::from_millis(500))
            .notify("voice", Level::Warning, "Tasuke voice", &msg);
        failed(msg)
    };
    match send(&client) {
        Ok(()) => Ok(()),
        Err(e)
            if matches!(action, VoiceAction::Start | VoiceAction::Toggle)
                && socket == default_socket_path()
                && matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused) =>
        {
            // Global keyboard shortcuts invoke `tasuke voice toggle` directly:
            // auto-start the managed background service so pressing push-to-talk
            // works even if the service wasn't started yet.
            if let Err(start_err) = start_daemon_service() {
                notify_desktop("Tasuke voice unavailable", &start_err);
                return Err(failed(start_err));
            }
            send(&client).map_err(|err| report_voice_error(&client, &socket, err))
        }
        Err(e) => Err(report_voice_error(&client, &socket, e)),
    }
}

fn cmd_voice_speak(args: &[String]) -> Result<(), CliErr> {
    let mut socket = default_socket_path();
    let mut words = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or_else(|| usage("--socket needs a path"))?),
            other if other.starts_with('-') => return Err(usage(format!("unknown option {other:?}"))),
            w => words.push(w),
        }
    }
    let text = words.join(" ");
    if text.trim().is_empty() {
        return Err(usage("speak needs text"));
    }
    DaemonClient::new(&socket)
        .with_timeout(Duration::from_secs(70))
        .voice_speak(text)
        .map_err(|e| daemon_err(&socket, e))
}

fn cmd_voice_chime(args: &[String]) -> Result<(), CliErr> {
    let mut socket = default_socket_path();
    let mut kind = tasuke_daemon::ChimeKind::Start;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or_else(|| usage("--socket needs a path"))?),
            other => {
                kind = tasuke_daemon::ChimeKind::parse(other).ok_or_else(|| {
                    usage(format!("unknown chime kind {other:?} (expected start, stop, cancel, or attention)"))
                })?;
            }
        }
    }
    DaemonClient::new(&socket).voice_chime(kind).map_err(|e| daemon_err(&socket, e))
}

fn cmd_voice_session(args: &[String]) -> Result<(), CliErr> {
    let mut socket = default_socket_path();
    let mut pos: Vec<&str> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or_else(|| usage("--socket needs a path"))?),
            other if other.starts_with('-') => return Err(usage(format!("unknown option {other:?}"))),
            w => pos.push(w),
        }
    }
    let client = DaemonClient::new(&socket);
    match pos.as_slice() {
        [] | ["status"] => {
            let st = client.status().map_err(|e| daemon_err(&socket, e))?;
            if let Some(vs) = st.voice_session {
                let title = Session::load(&DataDir::user(), &vs)
                    .ok()
                    .map(|s| s.title().to_owned())
                    .filter(|t| !t.is_empty());
                if let Some(t) = title {
                    println!("Voice chat: {vs} ({t})");
                } else {
                    println!("Voice chat: {vs}");
                }
            } else {
                println!("Voice chat: (new conversation on next voice turn)");
            }
            Ok(())
        }
        ["new"] | ["reset"] | ["clear"] => {
            client.set_voice_session(None).map_err(|e| daemon_err(&socket, e))?;
            println!("Cleared pinned voice chat — next voice turn will start a new conversation.");
            Ok(())
        }
        ["use", id] => {
            let sid = SessionId::parse(id).ok_or_else(|| usage(format!("invalid session id {id:?}")))?;
            client.set_voice_session(Some(sid.clone())).map_err(|e| daemon_err(&socket, e))?;
            println!("Pinned voice turns to conversation {sid}.");
            Ok(())
        }
        _ => Err(usage("usage: tasuke voice session [status | new | use <SESSION_ID>]")),
    }
}

fn cmd_voice_config(args: &[String]) -> Result<(), CliErr> {
    let paths = Paths::from_env();
    let mut json = false;
    let mut pos: Vec<&str> = Vec::new();
    for a in args {
        if a == "--json" {
            json = true;
        } else if a == "-h" || a == "--help" {
            println!(
                "usage: tasuke voice config [get [--json] | set KEY VALUE]\n\n\
                 keys: trigger, wake-phrases, silence, barge-in, chime-style, chime-volume,\n\
                       capture-target, backend, kokoro-voice, pocket-voice, phonon-voice,\n\
                       qwen3-voice, chatterbox-voice, openai-voice, speed"
            );
            return Ok(());
        } else {
            pos.push(a.as_str());
        }
    }
    let mut vc = VoiceConfig::load(&paths);
    match pos.as_slice() {
        [] | ["get"] => {
            if json {
                println!("{}", serde_json::to_string_pretty(&vc).unwrap_or_default());
            } else {
                println!("trigger:          {}", vc.trigger.label());
                println!("wake-phrases:     {}", vc.wake_phrases.join(", "));
                println!("silence:          {:.1} s", vc.silence_seconds);
                println!("barge-in:         {}", if vc.barge_in { "on" } else { "off" });
                let chime_label = match vc.chime.style {
                    ChimeStyle::Off => "Off",
                    ChimeStyle::Soft => "Soft",
                    ChimeStyle::Crisp => "Crisp",
                };
                let target_label = match vc.capture_target {
                    CaptureTarget::FocusedWindow => "Focused window",
                    CaptureTarget::Screen => "Full screen",
                };
                println!("chime-style:      {chime_label}");
                println!("chime-volume:     {:.2}", vc.chime.volume);
                println!("capture-target:   {target_label}");
                println!("backend:          {} ({})", vc.tts.backend.as_str(), vc.tts.backend.label());
                println!("kokoro-voice:     {}", vc.tts.kokoro_voice);
                println!("pocket-voice:     {}", vc.tts.pocket_voice);
                println!("phonon-voice:     {}", vc.tts.phonon_voice);
                println!("qwen3-voice:      {}", vc.tts.qwen3_voice);
                println!("chatterbox-voice: {}", vc.tts.chatterbox_voice);
                println!("openai-voice:     {}", vc.tts.openai_voice);
                println!("speed:            {:.2}x", vc.tts.speed);
            }
            Ok(())
        }
        ["set", key, val] => {
            let parse_on_off = |v: &str| match v.trim().to_ascii_lowercase().as_str() {
                "on" | "true" | "yes" | "1" => Ok(true),
                "off" | "false" | "no" | "0" => Ok(false),
                _ => Err(usage(format!("expected on or off, got {v:?}"))),
            };
            match *key {
                "trigger" => {
                    vc.trigger = VoiceTrigger::parse(val)
                        .ok_or_else(|| usage(format!("unknown trigger {val:?} (push-to-talk, wake-word, or both)")))?;
                }
                "wake-phrases" => {
                    let list: Vec<String> = val
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect();
                    if list.is_empty() {
                        return Err(usage("wake-phrases must contain at least one phrase"));
                    }
                    vc.wake_phrases = list;
                }
                "silence" => {
                    let s: f32 = val.parse().map_err(|_| usage("silence must be seconds, e.g. 1.4"))?;
                    if !(0.3..=10.0).contains(&s) {
                        return Err(usage("silence must be between 0.3 and 10.0 seconds"));
                    }
                    vc.silence_seconds = s;
                }
                "barge-in" => vc.barge_in = parse_on_off(val)?,
                "chime-style" => {
                    vc.chime.style = match val.trim().to_ascii_lowercase().as_str() {
                        "off" | "none" => ChimeStyle::Off,
                        "soft" => ChimeStyle::Soft,
                        "crisp" => ChimeStyle::Crisp,
                        _ => return Err(usage("chime-style must be off, soft, or crisp")),
                    };
                }
                "chime-volume" => {
                    vc.chime.volume = match val.trim().to_ascii_lowercase().as_str() {
                        "quiet" => 0.25,
                        "medium" => 0.45,
                        "loud" => 0.85,
                        other => other
                            .parse::<f32>()
                            .ok()
                            .filter(|v| (0.05..=1.0).contains(v))
                            .ok_or_else(|| usage("chime-volume must be quiet, medium, loud, or 0.05..=1.0"))?,
                    };
                }
                "capture-target" => {
                    vc.capture_target = match val.trim().to_ascii_lowercase().as_str() {
                        "window" | "focused-window" | "active-window" => CaptureTarget::FocusedWindow,
                        "screen" | "full-screen" => CaptureTarget::Screen,
                        _ => return Err(usage("capture-target must be window or screen")),
                    };
                }
                "backend" | "engine" => {
                    vc.tts.backend = TtsBackend::parse(val).ok_or_else(|| {
                        usage(format!(
                            "unknown speech engine {val:?} (auto, kokoro, pocket, phonon, qwen3, chatterbox, openai, system, muted)"
                        ))
                    })?;
                }
                "kokoro-voice" => vc.tts.kokoro_voice = (*val).to_owned(),
                "pocket-voice" => vc.tts.pocket_voice = (*val).to_owned(),
                "phonon-voice" => vc.tts.phonon_voice = (*val).to_owned(),
                "qwen3-voice" => vc.tts.qwen3_voice = (*val).to_owned(),
                "chatterbox-voice" => vc.tts.chatterbox_voice = (*val).to_owned(),
                "openai-voice" => vc.tts.openai_voice = (*val).to_owned(),
                "speed" => {
                    let sp: f32 = val.trim_end_matches('x').parse().map_err(|_| usage("speed must be a number like 1.0"))?;
                    if !(0.5..=2.0).contains(&sp) {
                        return Err(usage("speed must be between 0.5 and 2.0"));
                    }
                    vc.tts.speed = sp;
                }
                other => return Err(usage(format!("unknown voice config key {other:?}"))),
            }
            vc.save(&paths).map_err(failed)?;
            let _ = DaemonClient::default_user().with_timeout(Duration::from_secs(2)).reload_config();
            println!("Updated voice.{key} = {val}.");
            Ok(())
        }
        _ => Err(usage("usage: tasuke voice config [get [--json] | set KEY VALUE]")),
    }
}

fn cmd_voice_engines(args: &[String]) -> Result<(), CliErr> {
    let mut socket = default_socket_path();
    let mut json = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or_else(|| usage("--socket needs a path"))?),
            "--json" => json = true,
            other => return Err(usage(format!("unknown option {other:?}"))),
        }
    }
    let paths = Paths::from_env();
    let vc = VoiceConfig::load(&paths);
    let (engines, active) = match DaemonClient::new(&socket).with_timeout(Duration::from_secs(2)).status() {
        Ok(st) if !st.tts_engines.is_empty() => (st.tts_engines, st.tts_backend),
        _ => (
            tasuke_daemon::engine_statuses(&vc.tts, &paths, true),
            Some(tasuke_daemon::effective_backend(&vc.tts).as_str().to_owned()),
        ),
    };
    if json {
        let out = serde_json::json!({
            "configured": vc.tts.backend.as_str(),
            "active": active,
            "engines": engines,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return Ok(());
    }
    println!(
        "Configured: {}  (active: {})",
        vc.tts.backend.label(),
        active.as_deref().map(TtsBackend::label_for_str).unwrap_or_else(|| "none".into())
    );
    for e in engines {
        let mark = if e.ready { "ready  " } else { "missing" };
        let detail = e.reason.map(|r| format!(" — {r}")).unwrap_or_default();
        println!("  [{mark}] {:14} ({}){detail}", e.id, e.label);
    }
    Ok(())
}

fn cmd_voice_status(args: &[String]) -> Result<(), CliErr> {
    let mut socket = default_socket_path();
    let mut json = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or_else(|| usage("--socket needs a path"))?),
            "--json" => json = true,
            other => return Err(usage(format!("unknown option {other:?}"))),
        }
    }
    let st = DaemonClient::new(&socket).status().map_err(|e| daemon_err(&socket, e))?;
    if json {
        let v = serde_json::json!({
            "state": st.voice_state,
            "trigger": st.voice_trigger,
            "wake_active": st.wake_active,
            "tts_backend": st.tts_backend,
            "tts_configured": st.tts_configured,
            "last_tts_latency_ms": st.last_tts_latency_ms,
            "tts_error": st.tts_error,
            "voice_session": st.voice_session,
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
    } else {
        println!("Voice state:   {}", st.voice_state.label());
        println!("Trigger mode:  {}", st.voice_trigger.label());
        if st.wake_active {
            println!("Wake listener: active");
        }
        if let Some(tts) = &st.tts_backend {
            let label = TtsBackend::label_for_str(tts);
            let lat = st.last_tts_latency_ms.map(|ms| format!(" ({ms} ms TTFA)")).unwrap_or_default();
            println!("TTS backend:   {label}{lat}");
        }
        if let Some(err) = &st.tts_error {
            println!("TTS error:     {err}");
        }
        if let Some(vs) = &st.voice_session {
            println!("Voice chat:    {vs}");
        }
    }
    Ok(())
}

fn cmd_daemon_start(args: &[String]) -> Result<(), CliErr> {
    if let Some(other) = args.first() {
        return Err(usage(format!("unknown option {other:?}")));
    }
    let msg = start_daemon_service().map_err(failed)?;
    println!("{msg}");
    Ok(())
}

fn cmd_daemon_restart(args: &[String]) -> Result<(), CliErr> {
    if let Some(other) = args.first() {
        return Err(usage(format!("unknown option {other:?}")));
    }
    let msg = restart_daemon_service().map_err(failed)?;
    println!("{msg}");
    Ok(())
}

fn cmd_daemon_run(args: &[String]) -> Result<(), CliErr> {
    let mut cfg = DaemonConfig::user();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => cfg.socket = PathBuf::from(it.next().ok_or_else(|| usage("--socket needs a path"))?),
            "--data-dir" => cfg.data_dir = DataDir::new(it.next().ok_or_else(|| usage("--data-dir needs a path"))?),
            other => return Err(usage(format!("unknown option {other:?}"))),
        }
    }
    STOP.store(false, Ordering::SeqCst);
    // SAFETY: handler only sets an atomic flag.
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
    }
    let handle = DaemonHandle::start(cfg).map_err(failed)?;
    eprintln!("tasuke-daemon listening on {}", handle.socket().display());
    while handle.is_running() && !STOP.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
    }
    handle.stop();
    handle.join();
    Ok(())
}

fn cmd_daemon_status(args: &[String]) -> Result<(), CliErr> {
    let mut socket = default_socket_path();
    let mut json = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or_else(|| usage("--socket needs a path"))?),
            "--json" => json = true,
            other => return Err(usage(format!("unknown option {other:?}"))),
        }
    }
    let st = DaemonClient::new(&socket).status().map_err(|e| daemon_err(&socket, e))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&st).unwrap_or_default());
        return Ok(());
    }
    println!("Running (pid {}, protocol v{})", st.pid, st.version);
    println!("Socket:       {}", st.socket);
    println!("Active turns: {} · subscribers: {}", st.active_turns, st.subscribers);
    let tts = st.tts_backend.as_deref().map(TtsBackend::label_for_str).unwrap_or_else(|| "unknown".into());
    let wake = if st.wake_active { " · wake listener active" } else { "" };
    println!("Voice:        {} (trigger: {}{wake} · TTS: {tts})", st.voice_state.label(), st.voice_trigger.label());
    if let Some(m) = &st.model {
        let where_ = st.provider.map(|p| format!(" ({})", p.company())).unwrap_or_else(|| " (local)".into());
        println!("Model:        {m}{where_}");
    }
    if let Some(vs) = &st.voice_session {
        println!("Voice chat:   {vs}");
    }
    if let Some(v) = &st.latest_vision {
        let place = v.window.as_ref().map(|w| w.summary()).unwrap_or_else(|| "screen".into());
        println!("Last vision:  #{} {}×{} {} ({} ms)", v.frame_id, v.width, v.height, place, v.capture_ms);
    }
    Ok(())
}

fn cmd_daemon_stop(args: &[String]) -> Result<(), CliErr> {
    let mut socket = default_socket_path();
    let mut custom = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => {
                socket = PathBuf::from(it.next().ok_or_else(|| usage("--socket needs a path"))?);
                custom = true;
            }
            other => return Err(usage(format!("unknown option {other:?}"))),
        }
    }
    if custom {
        DaemonClient::new(&socket).shutdown().map_err(|e| daemon_err(&socket, e))?;
        println!("Stopped tasuke-daemon.");
    } else {
        let msg = stop_daemon_service().map_err(failed)?;
        println!("{msg}");
    }
    Ok(())
}

fn cmd_daemon_watch(args: &[String]) -> Result<(), CliErr> {
    let mut socket = default_socket_path();
    let mut session = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or_else(|| usage("--socket needs a path"))?),
            "--session" => {
                let raw = it.next().ok_or_else(|| usage("--session needs an id"))?;
                session = Some(SessionId::parse(raw).ok_or_else(|| usage("not a session id"))?);
            }
            other => return Err(usage(format!("unknown option {other:?}"))),
        }
    }
    let sub = DaemonClient::new(&socket).subscribe(session).map_err(|e| daemon_err(&socket, e))?;
    let mut stdout = std::io::stdout().lock();
    for ev in sub {
        let ev = ev.map_err(failed)?;
        let line = serde_json::to_string(&ev).map_err(failed)?;
        writeln!(stdout, "{line}").map_err(failed)?;
        let _ = stdout.flush();
    }
    Ok(())
}

fn cmd_sessions_list(data_dir: &DataDir, json: bool) -> Result<(), CliErr> {
    let live_running: Vec<SessionId> = if *data_dir == DataDir::user() {
        DaemonClient::default_user()
            .with_timeout(Duration::from_millis(500))
            .list_sessions()
            .map(|list| list.into_iter().filter(|s| s.running).map(|s| s.id).collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let sessions = Session::list(data_dir).map_err(failed)?;
    if json {
        let rows: Vec<serde_json::Value> = sessions
            .iter()
            .map(|s| {
                serde_json::json!({
                    "id": s.id(),
                    "title": s.title(),
                    "project": s.project(),
                    "created": s.created(),
                    "updated": s.updated(),
                    "running": live_running.contains(s.id()),
                    "pinned": s.is_pinned(),
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows).unwrap_or_default());
        return Ok(());
    }
    if sessions.is_empty() {
        println!("No saved conversations yet.");
        return Ok(());
    }
    println!("Conversations ({}):", sessions.len());
    for s in sessions {
        let title = if s.title().is_empty() { "(untitled)" } else { s.title() };
        let proj = s.project().map(|p| format!(" [@{p}]")).unwrap_or_default();
        let pin = if s.is_pinned() { " [pinned]" } else { "" };
        let run = if live_running.contains(s.id()) { " [running]" } else { "" };
        println!("  {}  {title}{proj}{pin}{run}", s.id());
    }
    Ok(())
}

fn cmd_hud_status() -> Result<(), CliErr> {
    match running_hud_pid() {
        Some(pid) => println!("Jarvis HUD is running (pid {pid})."),
        None => println!("Jarvis HUD is not running."),
    }
    Ok(())
}

fn cmd_hud_open() -> Result<(), CliErr> {
    if let Some(pid) = running_hud_pid() {
        println!("Jarvis HUD is already running (pid {pid}).");
        return Ok(());
    }
    let mut child = Command::new("aizome-tasuke")
        .arg("--hud")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| failed(format!("Could not launch Jarvis HUD (`aizome-tasuke --hud`): {e}")))?;
    let deadline = Instant::now() + Duration::from_millis(600);
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            if let Some(pid) = running_hud_pid() {
                println!("Jarvis HUD is already running (pid {pid}).");
                return Ok(());
            }
            return Err(failed(format!("Jarvis HUD exited immediately ({status}).")));
        }
        if running_hud_pid().is_some() {
            println!("Opened click-through Jarvis HUD.");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    println!("Opened click-through Jarvis HUD.");
    Ok(())
}

fn cmd_hud_close() -> Result<(), CliErr> {
    if !stop_running_hud() {
        println!("Jarvis HUD is not running.");
        return Ok(());
    }
    println!("Closed Jarvis HUD.");
    Ok(())
}

fn cmd_vision_preflight(args: &[String]) -> Result<(), CliErr> {
    let mut socket = default_socket_path();
    let mut target = CaptureTarget::FocusedWindow;
    let mut json = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or_else(|| usage("--socket needs a path"))?),
            "--window" => target = CaptureTarget::FocusedWindow,
            "--screen" => target = CaptureTarget::Screen,
            "--json" => json = true,
            other => return Err(usage(format!("unknown option {other:?}"))),
        }
    }
    let info = DaemonClient::new(&socket)
        .preflight_vision(target, None)
        .map_err(|e| daemon_err(&socket, e))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&info).unwrap_or_default());
    } else {
        let place = info.window.as_ref().map(|w| w.summary()).unwrap_or_else(|| "screen".into());
        println!(
            "Preflight frame #{}: {}×{} {} · {} ms · {}",
            info.frame_id,
            info.width,
            info.height,
            place,
            info.capture_ms,
            if info.changed { "changed" } else { "unchanged" }
        );
    }
    Ok(())
}

fn cmd_vision_capture(args: &[String]) -> Result<(), CliErr> {
    let mut target = CaptureTarget::FocusedWindow;
    let mut max_width = DEFAULT_OVERVIEW_WIDTH;
    let mut out_path: Option<PathBuf> = None;
    let mut json = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--window" => target = CaptureTarget::FocusedWindow,
            "--screen" => target = CaptureTarget::Screen,
            "--max-width" => {
                max_width = it
                    .next()
                    .ok_or_else(|| usage("--max-width needs a number"))?
                    .parse()
                    .map_err(|_| usage("invalid width"))?
            }
            "--out" => out_path = Some(PathBuf::from(it.next().ok_or_else(|| usage("--out needs a path"))?)),
            "--json" => json = true,
            other => return Err(usage(format!("unknown option {other:?}"))),
        }
    }
    let cancel = AtomicBool::new(false);
    let aizomectl = vec!["aizomectl".into()];
    let frame = vision::capture_frame(1, &aizomectl, target, &cancel).map_err(failed)?;
    let t_enc = Instant::now();
    let encoded = frame.encode_overview(max_width, DEFAULT_JPEG_QUALITY).map_err(failed)?;
    let encode_ms = t_enc.elapsed().as_millis() as u64;
    if let Some(p) = &out_path {
        std::fs::write(p, &encoded.bytes).map_err(|e| failed(format!("{}: {e}", p.display())))?;
    }
    if json {
        let v = serde_json::json!({
            "native_width": frame.width,
            "native_height": frame.height,
            "overview_width": encoded.width,
            "overview_height": encoded.height,
            "jpeg_bytes": encoded.bytes.len(),
            "estimated_tokens": encoded.estimated_tokens,
            "capture_ms": frame.capture_ms,
            "encode_ms": encode_ms,
            "dhash": format!("{:016x}", frame.hash.dhash),
            "window": frame.window,
            "out": out_path,
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
    } else {
        let place = frame.window.as_ref().map(|w| w.summary()).unwrap_or_else(|| "screen".into());
        println!(
            "Captured {place}: {}×{} -> {}×{} JPEG ({:.1} KiB, ~{} tokens) in {} ms capture + {} ms encode (dhash {:016x})",
            frame.width,
            frame.height,
            encoded.width,
            encoded.height,
            encoded.bytes.len() as f64 / 1024.0,
            encoded.estimated_tokens,
            frame.capture_ms,
            encode_ms,
            frame.hash.dhash
        );
    }
    Ok(())
}

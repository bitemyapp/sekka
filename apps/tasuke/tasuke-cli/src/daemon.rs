//! `tasuke daemon` and `tasuke vision`: run/inspect the persistent agent daemon
//! and test low-latency read-only vision capture from the terminal.

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tasuke_agent::vision::{self, CaptureTarget, DEFAULT_JPEG_QUALITY, DEFAULT_OVERVIEW_WIDTH};
use tasuke_agent::{DataDir, SessionId};
use tasuke_daemon::{DaemonClient, DaemonConfig, DaemonHandle, default_socket_path};

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

const DAEMON_USAGE: &str = "\
usage: tasuke daemon SUBCOMMAND [options]

  run [--socket PATH] [--data-dir PATH]   run the daemon in the foreground
  status [--socket PATH] [--json]         show daemon status, sessions and latest vision frame
  stop [--socket PATH]                    ask the running daemon to shut down
  watch [--socket PATH] [--session ID]    stream live daemon events as JSON lines";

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
  status [--socket PATH] [--json]         show current voice state and trigger mode";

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
        "run" => cmd_daemon_run(rest),
        "status" => cmd_daemon_status(rest),
        "stop" => cmd_daemon_stop(rest),
        "watch" => cmd_daemon_watch(rest),
        other => Err(format!("unknown subcommand {other:?}\n{DAEMON_USAGE}")),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("tasuke daemon: {e}");
            1
        }
    }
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
        other => Err(format!("unknown subcommand {other:?}\n{VISION_USAGE}")),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("tasuke vision: {e}");
            1
        }
    }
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
        "status" => cmd_voice_status(rest),
        other => Err(format!("unknown subcommand {other:?}\n{VOICE_USAGE}")),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("tasuke voice: {e}");
            1
        }
    }
}

enum VoiceAction {
    Start,
    Stop,
    Toggle,
    Interrupt,
}

fn cmd_voice_action(args: &[String], action: VoiceAction) -> Result<(), String> {
    let mut socket = default_socket_path();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or("--socket needs a path")?),
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    let client = DaemonClient::new(&socket);
    let r = match action {
        VoiceAction::Start => client.voice_start(),
        VoiceAction::Stop => client.voice_stop(),
        VoiceAction::Toggle => client.voice_toggle(),
        VoiceAction::Interrupt => client.voice_interrupt(),
    };
    r.map_err(|e| format!("{}: {e}", socket.display()))
}

fn cmd_voice_speak(args: &[String]) -> Result<(), String> {
    let mut socket = default_socket_path();
    let mut words = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or("--socket needs a path")?),
            other if other.starts_with('-') => return Err(format!("unknown option {other:?}")),
            w => words.push(w),
        }
    }
    let text = words.join(" ");
    if text.trim().is_empty() {
        return Err("speak needs text".into());
    }
    DaemonClient::new(&socket)
        .with_timeout(Duration::from_secs(70))
        .voice_speak(text)
        .map_err(|e| format!("{}: {e}", socket.display()))
}

fn cmd_voice_chime(args: &[String]) -> Result<(), String> {
    let mut socket = default_socket_path();
    let mut kind = tasuke_daemon::ChimeKind::Start;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or("--socket needs a path")?),
            other => {
                kind = tasuke_daemon::ChimeKind::parse(other)
                    .ok_or_else(|| format!("unknown chime kind {other:?} (expected start, stop, or cancel)"))?;
            }
        }
    }
    DaemonClient::new(&socket).voice_chime(kind).map_err(|e| format!("{}: {e}", socket.display()))
}

fn cmd_voice_session(args: &[String]) -> Result<(), String> {
    let mut socket = default_socket_path();
    let mut pos: Vec<&str> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or("--socket needs a path")?),
            other if other.starts_with('-') => return Err(format!("unknown option {other:?}")),
            w => pos.push(w),
        }
    }
    let client = DaemonClient::new(&socket);
    match pos.as_slice() {
        [] | ["status"] => {
            let st = client.status().map_err(|e| format!("{}: {e}", socket.display()))?;
            if let Some(vs) = st.voice_session {
                let title = tasuke_agent::Session::load(&DataDir::user(), &vs)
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
            client.set_voice_session(None).map_err(|e| format!("{}: {e}", socket.display()))?;
            println!("Cleared pinned voice chat — next voice turn will start a new conversation.");
            Ok(())
        }
        ["use", id] => {
            let sid = SessionId::parse(id).ok_or_else(|| format!("invalid session id {id:?}"))?;
            client.set_voice_session(Some(sid.clone())).map_err(|e| format!("{}: {e}", socket.display()))?;
            println!("Pinned voice turns to conversation {sid}.");
            Ok(())
        }
        _ => Err("usage: tasuke voice session [status | new | use <SESSION_ID>]".into()),
    }
}

fn cmd_voice_status(args: &[String]) -> Result<(), String> {
    let mut socket = default_socket_path();
    let mut json = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or("--socket needs a path")?),
            "--json" => json = true,
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    let st = DaemonClient::new(&socket).status().map_err(|e| format!("{}: {e}", socket.display()))?;
    if json {
        let v = serde_json::json!({
            "state": st.voice_state,
            "trigger": st.voice_trigger,
            "tts_backend": st.tts_backend,
            "tts_error": st.tts_error,
            "voice_session": st.voice_session,
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
    } else {
        println!("Voice state:   {:?}", st.voice_state);
        println!("Trigger mode:  {:?}", st.voice_trigger);
        if let Some(tts) = &st.tts_backend {
            let lat = st.last_tts_latency_ms.map(|ms| format!(" ({ms} ms TTFA)")).unwrap_or_default();
            println!("TTS backend:   {tts}{lat}");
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

fn cmd_daemon_run(args: &[String]) -> Result<(), String> {
    let mut cfg = DaemonConfig::user();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => cfg.socket = PathBuf::from(it.next().ok_or("--socket needs a path")?),
            "--data-dir" => cfg.data_dir = DataDir::new(it.next().ok_or("--data-dir needs a path")?),
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    STOP.store(false, Ordering::SeqCst);
    // SAFETY: handler only sets an atomic flag.
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
    }
    let handle = DaemonHandle::start(cfg).map_err(|e| e.to_string())?;
    eprintln!("tasuke-daemon listening on {}", handle.socket().display());
    while handle.is_running() && !STOP.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
    }
    handle.stop();
    handle.join();
    Ok(())
}

fn cmd_daemon_status(args: &[String]) -> Result<(), String> {
    let mut socket = default_socket_path();
    let mut json = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or("--socket needs a path")?),
            "--json" => json = true,
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    let st = DaemonClient::new(&socket).status().map_err(|e| format!("{}: {e}", socket.display()))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&st).unwrap_or_default());
        return Ok(());
    }
    println!("Running (pid {}, protocol v{})", st.pid, st.version);
    println!("Socket:       {}", st.socket);
    println!("Active turns: {} · subscribers: {}", st.active_turns, st.subscribers);
    let tts = st.tts_backend.as_deref().unwrap_or("unknown");
    let wake = if st.wake_active { " · wake listener active" } else { "" };
    println!("Voice:        {:?} (trigger: {:?}{wake} · TTS: {tts})", st.voice_state, st.voice_trigger);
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

fn cmd_daemon_stop(args: &[String]) -> Result<(), String> {
    let mut socket = default_socket_path();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or("--socket needs a path")?),
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    DaemonClient::new(&socket).shutdown().map_err(|e| format!("{}: {e}", socket.display()))?;
    println!("Stopped tasuke-daemon.");
    Ok(())
}

fn cmd_daemon_watch(args: &[String]) -> Result<(), String> {
    let mut socket = default_socket_path();
    let mut session = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or("--socket needs a path")?),
            "--session" => {
                let raw = it.next().ok_or("--session needs an id")?;
                session = Some(SessionId::parse(raw).ok_or("not a session id")?);
            }
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    let sub = DaemonClient::new(&socket).subscribe(session).map_err(|e| format!("{}: {e}", socket.display()))?;
    let mut stdout = std::io::stdout().lock();
    for ev in sub {
        let ev = ev.map_err(|e| e.to_string())?;
        let line = serde_json::to_string(&ev).map_err(|e| e.to_string())?;
        writeln!(stdout, "{line}").map_err(|e| e.to_string())?;
        let _ = stdout.flush();
    }
    Ok(())
}

fn cmd_vision_preflight(args: &[String]) -> Result<(), String> {
    let mut socket = default_socket_path();
    let mut target = CaptureTarget::FocusedWindow;
    let mut json = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--socket" => socket = PathBuf::from(it.next().ok_or("--socket needs a path")?),
            "--window" => target = CaptureTarget::FocusedWindow,
            "--screen" => target = CaptureTarget::Screen,
            "--json" => json = true,
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    let info = DaemonClient::new(&socket)
        .preflight_vision(target, None)
        .map_err(|e| format!("{}: {e}", socket.display()))?;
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

fn cmd_vision_capture(args: &[String]) -> Result<(), String> {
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
                max_width = it.next().ok_or("--max-width needs a number")?.parse().map_err(|_| "invalid width")?
            }
            "--out" => out_path = Some(PathBuf::from(it.next().ok_or("--out needs a path")?)),
            "--json" => json = true,
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    let cancel = AtomicBool::new(false);
    let aizomectl = vec!["aizomectl".into()];
    let frame = vision::capture_frame(1, &aizomectl, target, &cancel)?;
    let t_enc = Instant::now();
    let encoded = frame.encode_overview(max_width, DEFAULT_JPEG_QUALITY)?;
    let encode_ms = t_enc.elapsed().as_millis() as u64;
    if let Some(p) = &out_path {
        std::fs::write(p, &encoded.bytes).map_err(|e| format!("{}: {e}", p.display()))?;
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

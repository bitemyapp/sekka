//! End-to-end GUI integration test for thin-client local window turns:
//! a prompt sent from the window runs on the local `tasuke-daemon` (not
//! in-process), streams simultaneously to an independent daemon subscriber
//! (simulating another window or tailnet peer), and resolves approval cards
//! through the daemon.

#![cfg(feature = "live")]

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aizome_kit::EditorAction;
use aizome_kit::testing::Harness;
use aizome_kit::theme::Appearance;
use tasuke_agent::{DataDir, Event, Options};
use tasuke_daemon::{DaemonClient, DaemonConfig, DaemonEvent, DaemonHandle, TtsBackend, VoiceConfig};
use tasuke_models::{Catalog, ModelId, Paths, PermissionMode};
use tasuke_window::app::{Msg, Page, Tasuke};
use tasuke_window::transcript::Body;

fn temp_root(prefix: &str) -> PathBuf {
    let dir = PathBuf::from("/tmp").join(format!("{prefix}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn spawn_test_llm(responses: Vec<serde_json::Value>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock llm");
    let addr = listener.local_addr().expect("mock llm addr");
    let queue = Arc::new(Mutex::new(VecDeque::from(responses)));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut req_line = String::new();
            let _ = reader.read_line(&mut req_line);
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            if content_len > 0 {
                let mut buf = vec![0u8; content_len];
                let _ = reader.read_exact(&mut buf);
            }
            if req_line.starts_with("GET /health") {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
                continue;
            }
            if req_line.starts_with("GET /props") {
                let props = r#"{"default_generation_settings":{"n_ctx":32768}}"#;
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{props}", props.len());
                let _ = stream.write_all(resp.as_bytes());
                continue;
            }
            let next = queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| serde_json::json!({"text": "done"}));
            let sse = if let Some(text) = next.get("text").and_then(|v| v.as_str()) {
                let c = serde_json::json!({"choices": [{"delta": {"content": text}, "finish_reason": null}]});
                let e = serde_json::json!({"choices": [{"delta": {}, "finish_reason": "stop"}]});
                format!("data: {c}\n\ndata: {e}\n\ndata: [DONE]\n\n")
            } else {
                let name = next["name"].as_str().unwrap();
                let args = next["arguments"].to_string();
                let c = serde_json::json!({
                    "choices": [{
                        "delta": {
                            "tool_calls": [{
                                "index": 0,
                                "id": "call_local_daemon_1",
                                "type": "function",
                                "function": {"name": name, "arguments": args}
                            }]
                        },
                        "finish_reason": null
                    }]
                });
                let e = serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]});
                format!("data: {c}\n\ndata: {e}\n\ndata: [DONE]\n\n")
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{sse}",
                sse.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });
    format!("http://{addr}/v1")
}

#[test]
fn window_turn_runs_on_local_daemon_streams_to_watcher_and_approves_card() {
    let root = temp_root("td");
    let config = root.join("config");
    let data = root.join("data");
    let runtime = root.join("run");
    std::fs::create_dir_all(config.join("tasuke")).unwrap();
    std::fs::create_dir_all(data.join("tasuke")).unwrap();
    std::fs::create_dir_all(&runtime).unwrap();

    // SAFETY: single-test binary; set isolated paths before starting daemon or window.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", &config);
        std::env::set_var("XDG_DATA_HOME", &data);
        std::env::set_var("TASUKE_DATA_DIR", data.join("tasuke"));
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("TASUKE_SECRET_TOOL", root.join("no-secret-tool"));
        std::env::remove_var("ANTHROPIC_API_KEY");
        std::env::remove_var("OPENAI_API_KEY");
        std::env::set_var("TASUKE_DISABLE_FLEET", "1");
    }

    let paths = Paths::from_env();
    let catalog = Catalog::load_default();
    let entry = catalog.get(&ModelId::new("gemma-4-12b")).expect("in catalog");
    let model_dir = data.join("tasuke/models/gemma-4-12b");
    std::fs::create_dir_all(&model_dir).unwrap();
    for f in &entry.files {
        std::fs::File::create(model_dir.join(f.file_name())).unwrap().set_len(f.size.0).unwrap();
    }
    std::fs::write(
        config.join("tasuke/config.toml"),
        "[model]\nid = \"gemma-4-12b\"\n[server]\nport = 9\n[agent]\nact = true\n",
    )
    .unwrap();

    let marker = root.join("approved-local-daemon.txt");
    let cmd = format!("touch {}", marker.display());
    let llm_url = spawn_test_llm(vec![
        serde_json::json!({
            "name": "run_command",
            "arguments": {
                "command": cmd,
                "purpose": "create a marker file via local daemon"
            }
        }),
        serde_json::json!({"text": "All done via local daemon."}),
    ]);

    let mut opts = Options::new(llm_url, "gemma-4-12b");
    opts.data_dir = DataDir::new(data.join("tasuke"));
    opts.act = true;
    opts.set_permission_mode(PermissionMode::Manual);

    let mut voice = VoiceConfig::default();
    voice.tts.backend = TtsBackend::Disabled;

    let socket = paths.daemon_socket();
    let daemon = DaemonHandle::start(DaemonConfig {
        socket: socket.clone(),
        paths: paths.clone(),
        data_dir: DataDir::new(data.join("tasuke")),
        default_options: Some(opts),
        voice: Some(voice),
        enable_voice_monitor: false,
        remote: None,
    })
    .expect("start local daemon");

    // Independent watcher simulating a second Tasuke window or tailnet peer.
    let watcher_seen = Arc::new(Mutex::new((false, false, String::new(), false)));
    let watcher_out = watcher_seen.clone();
    let watcher_sock = socket.clone();
    let watcher = std::thread::spawn(move || {
        let sub = DaemonClient::new(&watcher_sock).subscribe(None).expect("watcher subscribe");
        for ev in sub.flatten() {
            let mut s = watcher_out.lock().unwrap();
            match ev {
                DaemonEvent::TurnPrompt { text, .. } if text.contains("Create the local marker") => {
                    s.0 = true;
                }
                DaemonEvent::TurnEvent { event: Event::ToolCall { .. }, .. } => {
                    s.1 = true;
                }
                DaemonEvent::TurnEvent { event: Event::TextDelta { text }, .. } => {
                    s.2.push_str(&text);
                }
                DaemonEvent::TurnEvent { event: Event::TurnFinished { .. }, .. } => {
                    s.3 = true;
                    break;
                }
                _ => {}
            }
        }
    });
    // Give the watcher thread a moment to register its subscription.
    std::thread::sleep(Duration::from_millis(50));

    let mut h = Harness::with(Tasuke::live(), Appearance::default(), false);
    let w = h.window();
    let connected = h.settle(Duration::from_secs(10), |t| t.daemon_connected && t.daemon_thin_client);
    assert!(connected, "window should connect to thin-client daemon");

    let Page::Conversation(conv_id) = h.program().page else { panic!("expected conversation") };
    h.send(Msg::Edit(conv_id, EditorAction::Insert("Create the local marker".into())));
    h.send(Msg::Send(conv_id));

    let c = h.program().conversation(conv_id).unwrap();
    assert!(c.turn.is_none(), "turn should run on tasuke-daemon, not in-process");
    assert!(c.local_daemon_turn && c.daemon_running, "turn should be tracked as local daemon turn");

    let got_card = h.settle(Duration::from_secs(15), |t| {
        t.conversation(conv_id).is_some_and(|c| c.needs_you())
    });
    assert!(
        got_card,
        "expected approval card from local daemon: {:?}",
        h.program().conversation(conv_id).map(|c| &c.transcript.items)
    );
    assert!(h.click_text(w, "Run"), "clicked Run on local daemon approval card");

    let finished = h.settle(Duration::from_secs(15), |t| {
        t.conversation(conv_id).is_some_and(|c| !c.is_busy())
    });
    assert!(finished, "local daemon turn should complete after Run");
    assert!(marker.is_file(), "command executed via local daemon after approval");

    let conv = h.program().conversation(conv_id).unwrap();
    assert!(conv.turn.is_none());
    assert!(!conv.local_daemon_turn);
    assert_eq!(conv.sent, 1, "originating window must not double-count echoed TurnPrompt");
    assert!(
        conv.transcript
            .items
            .iter()
            .any(|item| matches!(&item.body, Body::Answer(a) if a.text.contains("All done via local daemon."))),
        "expected daemon answer in window transcript: {:?}",
        conv.transcript.items
    );

    watcher.join().expect("watcher finished");
    let (saw_prompt, saw_tool, saw_text, saw_done) = watcher_seen.lock().unwrap().clone();
    assert!(saw_prompt, "watcher saw TurnPrompt");
    assert!(saw_tool, "watcher saw ToolCall");
    assert!(saw_text.contains("All done via local daemon."), "watcher saw streamed TextDelta: {saw_text:?}");
    assert!(saw_done, "watcher saw TurnFinished");

    drop(daemon);
    let _ = std::fs::remove_dir_all(&root);
}

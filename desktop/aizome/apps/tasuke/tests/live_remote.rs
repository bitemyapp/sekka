//! End-to-end GUI integration test for multi-machine fleet discovery, remote
//! conversation dispatch, live TCP peer event subscriptions, and remote approval
//! card execution against a real `tasuke-daemon` instance.

#![cfg(feature = "live")]

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aizome_kit::EditorAction;
use aizome_kit::testing::Harness;
use aizome_kit::theme::Appearance;
use tasuke_agent::{DataDir, Options};
use tasuke_daemon::remote::{Identity, PeerNode, RemoteListen, RemoteSettings, Tailnet};
use tasuke_daemon::{DaemonConfig, DaemonHandle, TtsBackend, VoiceConfig};
use tasuke_models::{Paths, PermissionMode};
use tasuke_window::app::{Msg, Page, Tasuke};
use tasuke_window::transcript::Body;

#[derive(Debug)]
struct TestTailnet {
    own: Vec<IpAddr>,
    owner: String,
    caller_ip: IpAddr,
    caller: Identity,
}

impl Tailnet for TestTailnet {
    fn own_addresses(&self) -> std::io::Result<Vec<IpAddr>> {
        Ok(self.own.clone())
    }

    fn owner(&self) -> std::io::Result<String> {
        Ok(self.owner.clone())
    }

    fn whois(&self, ip: IpAddr) -> std::io::Result<Option<Identity>> {
        Ok((ip == self.caller_ip).then(|| self.caller.clone()))
    }

    fn peers(&self) -> std::io::Result<Vec<PeerNode>> {
        Ok(Vec::new())
    }
}

fn temp_root(prefix: &str) -> PathBuf {
    let base = if std::env::temp_dir().as_os_str().len() > 40 {
        PathBuf::from("/tmp")
    } else {
        std::env::temp_dir()
    };
    let dir = base.join(format!("{prefix}-{}-{}", std::process::id(), 1));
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
                                "id": "call_remote_1",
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
fn window_discovers_peer_daemon_runs_remote_turn_and_approves_tool_card() {
    let root = temp_root("tasuke-gui-remote");
    let peer_root = root.join("peer");
    let win_config = root.join("win-cfg");
    let win_data = root.join("win-data");
    std::fs::create_dir_all(&peer_root).unwrap();
    std::fs::create_dir_all(win_config.join("tasuke")).unwrap();
    std::fs::create_dir_all(&win_data).unwrap();

    let marker = root.join("approved-from-gui.txt");
    let cmd = format!("touch {}", marker.display());
    let llm_url = spawn_test_llm(vec![
        serde_json::json!({
            "name": "run_command",
            "arguments": {
                "command": cmd,
                "purpose": "create a test marker file on the peer"
            }
        }),
        serde_json::json!({"text": "All done on sekka-peer."}),
    ]);

    let mut peer_opts = Options::new(llm_url, "mock-model");
    peer_opts.data_dir = DataDir::new(peer_root.join("data"));
    peer_opts.act = true;
    peer_opts.set_permission_mode(PermissionMode::Manual);

    let mut peer_voice = VoiceConfig::default();
    peer_voice.tts.backend = TtsBackend::Disabled;

    let tailnet = Arc::new(TestTailnet {
        own: vec!["100.64.0.1".parse().unwrap()],
        owner: "me@example.com".into(),
        caller_ip: "127.0.0.1".parse().unwrap(),
        caller: Identity { login: "me@example.com".into(), machine: "laptop".into(), tagged: false },
    });

    let peer_cfg = DaemonConfig {
        socket: peer_root.join("agent.sock"),
        paths: Paths::under(&peer_root),
        data_dir: DataDir::new(peer_root.join("data")),
        default_options: Some(peer_opts),
        voice: Some(peer_voice),
        enable_voice_monitor: false,
        remote: Some(RemoteListen {
            settings: RemoteSettings { enabled: true, ..RemoteSettings::default() },
            tailnet,
            bind: Some(vec!["127.0.0.1:0".parse().unwrap()]),
            bind_models: None,
            models_upstream: None,
        }),
    };
    let peer = DaemonHandle::start(peer_cfg).expect("start peer daemon");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while peer.remote_addrs().is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let peer_addr = peer.remote_addrs()[0];

    let no_tailscale = root.join("no-tailscale");
    let local_cfg = format!(
        "[remote]\ntailscale = {:?}\n\n[remote.machines]\nsekka-peer = \"{peer_addr}\"\n",
        no_tailscale.display().to_string()
    );
    std::fs::write(win_config.join("tasuke/config.toml"), local_cfg).unwrap();

    // SAFETY: single-test binary; set isolated paths before starting the window.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", &win_config);
        std::env::set_var("XDG_DATA_HOME", &win_data);
        std::env::set_var("TASUKE_DATA_DIR", win_data.join("tasuke"));
        std::env::set_var("XDG_RUNTIME_DIR", root.join("runtime"));
        std::env::set_var("TASUKE_SECRET_TOOL", root.join("no-secret-tool"));
        std::env::remove_var("ANTHROPIC_API_KEY");
        std::env::remove_var("OPENAI_API_KEY");
        std::env::remove_var("TASUKE_DISABLE_FLEET");
    }

    let mut h = Harness::with(Tasuke::live(), Appearance::default(), false);
    let w = h.window();
    // Window has no local model; user dismisses FirstRun and manages remote nodes instead.
    if h.program().first_run.is_some() {
        h.send(Msg::FirstRunSkip);
    }

    let discovered = h.settle(Duration::from_secs(10), |t| {
        t.machines
            .by_name("sekka-peer")
            .is_some_and(|m| m.can_host_chat() && m.subscribed)
    });
    assert!(discovered, "peer discovered and subscribed: {:?}", h.program().machines);

    h.send(Msg::Show(Page::Machines));
    assert!(h.texts(w).iter().any(|t| t == "sekka-peer"), "{:?}", h.texts(w));
    h.send(Msg::NewRemoteConversation("sekka-peer".into()));
    let Page::Conversation(conv_id) = h.program().page else { panic!("expected conversation") };
    assert_eq!(h.program().conversation(conv_id).unwrap().remote_machine(), Some("sekka-peer"));

    h.send(Msg::Edit(conv_id, EditorAction::Insert("Create the marker file".into())));
    h.send(Msg::Send(conv_id));

    let got_card = h.settle(Duration::from_secs(15), |t| {
        t.conversation(conv_id).is_some_and(|c| c.needs_you())
    });
    assert!(
        got_card,
        "expected remote approval card in window: {:?}",
        h.program().conversation(conv_id).map(|c| &c.transcript.items)
    );
    let texts = h.texts(w);
    assert!(texts.iter().any(|t| t == "Run this command?"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "sekka-peer"), "{texts:?}");

    assert!(h.click_text(w, "Run"), "clicked Run on remote approval card");
    let finished = h.settle(Duration::from_secs(15), |t| {
        t.conversation(conv_id).is_some_and(|c| !c.is_busy())
    });
    assert!(finished, "remote turn should complete after Run");
    assert!(marker.is_file(), "peer command executed after remote approval");
    let conv = h.program().conversation(conv_id).unwrap();
    assert!(
        conv.transcript
            .items
            .iter()
            .any(|item| matches!(&item.body, Body::Answer(a) if a.text.contains("All done on sekka-peer."))),
        "expected peer reply in transcript: {:?}",
        conv.transcript.items
    );

    // End-to-end GUI add & remove of a peer machine in `[remote.machines]`,
    // verifying it persists to config.toml and probes the live peer daemon.
    h.send(Msg::Show(Page::Machines));
    h.send(Msg::MachinesOpenAdd);
    h.send(Msg::MachinesEditorName("peer-alias".into()));
    h.send(Msg::MachinesEditorAddress(peer_addr.to_string()));
    h.send(Msg::MachinesEditorSave);
    let alias_ready = h.settle(Duration::from_secs(10), |t| {
        !t.machines.editor_saving
            && !t.machines.editor_open
            && t.machines.by_name("peer-alias").is_some_and(|m| m.configured && m.can_host_chat())
    });
    assert!(alias_ready, "expected GUI-added peer-alias to probe ready: {:?}", h.program().machines);
    let cfg_after_add = std::fs::read_to_string(win_config.join("tasuke/config.toml")).unwrap();
    assert!(cfg_after_add.contains("peer-alias"), "config should contain peer-alias: {cfg_after_add}");

    h.send(Msg::MachinesRemove("peer-alias".into()));
    let alias_removed = h.settle(Duration::from_secs(10), |t| t.machines.by_name("peer-alias").is_none());
    assert!(alias_removed, "expected peer-alias to be removed: {:?}", h.program().machines);
    let cfg_after_rm = std::fs::read_to_string(win_config.join("tasuke/config.toml")).unwrap();
    assert!(!cfg_after_rm.contains("peer-alias"), "config should no longer contain peer-alias: {cfg_after_rm}");
    drop(peer);
    let _ = std::fs::remove_dir_all(&root);
}

//! The alert agent against a notification daemon of its own on a
//! private bus: an alert is posted with Snooze and Open, Snooze brings
//! it back later, Open says which day to show.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jiff::SignedDuration;
use jiff::Timestamp;
use jiff::civil::datetime;
use jiff::tz::TimeZone;
use koyomi::agent::{Agent, AgentState, Dbus, Reply};
use koyomi::settings::Settings;
use koyomi::store::Store;
use zbus::zvariant::OwnedValue;

/// A `dbus-daemon` of the test's own.
struct Bus {
    child: Child,
    address: String,
    dir: PathBuf,
}

impl Bus {
    fn start(name: &str) -> Option<Bus> {
        let base = std::env::temp_dir();
        let leaf = format!("koyomi-{name}-{}", std::process::id());
        let dir =
            if base.as_os_str().len() + leaf.len() > 80 { PathBuf::from("/tmp").join(&leaf) } else { base.join(&leaf) };
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n<busconfig><type>session</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth><policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/><allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>\n",
                dir.display()
            ),
        )
        .unwrap();
        let mut child = match Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--print-address", "--nofork"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("skipping: no dbus-daemon ({e})");
                return None;
            }
            Err(e) => panic!("failed to spawn dbus-daemon: {e}"),
        };
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let address = line.trim().to_owned();
        if address.is_empty() {
            let out = child.wait_with_output().unwrap();
            panic!("dbus-daemon printed no address: {}", String::from_utf8_lossy(&out.stderr));
        }
        Some(Bus { child, address, dir })
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

type Posted = Arc<Mutex<Vec<(u32, String, String, Vec<String>, String)>>>;

/// The shell's part: org.freedesktop.Notifications, writing down what's posted.
struct Daemon {
    posted: Posted,
    next: u32,
    notified: Option<Sender<u32>>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Daemon {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &mut self,
        app: String,
        replaces: u32,
        _icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        _timeout: i32,
    ) -> u32 {
        let entry = hints.get("desktop-entry").and_then(|v| String::try_from(v.clone()).ok()).unwrap_or_default();
        let id = if replaces != 0 {
            replaces
        } else {
            self.next += 1;
            self.next
        };
        self.posted.lock().unwrap().push((id, format!("{app}: {summary}"), body, actions, entry));
        if let Some(tx) = &self.notified {
            let _ = tx.send(id);
        }
        id
    }
}

struct AgentProcess(Child);

impl Drop for AgentProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn format_ics_utc(ts: Timestamp) -> String {
    let dt = ts.to_zoned(TimeZone::UTC).datetime();
    format!("{:04}{:02}{:02}T{:02}{:02}{:02}Z", dt.year(), dt.month(), dt.day(), dt.hour(), dt.minute(), dt.second())
}

fn spawn_agent(bus_address: &str, root: &std::path::Path) -> (AgentProcess, std::sync::mpsc::Receiver<String>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_aizome-koyomi"))
        .arg("--agent")
        .env("DBUS_SESSION_BUS_ADDRESS", bus_address)
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("TZ", "UTC")
        .env("RUST_LOG", "warn")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn aizome-koyomi --agent");
    let stderr = child.stderr.take().expect("stderr piped");
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    (AgentProcess(child), rx)
}

fn wait_for_log(rx: &std::sync::mpsc::Receiver<String>, needle: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(line) => {
                if line.contains(needle) {
                    return;
                }
                seen.push(line);
            }
            Err(_) => break,
        }
    }
    panic!("did not see {needle:?} in agent logs; saw: {seen:?}");
}

fn seed_pending_reminder(root: &std::path::Path, now: Timestamp) -> PathBuf {
    let data = root.join("data/aizome/koyomi");
    let state = root.join("state/aizome/koyomi");
    let config = root.join("config/aizome");
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&config).unwrap();
    let start = format_ics_utc(now.checked_add(SignedDuration::from_mins(5)).unwrap());
    let end = format_ics_utc(now.checked_add(SignedDuration::from_mins(35)).unwrap());
    std::fs::write(
        data.join("work.ics"),
        format!(
            "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Work\r\nBEGIN:VEVENT\r\nUID:pending-login\r\nDTSTART:{start}\r\nDTEND:{end}\r\nSUMMARY:Stand-up\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT10M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        ),
    )
    .unwrap();
    let state_file = state.join("agent.json");
    let initial = AgentState {
        last_check: Some(now.checked_sub(SignedDuration::from_mins(15)).unwrap().as_second()),
        fired: Default::default(),
        snoozed: Vec::new(),
    };
    std::fs::write(&state_file, serde_json::to_string(&initial).unwrap()).unwrap();
    state_file
}

#[test]
fn alerts_are_notifications_with_snooze_and_open() {
    let Some(bus) = Bus::start("basic") else { return };
    let posted: Posted = Arc::default();
    let server = zbus::blocking::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .name("org.freedesktop.Notifications")
        .unwrap()
        .serve_at("/org/freedesktop/Notifications", Daemon { posted: posted.clone(), next: 0, notified: None })
        .unwrap()
        .build()
        .unwrap();

    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("koyomi-agent-bus");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("work.ics"),
        "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Work\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Europe/London:20261019T093000\r\nDTEND;TZID=Europe/London:20261019T094500\r\nSUMMARY:Stand-up\r\nLOCATION:Room 4\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT10M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    )
    .unwrap();
    let tz = TimeZone::get("Europe/London").unwrap();
    let at = |h: i8, m: i8| datetime(2026, 10, 19, h, m, 0, 0).to_zoned(tz.clone()).unwrap().timestamp();
    let mut agent = Agent::new(Store::open(&dir), tz.clone(), AgentState::default(), &Settings::default());
    let mut dbus = Dbus::at(&bus.address).unwrap();
    let (tx, rx) = channel();
    dbus.listen(tx).unwrap();

    assert_eq!(agent.deliver(at(9, 20), true, &mut dbus), 1);
    let (id, summary, body, actions, entry) = posted.lock().unwrap()[0].clone();
    assert_eq!(summary, "Koyomi: Stand-up");
    assert_eq!(body, "In 10 min · 09:30–09:45 · Room 4");
    assert_eq!(actions, ["default", "Open", "snooze", "Snooze", "open", "Open"]);
    assert_eq!(entry, "org.aizome.Koyomi");

    // The person presses Snooze.
    server
        .emit_signal(
            None::<&str>,
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "ActionInvoked",
            &(id, "snooze"),
        )
        .unwrap();
    let reply = rx.recv_timeout(Duration::from_secs(5)).expect("the agent hears it");
    assert_eq!(reply, Reply::Snooze(id));
    assert_eq!(agent.handle(reply, at(9, 21)), None);
    assert_eq!(agent.deliver(at(9, 25), true, &mut dbus), 0);
    assert_eq!(agent.deliver(at(9, 31), true, &mut dbus), 1);
    let id2 = posted.lock().unwrap()[1].0;
    // Then Open: the day to show.
    server
        .emit_signal(
            None::<&str>,
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "ActionInvoked",
            &(id2, "open"),
        )
        .unwrap();
    let reply = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(agent.handle(reply, at(9, 32)).as_deref(), Some("2026-10-19"));
    // Closing one is heard too.
    server
        .emit_signal(
            None::<&str>,
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "NotificationClosed",
            &(id2, 2u32),
        )
        .unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Reply::Closed(id2));
}

#[test]
fn pending_reminder_retries_when_notification_server_appears() {
    let Some(bus) = Bus::start("delay") else { return };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("koyomi-delayed-{}", std::process::id()));
    let state_file = seed_pending_reminder(&root, Timestamp::now());

    // Start the real agent binary before any notification server owns the bus name.
    let (_agent, logs) = spawn_agent(&bus.address, &root);
    wait_for_log(&logs, "Notify:", Duration::from_secs(5));

    // Now the shell starts and takes org.freedesktop.Notifications.
    let posted: Posted = Arc::default();
    let (notified_tx, notified_rx) = channel();
    let server = zbus::blocking::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .name("org.freedesktop.Notifications")
        .unwrap()
        .serve_at(
            "/org/freedesktop/Notifications",
            Daemon { posted: posted.clone(), next: 0, notified: Some(notified_tx) },
        )
        .unwrap()
        .build()
        .unwrap();

    // NameOwnerChanged wakes the agent promptly, without waiting for the 30 s poll.
    let id = notified_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("failed reminder must be retried when the notification server appears");
    assert_eq!(id, 1);
    let list = posted.lock().unwrap().clone();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].1, "Koyomi: Stand-up");

    // Once delivered, state persists it as fired and it is not posted again.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let saved: AgentState = serde_json::from_str(&std::fs::read_to_string(&state_file).unwrap()).unwrap();
        if !saved.fired.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "delivered reminder was not saved in fired");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(notified_rx.recv_timeout(Duration::from_millis(300)).is_err(), "reminder must not repeat");

    // Actions from the late-started server are heard too.
    server
        .emit_signal(
            None::<&str>,
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "ActionInvoked",
            &(id, "snooze"),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let saved: AgentState = serde_json::from_str(&std::fs::read_to_string(&state_file).unwrap()).unwrap();
        if !saved.snoozed.is_empty() {
            assert_eq!(saved.snoozed[0].1.summary, "Stand-up");
            break;
        }
        assert!(Instant::now() < deadline, "Snooze from late-started server was not recorded");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn failed_reminder_survives_agent_restart() {
    let Some(bus) = Bus::start("restart") else { return };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("koyomi-restart-{}", std::process::id()));
    let now = Timestamp::now();
    let state_file = seed_pending_reminder(&root, now);
    let initial_state = std::fs::read_to_string(&state_file).unwrap();

    // First run: no notification server; Notify fails and state is saved.
    {
        let (_agent, logs) = spawn_agent(&bus.address, &root);
        wait_for_log(&logs, "Notify:", Duration::from_secs(5));
        // Wait for save_if_changed() to flush agent.json (last_check updates).
        let deadline = Instant::now() + Duration::from_secs(2);
        while std::fs::read_to_string(&state_file).unwrap() == initial_state && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    let saved: AgentState = serde_json::from_str(&std::fs::read_to_string(&state_file).unwrap()).unwrap();
    assert!(saved.fired.is_empty(), "failed reminder must not be persisted as fired: {:?}", saved.fired);

    // Notification server comes up and the agent restarts.
    let posted: Posted = Arc::default();
    let (notified_tx, notified_rx) = channel();
    let _server = zbus::blocking::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .name("org.freedesktop.Notifications")
        .unwrap()
        .serve_at(
            "/org/freedesktop/Notifications",
            Daemon { posted: posted.clone(), next: 0, notified: Some(notified_tx) },
        )
        .unwrap()
        .build()
        .unwrap();

    let (_agent2, _logs2) = spawn_agent(&bus.address, &root);
    let id = notified_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("restarted agent must deliver previously failed reminder");
    assert_eq!(id, 1);
    assert_eq!(posted.lock().unwrap()[0].1, "Koyomi: Stand-up");
}

//! Idle watchers stay silent at rest and stop promptly when dropped.

mod common;

use aizome_sys::audio::Audio;
use aizome_sys::mpris::Mpris;
use aizome_sys::power::{Backlight, PowerProfiles, Upower};
use aizome_sys::screensaver::ScreenSaver;
use aizome_sys::statusnotifier::StatusNotifier;
use aizome_sys::{Takeover, Wake};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Both tests inspect process-global `/proc/self/task` for `aizome-sys *`
/// threads, so serialize them within this test binary.
static SERIAL: Mutex<()> = Mutex::new(());

/// Read `(tid -> (comm, voluntary_ctxt_switches))` for all threads whose
/// name starts with `prefix`.
fn matching_threads(prefix: &str) -> HashMap<u32, (String, u64)> {
    let mut out = HashMap::new();
    let Ok(entries) = std::fs::read_dir("/proc/self/task") else { return out };
    for entry in entries.flatten() {
        let Ok(tid) = entry.file_name().to_string_lossy().parse::<u32>() else { continue };
        let dir = entry.path();
        let Ok(comm) = std::fs::read_to_string(dir.join("comm")) else { continue };
        let comm = comm.trim().to_owned();
        if !comm.starts_with(prefix) {
            continue;
        }
        let Ok(status) = std::fs::read_to_string(dir.join("status")) else { continue };
        let switches = status
            .lines()
            .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0);
        out.insert(tid, (comm, switches));
    }
    out
}

#[test]
fn idle_dbus_watchers_do_not_poll_and_exit_promptly_on_drop() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let bus = test_bus!();
    let conn = bus.bus();

    let upower = Upower::with_bus(conn.clone(), Wake::none());
    let profiles = PowerProfiles::with_bus(conn.clone(), Wake::none());
    let mpris = Mpris::with_bus(conn.clone(), Wake::none());
    let status = StatusNotifier::start(&conn, Wake::none(), Takeover::Any).expect("status notifier");
    let saver = ScreenSaver::start(&conn, Wake::none(), Takeover::Any).expect("screen saver");

    // Let startup queries and subscriptions settle.
    std::thread::sleep(Duration::from_millis(150));

    let before = matching_threads("aizome-sys ");
    assert!(before.len() >= 7, "expected follower threads to be running: {before:?}");

    // Wait >3x the old 250 ms polling period; truly blocking threads do not wake.
    std::thread::sleep(Duration::from_millis(800));
    let after = matching_threads("aizome-sys ");

    for (tid, (comm, sw0)) in &before {
        let (_, sw1) = after
            .get(tid)
            .unwrap_or_else(|| panic!("idle thread {comm} (tid {tid}) exited early during 800 ms window"));
        let delta = sw1.saturating_sub(*sw0);
        assert_eq!(delta, 0, "idle thread {comm} (tid {tid}) woke {delta} times in 800 ms");
    }

    // Dropping every handle wakes and exits every watcher thread promptly.
    let drop_start = Instant::now();
    drop(upower);
    drop(profiles);
    drop(mpris);
    drop(status);
    drop(saver);

    let tids: Vec<u32> = before.keys().copied().collect();
    while drop_start.elapsed() < Duration::from_secs(2) {
        let alive = matching_threads("aizome-sys ");
        if tids.iter().all(|tid| !alive.contains_key(tid)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let alive = matching_threads("aizome-sys ");
    let remaining: Vec<_> = tids.iter().filter_map(|tid| alive.get(tid).map(|(c, _)| (tid, c))).collect();
    assert!(remaining.is_empty(), "watcher threads did not exit promptly after drop: {remaining:?}");
    assert!(
        drop_start.elapsed() < Duration::from_millis(250),
        "watcher threads took {:?} to stop",
        drop_start.elapsed()
    );
}

#[test]
fn backlight_and_audio_watchers_do_not_poll_when_idle_or_absent() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // Missing backlight directory spawns no polling thread.
    let empty_root = std::env::temp_dir().join(format!("aizome-sys-no-bl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&empty_root);
    let no_bl = Backlight::with(None, empty_root.clone(), None, Wake::none());
    assert!(!no_bl.available());
    assert!(matching_threads("aizome-sys back").is_empty());
    drop(no_bl);

    // Existing backlight directory blocks in poll without periodic wakeups, and exits on drop.
    let root = std::env::temp_dir().join(format!("aizome-sys-idle-bl-{}", std::process::id()));
    let dir = root.join("intel_backlight");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("max_brightness"), "100\n").unwrap();
    std::fs::write(dir.join("actual_brightness"), "50\n").unwrap();
    std::fs::write(dir.join("brightness"), "50\n").unwrap();
    std::fs::write(dir.join("type"), "raw\n").unwrap();

    let bl = Backlight::with(None, root.clone(), None, Wake::none());
    let audio = Audio::with_server(Some("unix:/nonexistent/aizome-idle-test-pulse".into()), Wake::none());

    std::thread::sleep(Duration::from_millis(150));
    let bl_before = matching_threads("aizome-sys back");
    let audio_before = matching_threads("aizome-sys audi");
    assert_eq!(bl_before.len(), 1, "expected backlight watcher thread");
    assert_eq!(audio_before.len(), 1, "expected audio watcher thread");

    std::thread::sleep(Duration::from_millis(800));
    let bl_after = matching_threads("aizome-sys back");
    let audio_after = matching_threads("aizome-sys audi");

    for (tid, (comm, sw0)) in &bl_before {
        let (_, sw1) = bl_after
            .get(tid)
            .unwrap_or_else(|| panic!("idle thread {comm} (tid {tid}) exited early during 800 ms window"));
        let delta = sw1.saturating_sub(*sw0);
        assert_eq!(delta, 0, "idle thread {comm} woke {delta} times in 800 ms");
    }
    for (tid, (comm, sw0)) in &audio_before {
        let (_, sw1) = audio_after
            .get(tid)
            .unwrap_or_else(|| panic!("idle thread {comm} (tid {tid}) exited early during 800 ms window"));
        let delta = sw1.saturating_sub(*sw0);
        assert_eq!(delta, 0, "idle thread {comm} woke {delta} times in 800 ms (expected single backoff wait)");
    }

    let drop_start = Instant::now();
    drop(bl);
    drop(audio);
    let tids: Vec<u32> = bl_before.keys().chain(audio_before.keys()).copied().collect();
    while drop_start.elapsed() < Duration::from_secs(2) {
        let alive = matching_threads("aizome-sys ");
        if tids.iter().all(|tid| !alive.contains_key(tid)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        drop_start.elapsed() < Duration::from_millis(250),
        "backlight/audio threads took {:?} to stop",
        drop_start.elapsed()
    );
    let _ = std::fs::remove_dir_all(&root);
}

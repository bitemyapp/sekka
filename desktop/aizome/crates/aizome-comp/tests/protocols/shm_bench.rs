//! Run with tests/performance/shm/run.sh. Compare independent release
//! builds using the same two clients. The compositor's frame timer leaves
//! out the upload during commit, so use process clocks for both sides.

use std::path::Path;
use std::process::{Child, Command};

use super::*;

fn cpu(pid: u32) -> Duration {
    let mut id = 0;
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: both out-pointers refer to writable locals. Use each
    // result only after the call has reported success.
    unsafe {
        assert_eq!(libc::clock_getcpuclockid(pid as libc::pid_t, &mut id), 0);
        assert_eq!(libc::clock_gettime(id, &mut ts), 0);
    }
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

/// Proportional set size and its shared memory component in KiB.
fn pss(pid: u32) -> (u64, u64) {
    let text = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).unwrap();
    let kib = |key: &str| {
        let tail = text.lines().find_map(|line| line.strip_prefix(key)).unwrap();
        tail.split_whitespace().next().unwrap().parse().unwrap()
    };
    (kib("Pss:"), kib("Pss_Shmem:"))
}

fn frames(c: &Compositor) -> u64 {
    let Response::Stats { stats } = c.request(Request::Stats { reset: true }) else { panic!() };
    assert_eq!(stats.renderer, std::env::var("SHM_BENCH_RENDERER").unwrap(), "{}", c.log_text());
    stats.outputs[0].frames_rendered
}

fn measure(c: &Compositor, client: u32, workload: &str, run: impl FnOnce() -> Option<usize>) {
    frames(c);
    let server = c.pid();
    let start = Instant::now();
    let before_server = cpu(server);
    let before_client = cpu(client);
    let releases = run();
    let server_us = (cpu(server) - before_server).as_micros();
    let client_us = (cpu(client) - before_client).as_micros();
    let elapsed_us = start.elapsed().as_micros();
    let rendered = frames(c);
    assert!(rendered > 0, "no frames rendered");
    let (server_kib, server_shm) = pss(server);
    let (client_kib, client_shm) = pss(client);
    let releases = releases.map_or_else(|| "-".into(), |n| n.to_string());
    println!(
        "sample\t{workload}\t{elapsed_us}\t{rendered}\t{server_us}\t{client_us}\t\
         {server_kib}\t{client_kib}\t{server_shm}\t{client_shm}\t{releases}"
    );
}

struct Animation(Child);

impl Drop for Animation {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn fullscreen(c: &Compositor) {
    let child = Command::new(std::env::var_os("SHM_BENCH_CLIENT").unwrap())
        .arg("animate")
        .env("WAYLAND_DISPLAY", &c.socket)
        .env("XDG_RUNTIME_DIR", &c.dir)
        .env("HOME", c.dir.join("home"))
        .env("XDG_CONFIG_HOME", c.dir.join("config"))
        .env("XDG_CACHE_HOME", c.dir.join("cache"))
        .env("XDG_STATE_HOME", c.dir.join("state"))
        .env("XDG_DATA_HOME", c.dir.join("data"))
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .spawn()
        .unwrap();
    let animation = Animation(child);
    let window = c.wait_window("org.aizome.test-client");
    c.ok(Request::Fullscreen { id: Some(window.id), state: Some(true) });
    c.wait_windows("fullscreen animation", |ws| {
        ws.iter().any(|w| w.id == window.id && w.fullscreen && (w.geometry.w, w.geometry.h) == (1440, 900))
    });
    std::thread::sleep(Duration::from_secs(1));
    measure(c, animation.0.id(), "fullscreen", || {
        std::thread::sleep(Duration::from_secs(4));
        None
    });
}

/// Stress many uses with effectively no pixel traffic. Older builds
/// have different release policies, so report the event count as well.
fn shared(c: &Compositor) {
    let mut a = Client::new(c, "org.example.probe");
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let buffer = a.buffer(4, 4, 0x00aa33);
    let mut children = Vec::new();
    for i in 0..128 {
        let child = a.compositor.create_surface(&a.qh, ());
        let sub = sc.get_subsurface(&child, &a.surface, &a.qh, ());
        sub.set_position(i % 16 * 4, i / 16 * 4);
        children.push((child, sub));
    }
    let mut batches = |n| {
        for _ in 0..n {
            for (child, _) in &children {
                child.attach(Some(&buffer), 0, 0);
                child.damage_buffer(0, 0, 4, 4);
                child.commit();
            }
            a.surface.commit();
            a.roundtrip();
        }
    };
    batches(128);
    let releases = || buffer.data::<AtomicUsize>().unwrap().load(Ordering::Relaxed);
    let before = releases();
    measure(c, std::process::id(), "shared", || {
        batches(2048);
        Some(releases() - before)
    });
}

#[test]
#[ignore = "manual release comparison, see docs/performance/shm.md"]
fn process_costs() {
    let renderer = std::env::var("SHM_BENCH_RENDERER").unwrap();
    let exe = std::env::var_os("SHM_BENCH_EXE").unwrap();
    let start = |output| {
        Compositor::start(Options {
            exe: Some(Path::new(&exe)),
            renderer: Some(&renderer),
            outputs: &[output],
            ..Default::default()
        })
    };
    fullscreen(&start("2880x1800@2"));
    shared(&start("1280x800@1"));
}

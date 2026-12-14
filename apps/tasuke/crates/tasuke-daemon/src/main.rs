//! Standalone `tasuke-daemon` executable (run by `tasuke-agent.service`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tasuke_agent::DataDir;
use tasuke_daemon::{DaemonConfig, DaemonHandle};

static STOP: AtomicBool = AtomicBool::new(false);
static LOGGER: StderrLogger = StderrLogger;

struct StderrLogger;

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("tasuke-daemon [{}] {}: {}", record.level(), record.target(), record.args());
        }
    }

    fn flush(&self) {}
}

fn init_logging() {
    let level = std::env::var("RUST_LOG")
        .ok()
        .as_deref()
        .and_then(|raw| match raw.trim().to_ascii_lowercase().as_str() {
            "off" => Some(log::LevelFilter::Off),
            "error" => Some(log::LevelFilter::Error),
            "warn" => Some(log::LevelFilter::Warn),
            "info" => Some(log::LevelFilter::Info),
            "debug" => Some(log::LevelFilter::Debug),
            "trace" => Some(log::LevelFilter::Trace),
            _ => None,
        })
        .unwrap_or(log::LevelFilter::Info);
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(level);
    }
}

extern "C" fn handle_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn main() {
    init_logging();
    let mut cfg = DaemonConfig::user();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => {
                let Some(p) = args.next() else {
                    eprintln!("tasuke-daemon: --socket requires a path");
                    std::process::exit(2);
                };
                cfg.socket = PathBuf::from(p);
            }
            "--data-dir" => {
                let Some(p) = args.next() else {
                    eprintln!("tasuke-daemon: --data-dir requires a path");
                    std::process::exit(2);
                };
                cfg.data_dir = DataDir::new(p);
            }
            "-h" | "--help" => {
                println!(
                    "tasuke-daemon — persistent background agent & vision daemon for Tasuke\n\n\
                     USAGE:\n  tasuke-daemon [--socket PATH] [--data-dir PATH]"
                );
                return;
            }
            other => {
                eprintln!("tasuke-daemon: unknown argument {other:?}");
                std::process::exit(2);
            }
        }
    }

    // SAFETY: handle_signal only touches an AtomicBool.
    unsafe {
        libc::signal(libc::SIGINT, handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
    }

    let handle = match DaemonHandle::start(cfg) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("tasuke-daemon: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("tasuke-daemon listening on {}", handle.socket().display());
    while handle.is_running() && !STOP.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
    }
    handle.stop();
    handle.join();
}

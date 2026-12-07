//! Standalone `tasuke-daemon` executable (run by `tasuke-agent.service`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tasuke_agent::DataDir;
use tasuke_daemon::{DaemonConfig, DaemonHandle};

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

fn main() {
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

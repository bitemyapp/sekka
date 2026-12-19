use std::env;
use std::io;
use std::process::ExitCode;

use aizome_askpass::{Askpass, Request, write_outcome};

fn has_wayland_display() -> bool {
    env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || env::var_os("WAYLAND_SOCKET").is_some_and(|v| !v.is_empty())
}

fn main() -> ExitCode {
    // Prevent credentials from entering core dumps or ptrace attachments.
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0);
    }

    if !has_wayland_display() {
        eprintln!("aizome-askpass: no Wayland display available (WAYLAND_DISPLAY is not set)");
        return ExitCode::FAILURE;
    }

    let request = Request::from_process();
    let mut dialog = match aizome_kit::try_run(Askpass::new(request)) {
        Ok(dialog) => dialog,
        Err(err) => {
            eprintln!("aizome-askpass: {err}");
            return ExitCode::FAILURE;
        }
    };

    let outcome = dialog.take_outcome();
    drop(dialog);

    let mut stdout = io::stdout().lock();
    write_outcome(outcome, &mut stdout)
}

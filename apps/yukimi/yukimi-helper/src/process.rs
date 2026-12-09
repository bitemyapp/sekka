// SPDX-License-Identifier: MIT OR Apache-2.0
//! Running programs for the helper, and stopping when Yukimi asks.
//!
//! A stop is a phase of the whole process: once asked for, no new program
//! starts and the running one is sent SIGTERM. Two kinds of step change
//! that. After the commit ([`change::RestorePoint::attempt`]) the work
//! finishes whatever happens, so that the system is never left half
//! switched. An [`Unstoppable`] step (deleting generations and updating the
//! boot menu, [`clean`]) finishes first, and a stop asked for meanwhile
//! takes effect when it ends.
//!
//! The helper runs only the programs this crate names ([`Program`]). Those
//! that change what a restore point or the boot menu must cover
//! (`nix-channel`, `nix-store`, `nix-env`, `nix flake update`) are named
//! only in the step that covers them, so the helper's program can't run
//! them around that step. Running a program by name doesn't compile:
//!
//! ```compile_fail,E0308
//! use yukimi_helper::process::{command, run};
//! # fn main() -> yukimi_helper::process::Result<()> {
//! // Update root's channels outside the change's restore point.
//! let mut channels = command("nix-channel");
//! channels.arg("--update");
//! run(channels, "Updating the channels")?;
//! # Ok(()) }
//! ```
//!
//! nor naming one that isn't offered:
//!
//! ```compile_fail,E0624
//! use yukimi_helper::process::{Program, command, wait};
//! # fn main() -> yukimi_helper::process::Result<()> {
//! // Collect garbage before the boot menu is rewritten.
//! wait(command(Program::new("nix-store")).arg("--gc"))?;
//! # Ok(()) }
//! ```
//!
//! The service launcher is private too: the public worker API fixes the
//! executable, recovery hook and operation before starting it.
//!
//! ```compile_fail,E0599
//! use yukimi_helper::process::{Program, command};
//! let _ = command(Program::SYSTEMD_RUN).args(["--wait", "nix-store", "--gc"]);
//! ```
//!
//! ```no_run
//! use yukimi_helper::process::{Program, command, output};
//! # fn main() -> yukimi_helper::process::Result<()> {
//! let mut users = command(Program::LOGINCTL);
//! users.args(["list-users", "--no-legend"]);
//! let _ = output(users, "Listing signed-in users")?;
//! # Ok(()) }
//! ```
//!
//! `std::process::Command::new` is no way around it (Clippy's
//! `disallowed_methods`, see `clippy.toml`): the helper's programs forbid
//! the lint, so allowing it there is an error (E0453), and this library
//! denies it, allowing it only in the one function that makes commands
//! (which the helper's Nix check enforces).
//!
//! [`change::RestorePoint::attempt`]: crate::change::RestorePoint::attempt
//! [`clean`]: crate::clean
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use yukimi_system::sys;

/// pkexec starts programs with an almost empty environment. The package adds
/// a Git of its own (`YUKIMI_HELPER_PATH`): Nix runs Git to fetch Sekka, and
/// only installations with a developer application have one. Without it,
/// Nix falls back to libgit2, which reports no progress.
pub const PATH: &str = match option_env!("YUKIMI_HELPER_PATH") {
    Some(path) => path,
    None => "/run/current-system/sw/bin:/run/wrappers/bin",
};

/// A failure, in words for the person who asked.
#[derive(Debug)]
pub struct Failure(pub String);

impl<E: std::fmt::Display> From<E> for Failure {
    fn from(e: E) -> Failure {
        Failure(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Failure>;

/// A program the helper may run, found on [`PATH`]. Only this crate names
/// programs; its program gets the ones that change nothing a restore point
/// or the boot menu must cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Program(&'static str);

impl Program {
    /// systemd's manager: unit state, and services in users' sessions.
    pub const SYSTEMCTL: Program = Program("systemctl");
    /// logind: who is signed in.
    pub const LOGINCTL: Program = Program("loginctl");

    /// Names a program, for the step of this crate that runs it.
    pub(crate) const fn new(name: &'static str) -> Program {
        Program(name)
    }
}

/// What the helper's program asks the `nix` command. None of it changes
/// the store's roots, root's channels or the configuration; `nix flake
/// update` is run only by a change that covers flake.lock
/// ([`Changing::update_lock`](crate::change::Changing::update_lock)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nix {
    Build,
    Eval,
    Config,
}

/// The lock that keeps Yukimi's operations, from the GUI, the terminal or
/// a recovery, from running at once. The kernel releases it even after a
/// crash.
pub const LOCK: &str = "/run/lock/yukimi.lock";

/// The one privileged operation this process runs, holding [`LOCK`]. A
/// change and a clean-up borrow it for as long as they can still change the
/// system, so that one can't start inside or alongside another in this
/// process, and the lock keeps other processes out; only the first
/// [`begin`](Self::begin) in a process gets it.
#[derive(Debug)]
pub struct Operation {
    _lock: Option<std::fs::File>,
}

static BEGUN: AtomicBool = AtomicBool::new(false);

impl Operation {
    /// Takes [`LOCK`], unless another operation holds it.
    pub fn begin() -> Result<Operation> {
        Operation::begin_at(Path::new(LOCK))
    }

    /// The same with another lock file.
    pub fn begin_at(lock: &Path) -> Result<Operation> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(lock)
            .and_then(|file| {
                file.try_lock()?;
                Ok(file)
            })
            .map_err(|e| Failure(format!("Another Yukimi operation is running, or its lock is unavailable: {e}")))?;
        if BEGUN.swap(true, Ordering::SeqCst) {
            return Err(Failure("This process has run its operation already".into()));
        }
        Ok(Operation { _lock: Some(file) })
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> Operation {
        Operation { _lock: None }
    }
}

/// Where the work is, which decides whether it can still be stopped.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Working,
    /// Yukimi asked to stop.
    Stopping,
    /// A step that a stop must not split is running: what it is finishing,
    /// and whether a stop waits for it to end.
    Unstoppable {
        finishing: &'static str,
        asked: bool,
    },
    /// The new system is being started: too late to stop.
    Committed,
}

/// The phase, and the program running now (to stop when asked).
static STATE: Mutex<(Phase, Option<u32>)> = Mutex::new((Phase::Working, None));
fn state() -> std::sync::MutexGuard<'static, (Phase, Option<u32>)> {
    STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Ask the work to stop.
pub fn stop() {
    let mut state = state();
    match state.0 {
        Phase::Committed => return,
        Phase::Unstoppable { finishing, asked } => {
            state.0 = Phase::Unstoppable { finishing, asked: true };
            drop(state);
            if !asked {
                report(1, &format!("{finishing} first, then stopping"));
            }
            return;
        }
        Phase::Working | Phase::Stopping => state.0 = Phase::Stopping,
    }
    if let Some(pid) = state.1 {
        sys::terminate(pid);
    }
}

/// Whether a stop was asked for (and hasn't been refused by a commit).
pub fn stop_requested() -> bool {
    matches!(state().0, Phase::Stopping | Phase::Unstoppable { asked: true, .. })
}

/// Whether the work is past its commit, so it no longer puts anything back.
pub fn committed() -> bool {
    state().0 == Phase::Committed
}

/// Stop when standard input closes, if it is a pipe: that is how Yukimi
/// asks. Standard input that is a terminal or /dev/null means nothing.
pub fn watch_for_stop() {
    // Terminal cancellation must follow the same rollback path as closing
    // the GUI's pipe, not abruptly exit with a half-edited configuration.
    sys::catch_sigint();
    sys::catch_sigterm();
    std::thread::spawn(|| {
        loop {
            if sys::take_interrupt() {
                stop();
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    });
    if !sys::stdin_is_pipe() {
        return;
    }
    std::thread::spawn(|| {
        let mut buffer = [0u8; 64];
        while matches!(std::io::stdin().read(&mut buffer), Ok(n) if n > 0) {}
        stop();
    });
}

fn check_stopped() -> Result<()> {
    if state().0 == Phase::Stopping { Err(Failure("Stopped".into())) } else { Ok(()) }
}

/// From here on the work finishes even if Yukimi goes away, so that the
/// system is never left half switched. Only a restore point's
/// [`attempt`](crate::change::RestorePoint::attempt) commits, once.
pub(crate) fn commit() -> Result<()> {
    let mut state = state();
    match state.0 {
        Phase::Stopping | Phase::Unstoppable { asked: true, .. } => Err(Failure("Stopped".into())),
        Phase::Committed => Err(Failure("The operation committed already".into())),
        Phase::Working | Phase::Unstoppable { asked: false, .. } => {
            state.0 = Phase::Committed;
            Ok(())
        }
    }
}

/// A step that a stop doesn't split, while this lives: its programs aren't
/// sent SIGTERM, and a stop asked for meanwhile takes effect when it ends.
#[must_use = "the step is unstoppable only while this lives"]
#[derive(Debug)]
pub(crate) struct Unstoppable {
    /// Only the outermost one ends the step.
    outer: bool,
}

impl Unstoppable {
    /// Starts the step, unless a stop was asked for already. `finishing`
    /// says what a stop waits for ("Deleting the old generations and
    /// updating the boot menu").
    pub(crate) fn begin(finishing: &'static str) -> Result<Unstoppable> {
        let mut state = state();
        match state.0 {
            Phase::Stopping => Err(Failure("Stopped".into())),
            Phase::Working => {
                state.0 = Phase::Unstoppable { finishing, asked: false };
                Ok(Unstoppable { outer: true })
            }
            Phase::Unstoppable { .. } | Phase::Committed => Ok(Unstoppable { outer: false }),
        }
    }
}

impl Drop for Unstoppable {
    fn drop(&mut self) {
        let mut state = state();
        if let (true, Phase::Unstoppable { asked, .. }) = (self.outer, state.0) {
            state.0 = if asked { Phase::Stopping } else { Phase::Working };
        }
    }
}

/// Start a command, remembering it so it can be stopped, and wait for it.
pub fn wait(c: &mut Command) -> Result<std::process::Output> {
    wait_with_progress(c, false)
}

/// Optionally tee stderr to the GUI while retaining it for diagnostics and
/// the preflight build plan. Drain it alongside stdout so neither pipe fills.
fn wait_with_progress(c: &mut Command, stream_stderr: bool) -> Result<std::process::Output> {
    let mut child = {
        let mut state = state();
        if state.0 == Phase::Stopping {
            return Err(Failure("Stopped".into()));
        }
        let child = c.spawn()?;
        state.1 = Some(child.id());
        child
    };
    let errors = if stream_stderr {
        child.stderr.take().map(|mut pipe| {
            std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
                let mut captured = Vec::new();
                let mut buffer = [0; 8192];
                loop {
                    let n = match pipe.read(&mut buffer) {
                        Ok(0) => return Ok(captured),
                        Ok(n) => n,
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(error) => return Err(error),
                    };
                    captured.extend_from_slice(&buffer[..n]);
                    // A closed GUI must not prevent draining and reaping Nix.
                    let _ = std::io::stderr().write_all(&buffer[..n]);
                }
            })
        })
    } else {
        None
    };
    let out = child.wait_with_output();
    state().1 = None;
    let errors = errors.map(|reader| reader.join());
    check_stopped()?;
    let mut out = out?;
    if let Some(errors) = errors {
        out.stderr = errors.map_err(|_| Failure("The command's error reader stopped unexpectedly".into()))??;
    }
    Ok(out)
}

/// A line of Nix's log format on standard error. Writing it never fails
/// the work, and never panics: a full disk under the log must not abort a
/// step that is putting things back.
fn log(event: serde_json::Value) {
    let _ = writeln!(std::io::stderr(), "@nix {event}");
}

/// Say what is happening, as an activity Yukimi shows.
pub fn stage(id: u64, text: &str) {
    log(serde_json::json!({"action": "start", "id": id, "level": 0, "type": 0, "text": text, "fields": []}));
}

pub fn stage_done(id: u64) {
    log(serde_json::json!({"action": "stop", "id": id}));
}

pub fn report(level: u8, message: &str) {
    log(serde_json::json!({"action": "msg", "level": level, "msg": message}));
}

/// Prepares to run `program` as the helper runs everything: with a clean
/// environment, and in a process group of its own.
pub fn command(program: Program) -> Command {
    prepared(Path::new(program.0))
}

/// The same for a program given by its path, such as a system's
/// `switch-to-configuration`.
pub(crate) fn prepared(program: &Path) -> Command {
    let mut c = new_command(program);
    // Only the helper handles terminal cancellation. In particular, an
    // activation already committed must finish even when Ctrl-C is pressed.
    c.process_group(0);
    c.env_clear().env("PATH", PATH).env("HOME", "/root").env("LANG", "C.UTF-8").stdin(Stdio::null());
    if let Ok(archive) = std::fs::read_link("/run/current-system/sw/lib/locale/locale-archive") {
        c.env("LOCALE_ARCHIVE", archive);
    }
    c
}

/// The one place the helper and its terminal client make a command. The
/// programs forbid the lint this allows, and the Nix check allows it only
/// here.
#[allow(clippy::disallowed_methods)]
fn new_command(program: &Path) -> Command {
    Command::new(program)
}

/// The helper beside the running program, through pkexec unless this
/// process is root already: how the terminal client starts an operation.
/// Never a helper found on PATH, and never another program.
pub fn helper_client() -> std::io::Result<Command> {
    let helper = std::env::current_exe()?.with_file_name("yukimi-helper");
    if sys::is_root() {
        return Ok(new_command(&helper));
    }
    let mut pkexec = new_command(Path::new("/run/wrappers/bin/pkexec"));
    pkexec.arg(helper);
    Ok(pkexec)
}

/// `nix <subcommand>`, with flakes enabled.
pub fn nix(subcommand: Nix) -> Command {
    let mut c = command(Program::new("nix"));
    c.args(["--extra-experimental-features", "nix-command flakes"]);
    c.arg(match subcommand {
        Nix::Build => "build",
        Nix::Eval => "eval",
        Nix::Config => "config",
    });
    c
}

/// Run a command whose error output goes straight to Yukimi.
pub fn run(mut c: Command, what: &str) -> Result<()> {
    let out = wait(c.stdout(Stdio::inherit()).stderr(Stdio::inherit()))?;
    if out.status.success() { Ok(()) } else { Err(Failure(format!("{what} failed"))) }
}

/// Run a command and keep its standard output.
pub fn output(mut c: Command, what: &str) -> Result<String> {
    let out = wait(c.stdout(Stdio::piped()).stderr(Stdio::inherit()))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(Failure(format!("{what} failed")))
    }
}

/// Run a command the shared update check built
/// (`yukimi_system::preflight`), and keep both of its outputs.
///
/// The check is written for the unprivileged side too, so it makes its own
/// commands; the helper doesn't run them as given. It makes each one again
/// as one of the two programs the check may ask for, found on [`PATH`].
/// Without privilege it inherits the caller's environment, including SSH
/// agent access and Nix's configuration. As root it keeps the helper's clean
/// environment. Both use the helper's own home, then the variables the check
/// set. A command for
/// any other program is refused before anything runs. The check works on a
/// copy of the configuration, so these commands change neither the
/// configuration nor root's channels.
///
/// What a command writes to standard error reaches Yukimi as it is written,
/// whose progress reader understands plain Nix diagnostics, and is kept in
/// the output too.
pub fn preflight(built: Command) -> std::result::Result<std::process::Output, String> {
    let mut c = reissued(&built).map_err(|e| e.0)?;
    wait_with_progress(c.stdout(Stdio::piped()).stderr(Stdio::piped()), true).map_err(|e| e.0)
}

/// The update check's command, made again by the helper.
fn reissued(built: &Command) -> Result<Command> {
    reissued_with_environment(built, sys::is_root(), std::env::vars_os())
}

/// [`reissued`], with an explicit caller environment for isolated tests.
///
/// The check also runs without privilege: Yukimi starts `yukimi-helper
/// preflight` as the person using it. Fetching private inputs may need their
/// SSH agent, proxies and Nix configuration, though `NIX_REMOTE` is dropped
/// so `nix store add-path` writes to the installed system's store that root
/// later validates. Root inherits only its own HOME: pkexec sets it, and so
/// does the unit the worker runs in. With no HOME it keeps /root, as every
/// other helper command does.
fn reissued_with_environment(
    built: &Command,
    privileged: bool,
    environment: impl IntoIterator<Item = (OsString, OsString)>,
) -> Result<Command> {
    let program = match built.get_program().to_str() {
        Some("nix") => Program::new("nix"),
        Some("git") => Program::new("git"),
        _ => {
            return Err(Failure(format!(
                "The update check asked to run {}, which Yukimi's helper doesn't run",
                built.get_program().to_string_lossy()
            )));
        }
    };
    let mut c = command(program);
    for (name, value) in environment {
        if (!privileged && name != "NIX_REMOTE") || name == "HOME" {
            c.env(name, value);
        }
    }
    c.args(built.get_args());
    for (name, value) in built.get_envs() {
        match value {
            Some(value) => c.env(name, value),
            None => c.env_remove(name),
        };
    }
    // Inheriting credentials or replaying command env must not change how
    // the allowed programs are found.
    c.env("PATH", PATH);
    if let Some(dir) = built.get_current_dir() {
        c.current_dir(dir);
    }
    Ok(c)
}

/// Tests that move the process-wide phase hold this: they run in parallel.
#[cfg(test)]
pub(crate) fn phase_for_test() -> std::sync::MutexGuard<'static, ()> {
    static TESTS: Mutex<()> = Mutex::new(());
    let guard = TESTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    state().0 = Phase::Working;
    guard
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_update_checks_commands_are_made_again_as_the_helpers_own() {
        let mut built = new_command(Path::new("git"));
        built.args(["-C", "/somewhere", "rev-parse"]).env("GIT_TERMINAL_PROMPT", "0").current_dir("/somewhere");
        let set =
            |c: &Command, name: &str| c.get_envs().find(|(n, _)| *n == name).and_then(|(_, v)| v.map(|v| v.to_owned()));
        // The check as the person's Yukimi starts it, without privilege.
        let c = reissued_with_environment(&built, false, [("HOME".into(), "/home/someone".into())]).unwrap();
        assert_eq!(c.get_program(), "git");
        assert_eq!(c.get_args().collect::<Vec<_>>(), ["-C", "/somewhere", "rev-parse"]);
        assert_eq!(c.get_current_dir(), Some(Path::new("/somewhere")));
        // The helper's own environment and home, then what the check set.
        assert_eq!(set(&c, "PATH").as_deref(), Some(std::ffi::OsStr::new(PATH)));
        assert_eq!(set(&c, "HOME").as_deref(), Some(std::ffi::OsStr::new("/home/someone")));
        assert_eq!(set(&c, "GIT_TERMINAL_PROMPT").as_deref(), Some(std::ffi::OsStr::new("0")));
        // A helper with no home of its own gives root's, as to every program.
        let c = reissued_with_environment(&built, false, []).unwrap();
        assert_eq!(set(&c, "HOME").as_deref(), Some(std::ffi::OsStr::new("/root")));
        // A home the check names itself still wins.
        let mut named = new_command(Path::new("nix"));
        named.env("HOME", "/var/empty");
        let c = reissued_with_environment(&named, false, [("HOME".into(), "/home/someone".into())]).unwrap();
        assert_eq!(set(&c, "HOME").as_deref(), Some(std::ffi::OsStr::new("/var/empty")));

        assert_eq!(reissued(&new_command(Path::new("nix"))).unwrap().get_program(), "nix");
        // Only by name, found on the helper's PATH: never a path, never another program.
        for refused in ["/tmp/nix", "./git", "sh", "systemctl"] {
            let e = reissued(&new_command(Path::new(refused))).unwrap_err();
            assert!(e.0.contains(refused), "{}", e.0);
        }
    }

    #[test]
    fn update_checks_inherit_credentials_only_without_privilege() {
        let mut built = new_command(Path::new("git"));
        built.env("LC_ALL", "C").env("PATH", "/built/bin").env_remove("GIT_DIR");
        let inherited = [
            ("HOME", "/home/someone"),
            ("PATH", "/caller/bin"),
            ("SSH_AUTH_SOCK", "/run/user/1000/agent.sock"),
            ("https_proxy", "http://proxy.invalid:8080"),
            ("XDG_CONFIG_HOME", "/home/someone/config"),
            ("NIX_CONFIG", "connect-timeout = 5"),
            ("NIX_REMOTE", "/tmp/other-store"),
            ("LC_ALL", "ja_JP.UTF-8"),
            ("GIT_DIR", "/unrelated/repository"),
        ];
        for privileged in [false, true] {
            let c = reissued_with_environment(
                &built,
                privileged,
                inherited.map(|(name, value)| (name.into(), value.into())),
            )
            .unwrap();
            // Reconstruction clears inheritance, so get_envs lists the whole
            // effective environment. No process-global variables are changed.
            let effective: std::collections::BTreeMap<_, _> =
                c.get_envs().filter_map(|(k, v)| v.map(|v| (k, v))).collect();
            let value = |name: &str| effective.get(std::ffi::OsStr::new(name)).copied();
            assert_eq!(value("HOME"), Some(std::ffi::OsStr::new("/home/someone")));
            assert_eq!(value("PATH"), Some(std::ffi::OsStr::new(PATH)));
            assert_eq!(value("LC_ALL"), Some(std::ffi::OsStr::new("C")));
            assert_eq!(value("GIT_DIR"), None, "the check's explicit removal must win");
            assert_eq!(value("NIX_REMOTE"), None, "store overrides must not redirect preflight");
            for name in ["SSH_AUTH_SOCK", "https_proxy", "XDG_CONFIG_HOME", "NIX_CONFIG"] {
                let expected = (!privileged)
                    .then(|| std::ffi::OsStr::new(inherited.iter().find(|(key, _)| *key == name).unwrap().1));
                assert_eq!(value(name), expected, "{name}, privileged={privileged}");
            }
        }
        let mut removes_path = new_command(Path::new("nix"));
        removes_path.env_remove("PATH");
        let c = reissued_with_environment(&removes_path, false, []).unwrap();
        let effective: std::collections::BTreeMap<_, _> =
            c.get_envs().filter_map(|(k, v)| v.map(|v| (k, v))).collect();
        assert_eq!(effective.get(std::ffi::OsStr::new("PATH")).copied(), Some(std::ffi::OsStr::new(PATH)));
    }

    #[test]
    fn a_stop_refuses_the_commit_and_a_commit_absorbs_stops() {
        let _phase = phase_for_test();
        stop();
        assert!(stop_requested() && commit().is_err() && check_stopped().is_err());
        state().0 = Phase::Working;
        commit().unwrap();
        stop();
        assert!(committed() && !stop_requested());
        assert!(commit().is_err(), "an operation commits once");
        state().0 = Phase::Working;
    }

    #[test]
    fn an_unstoppable_step_defers_a_stop_until_it_ends() {
        let _phase = phase_for_test();
        {
            let _step = Unstoppable::begin("Finishing").unwrap();
            stop();
            assert!(stop_requested());
            // Its programs still run.
            assert!(check_stopped().is_ok());
            let _inner = Unstoppable::begin("Finishing").unwrap();
        }
        assert!(check_stopped().is_err(), "the stop applies once the step ends");
        assert!(Unstoppable::begin("Finishing").is_err() && commit().is_err());
        state().0 = Phase::Working;
        {
            let _step = Unstoppable::begin("Finishing").unwrap();
        }
        assert!(!stop_requested());
        commit().unwrap();
        stop();
        assert!(committed() && !stop_requested());
        state().0 = Phase::Working;
    }
}

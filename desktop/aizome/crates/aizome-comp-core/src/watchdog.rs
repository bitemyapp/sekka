//! When the compositor's main loop stops, nothing in it can draw or
//! answer, so two things watch it from outside.
//!
//! - **systemd's watchdog.** Under `aizome.service` (`WatchdogSec=`), a
//!   timer on the main loop sends `WATCHDOG=1`; if the loop stalls, the
//!   timer doesn't fire and systemd kills the compositor (SIGABRT, so a
//!   core dump is kept) rather than leaving a frozen screen.
//!   `aizome-session` then starts it again. Apps lose their connection and
//!   close, which can't be helped.
//! - **A stall watcher thread.** The loop beats on every iteration. When it
//!   hasn't for [`STALL_LOG`], the thread logs that the loop is stalled;
//!   before systemd's deadline it captures where the main thread is (its
//!   backtrace, taken by a signal handler on that thread, and the kernel's
//!   `wchan` and `syscall` for it), logs it, and keeps a record in
//!   `$XDG_STATE_HOME/aizome/stall.log`. A marker beside it says a stall
//!   was in progress; if the loop comes back the marker goes, and if the
//!   compositor was killed instead, the next one finds it and the
//!   recovery overlay tells the person what happened
//!   ([`previous_stall`]).

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use tracing::{error, info, warn};

use crate::state::State;

/// A loop that hasn't come round for this long is stalled.
pub const STALL_LOG: Duration = Duration::from_secs(2);
/// Without systemd's watchdog: when to capture where it is stuck.
const CAPTURE_WITHOUT_SYSTEMD: Duration = Duration::from_secs(6);
/// A marker older than this is from another session, not a restart.
const NOTICE_WITHIN: Duration = Duration::from_secs(600);
/// How often the stall watcher checks while the main loop is healthy: half of
/// [`STALL_LOG`] so a single kernel cgroup freeze stays below the stall
/// threshold while cutting healthy wakeups 4× vs [`WATCH_TICK`].
const HEALTHY_TICK: Duration = Duration::from_secs(1);
/// How often the stall watcher checks once a stall is in progress.
const WATCH_TICK: Duration = Duration::from_millis(250);
/// Cap each tick's elapsed step at `slept + MAX_WATCH_OVERRUN` so a kernel
/// cgroup freeze across suspend/hibernate cannot jump straight to a false
/// stall or capture, while a real main-loop wedge still advances normally.
const MAX_WATCH_OVERRUN: Duration = Duration::from_millis(250);
/// Watchdog deadline while the machine prepares for and resumes from sleep.
/// `systemd-sleep` freezes `user.slice` while allocating and writing a
/// hibernation image (`hybrid-sleep` / `hibernate`), during which
/// `CLOCK_MONOTONIC` keeps advancing past the normal 30 s deadline.
const SLEEP_WATCHDOG: Duration = Duration::from_secs(15 * 60);

/// Milliseconds since `EPOCH` at the loop's last beat.
static BEAT: AtomicU64 = AtomicU64::new(0);
static EPOCH: OnceLock<Instant> = OnceLock::new();
static CAPTURED: AtomicBool = AtomicBool::new(false);
static BACKTRACE: Mutex<Option<std::backtrace::Backtrace>> = Mutex::new(None);
static CONFIGURED_DEADLINE_USEC: AtomicU64 = AtomicU64::new(0);
static SLEEPING: AtomicBool = AtomicBool::new(false);
static RESTORE_PENDING: AtomicBool = AtomicBool::new(false);

fn now_ms() -> u64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// The main loop came round.
pub fn beat() {
    BEAT.store(now_ms(), Ordering::Release);
}

/// The watchdog interval systemd asked for, if it is watching us.
fn systemd_interval() -> Option<Duration> {
    let usec: u64 = std::env::var("WATCHDOG_USEC").ok()?.parse().ok()?;
    if let Ok(pid) = std::env::var("WATCHDOG_PID")
        && pid.parse::<u32>().ok() != Some(std::process::id())
    {
        return None;
    }
    (usec > 0).then(|| Duration::from_micros(usec))
}

/// Extends systemd's watchdog across system sleep, or restores it once the
/// machine has resumed (or the shell's IPC connection closes).
pub fn prepare_for_sleep(sleeping: bool) -> Result<(), String> {
    prepare_for_sleep_with(sleeping, crate::session::sd_notify_checked)
}

fn prepare_for_sleep_with(sleeping: bool, notify: impl Fn(&str) -> std::io::Result<bool>) -> Result<(), String> {
    let configured = CONFIGURED_DEADLINE_USEC.load(Ordering::Relaxed);
    if sleeping {
        beat();
        RESTORE_PENDING.store(false, Ordering::SeqCst);
        let was_sleeping = SLEEPING.load(Ordering::SeqCst);
        if configured > 0 {
            if !was_sleeping {
                let extended = configured.max(SLEEP_WATCHDOG.as_micros() as u64);
                notify(&format!("WATCHDOG=1\nWATCHDOG_USEC={extended}"))
                    .map_err(|e| format!("failed to extend systemd watchdog: {e}"))?;
                SLEEPING.store(true, Ordering::SeqCst);
                info!(watchdog_s = extended / 1_000_000, "extended systemd watchdog for sleep");
            } else {
                notify("WATCHDOG=1").map_err(|e| format!("failed to refresh systemd watchdog: {e}"))?;
            }
        } else {
            SLEEPING.store(true, Ordering::SeqCst);
        }
        Ok(())
    } else {
        beat();
        let was_sleeping = SLEEPING.swap(false, Ordering::SeqCst);
        let pending = RESTORE_PENDING.swap(false, Ordering::SeqCst);
        if (was_sleeping || pending) && configured > 0 {
            match notify(&format!("WATCHDOG=1\nWATCHDOG_USEC={configured}")) {
                Ok(_) => {
                    info!(watchdog_s = configured / 1_000_000, "restored systemd watchdog after sleep");
                    Ok(())
                }
                Err(e) => {
                    RESTORE_PENDING.store(true, Ordering::SeqCst);
                    warn!("failed to restore systemd watchdog: {e}");
                    Err(format!("failed to restore systemd watchdog: {e}"))
                }
            }
        } else {
            Ok(())
        }
    }
}

fn on_keepalive_tick(notify: impl Fn(&str) -> std::io::Result<bool>) {
    if !SLEEPING.load(Ordering::Acquire) && RESTORE_PENDING.load(Ordering::Acquire) {
        let configured = CONFIGURED_DEADLINE_USEC.load(Ordering::Relaxed);
        if configured > 0 {
            match notify(&format!("WATCHDOG=1\nWATCHDOG_USEC={configured}")) {
                Ok(_) => {
                    RESTORE_PENDING.store(false, Ordering::SeqCst);
                    info!(watchdog_s = configured / 1_000_000, "restored systemd watchdog after sleep");
                }
                Err(e) => warn!("retrying systemd watchdog restore failed: {e}"),
            }
            return;
        }
        RESTORE_PENDING.store(false, Ordering::SeqCst);
    }
    if let Err(e) = notify("WATCHDOG=1") {
        warn!("sd_notify: {e}");
    }
}

/// Starts the keepalive timer (under systemd) and the stall watcher.
pub fn start(state: &mut State) {
    beat();
    let deadline = systemd_interval();
    CONFIGURED_DEADLINE_USEC.store(deadline.map(|d| d.as_micros() as u64).unwrap_or(0), Ordering::Relaxed);
    if let Some(interval) = deadline {
        crate::session::sd_notify("WATCHDOG=1");
        let every = interval / 3;
        info!(?interval, "systemd's watchdog is on");
        let _ = state.az.lh.insert_source(Timer::from_duration(every), move |_, _, _| {
            on_keepalive_tick(crate::session::sd_notify_checked);
            TimeoutAction::ToDuration(every)
        });
    }
    // Capture before systemd's deadline, leaving it time to finish.
    let capture_at = deadline.map(|d| d.mul_f64(0.6).max(STALL_LOG)).unwrap_or(CAPTURE_WITHOUT_SYSTEMD);
    install_handler();
    let _ = std::thread::Builder::new()
        .name("aizome-watchdog".into())
        .stack_size(512 * 1024)
        .spawn(move || watch(capture_at, deadline));
}

#[derive(Debug, Default)]
struct WatchState {
    last_beat: u64,
    quiet: Duration,
    stalled: bool,
    captured: bool,
    triggered: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct WatchActions {
    recovered: Option<(Duration, bool)>,
    stalled: Option<Duration>,
    capture: Option<Duration>,
    trigger: bool,
}

impl WatchState {
    fn new(initial_beat: u64) -> Self {
        Self { last_beat: initial_beat, ..Default::default() }
    }

    fn step(
        &mut self,
        beat: u64,
        elapsed: Duration,
        slept: Duration,
        sleeping: bool,
        capture_at: Duration,
        deadline: Option<Duration>,
    ) -> WatchActions {
        if beat != self.last_beat {
            let recovered = self.stalled.then_some((self.quiet, self.captured));
            self.last_beat = beat;
            self.quiet = Duration::ZERO;
            self.stalled = false;
            self.captured = false;
            self.triggered = false;
            return WatchActions { recovered, ..Default::default() };
        }
        let max_step = slept.saturating_add(MAX_WATCH_OVERRUN);
        // When the sleep deadline is extended, a tick far longer than its
        // requested wait means the process was frozen across suspend/hibernate:
        // skip crediting that tick so a freeze after an earlier quiet tick
        // cannot produce a false stall on thaw.
        if !(sleeping && elapsed > max_step) {
            self.quiet = self.quiet.saturating_add(elapsed.min(max_step));
        }
        let mut actions = WatchActions::default();
        if !self.stalled && self.quiet >= STALL_LOG {
            self.stalled = true;
            actions.stalled = Some(self.quiet);
        }
        if !self.captured && self.quiet >= capture_at {
            self.captured = true;
            actions.capture = Some(self.quiet);
        }
        if sleeping && !self.triggered && deadline.is_some_and(|d| self.quiet >= d) {
            actions.trigger = true;
        }
        actions
    }

    /// How long to wait before checking the beat again: while healthy, sleep
    /// up to [`HEALTHY_TICK`] until the earliest moment `quiet` could reach
    /// [`STALL_LOG`]; once stalled, check every [`WATCH_TICK`] to notice
    /// recovery and hit `capture_at` / `deadline`.
    fn next_wait(&self, capture_at: Duration, extended: bool, deadline: Option<Duration>) -> Duration {
        if !self.stalled {
            STALL_LOG.saturating_sub(self.quiet).clamp(Duration::from_millis(50), HEALTHY_TICK)
        } else if !self.captured {
            capture_at.saturating_sub(self.quiet).clamp(Duration::from_millis(50), WATCH_TICK)
        } else if extended
            && !self.triggered
            && let Some(deadline) = deadline
        {
            deadline.saturating_sub(self.quiet).clamp(Duration::from_millis(50), WATCH_TICK)
        } else {
            WATCH_TICK
        }
    }

    fn mark_triggered(&mut self) {
        self.triggered = true;
    }
}

fn watch(capture_at: Duration, deadline: Option<Duration>) {
    let mut state = WatchState::new(BEAT.load(Ordering::Acquire));
    let mut last_tick = Instant::now();
    let mut sleep_for = HEALTHY_TICK;
    loop {
        std::thread::sleep(sleep_for);
        let elapsed = last_tick.elapsed();
        last_tick = Instant::now();
        let beat = BEAT.load(Ordering::Acquire);
        // Keep the 30 s recovery trigger armed whenever systemd still has the
        // extended sleep deadline (including while a failed restore waits to retry).
        let extended = SLEEPING.load(Ordering::Acquire) || RESTORE_PENDING.load(Ordering::Acquire);
        let actions = state.step(beat, elapsed, sleep_for, extended, capture_at, deadline);
        if let Some((lasted, was_captured)) = actions.recovered {
            warn!(?lasted, "the main loop is running again");
            if was_captured {
                record(&format!("recovered after {:.1} s\n", lasted.as_secs_f64()));
                let _ = std::fs::remove_file(marker_path());
            }
        }
        if let Some(quiet) = actions.stalled {
            warn!(for_ = ?quiet, "the main loop is stalled");
        }
        if let Some(quiet) = actions.capture {
            let report = capture(quiet, deadline);
            error!("{report}");
            record(&report);
            mark();
        }
        if actions.trigger {
            error!(for_ = ?state.quiet, "the main loop stayed stalled during sleep; triggering systemd watchdog");
            match crate::session::sd_notify_checked("WATCHDOG=trigger") {
                Ok(_) => state.mark_triggered(),
                Err(e) => warn!("WATCHDOG=trigger failed; will retry on next tick: {e}"),
            }
        }
        sleep_for = state.next_wait(capture_at, extended, deadline);
    }
}

/// Where the main thread is: its backtrace (from a signal handler on it)
/// and what the kernel says it waits on.
fn capture(quiet: Duration, deadline: Option<Duration>) -> String {
    let pid = std::process::id() as i32;
    // The main thread's id is the process's.
    let tid = pid;
    let wchan = std::fs::read_to_string(format!("/proc/self/task/{tid}/wchan")).unwrap_or_default();
    let syscall = std::fs::read_to_string(format!("/proc/self/task/{tid}/syscall")).unwrap_or_default();
    let stat = std::fs::read_to_string(format!("/proc/self/task/{tid}/stat")).unwrap_or_default();
    let state = stat.rsplit(')').next().and_then(|s| s.split_whitespace().next()).unwrap_or("?").to_string();
    CAPTURED.store(false, Ordering::SeqCst);
    // Safety: tgkill to our own main thread with a signal we handle.
    unsafe {
        libc::syscall(libc::SYS_tgkill, pid, tid, signal());
    }
    let waited = Instant::now();
    while !CAPTURED.load(Ordering::SeqCst) && waited.elapsed() < Duration::from_millis(800) {
        std::thread::sleep(Duration::from_millis(10));
    }
    // Never block on BACKTRACE: if the signal handler stalled holding the
    // mutex, the watcher thread must stay alive to deliver WATCHDOG=trigger.
    let bt = BACKTRACE.try_lock().ok().and_then(|mut b| b.take());
    let trace = match bt {
        Some(bt) => format!("{bt}"),
        None => "(the main thread didn't answer the signal; it may be stuck in the kernel)\n".to_string(),
    };
    let killed = match deadline {
        Some(d) => format!("systemd stops Aizome at {:.0} s and starts it again", d.as_secs_f64()),
        None => "no watchdog is watching (not under systemd)".to_string(),
    };
    format!(
        "Aizome's main loop has been stalled for {:.1} s ({killed}).\n\
         main thread: state {state}, waiting in {}, syscall {}\n\
         backtrace:\n{trace}",
        quiet.as_secs_f64(),
        if wchan.trim().is_empty() { "?" } else { wchan.trim() },
        syscall.trim(),
    )
}

fn signal() -> libc::c_int {
    libc::SIGRTMIN() + 3
}

extern "C" fn on_signal(_: libc::c_int) {
    // On the main thread, interrupted wherever it is. Taking a backtrace
    // allocates, which isn't strictly safe here; the thread is stuck and
    // about to be killed, and the watcher only waits a moment for it.
    if let Ok(mut slot) = BACKTRACE.try_lock() {
        *slot = Some(std::backtrace::Backtrace::force_capture());
    }
    CAPTURED.store(true, Ordering::SeqCst);
}

fn install_handler() {
    // Safety: a zeroed sigaction with a handler of the right signature.
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_signal as *const () as usize;
        sa.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut sa.sa_mask);
        libc::sigaction(signal(), &sa, std::ptr::null_mut());
    }
}

fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| aizome_config::home_dir().join(".local/state"));
    base.join("aizome")
}

pub fn log_path() -> PathBuf {
    state_dir().join("stall.log")
}

fn marker_path() -> PathBuf {
    state_dir().join("stalled")
}

fn record(text: &str) {
    let _ = std::fs::create_dir_all(state_dir());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log_path()) {
        let _ = writeln!(f, "---- {} (pid {})\n{text}", stamp(SystemTime::now()), std::process::id());
    }
}

/// A stall in progress, in case it is the last thing this process does.
fn mark() {
    let _ = std::fs::create_dir_all(state_dir());
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let _ = std::fs::write(marker_path(), format!("{secs}\n"));
}

/// If the last compositor was stopped mid-stall (recently), what to tell
/// the person; the marker is used up.
pub fn previous_stall() -> Option<String> {
    let path = marker_path();
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let secs: u64 = text.trim().parse().ok()?;
    let when = UNIX_EPOCH + Duration::from_secs(secs);
    if SystemTime::now().duration_since(when).unwrap_or(Duration::MAX) > NOTICE_WITHIN {
        return None;
    }
    let log = log_path();
    let home = aizome_config::home_dir();
    let shown = match log.strip_prefix(&home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => log.display().to_string(),
    };
    Some(format!(
        "Aizome stopped responding at {} and was restarted; apps that were open had to close.\nWhat it was doing: {shown}",
        hh_mm(when),
    ))
}

fn local(t: SystemTime) -> libc::tm {
    let secs = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as libc::time_t).unwrap_or(0);
    // Safety: localtime_r writes only into `tm`.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&secs, &mut tm);
        tm
    }
}

fn hh_mm(t: SystemTime) -> String {
    let tm = local(t);
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

fn stamp(t: SystemTime) -> String {
    let tm = local(t);
    format!(
        "{}-{:02}-{:02} {:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::sync::Mutex;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    static STATE_LOCK: Mutex<()> = Mutex::new(());

    fn reset_sleep_state(configured_usec: u64) {
        super::CONFIGURED_DEADLINE_USEC.store(configured_usec, Ordering::SeqCst);
        super::SLEEPING.store(false, Ordering::SeqCst);
        super::RESTORE_PENDING.store(false, Ordering::SeqCst);
    }

    #[test]
    fn a_signal_captures_this_threads_backtrace() {
        super::install_handler();
        // Safety: raising a handled signal on this thread.
        unsafe {
            libc::raise(super::signal());
        }
        assert!(super::CAPTURED.load(Ordering::SeqCst));
        let bt = super::BACKTRACE.lock().unwrap().take().expect("a backtrace");
        assert!(format!("{bt}").contains("a_signal_captures_this_threads_backtrace"), "{bt}");
    }

    #[test]
    fn next_wait_sleeps_until_stall_threshold_when_healthy() {
        let capture = Duration::from_secs(6);
        let mut w = super::WatchState::new(0);
        assert_eq!(w.next_wait(capture, false, None), super::HEALTHY_TICK);
        w.quiet = Duration::from_millis(1000);
        assert_eq!(w.next_wait(capture, false, None), Duration::from_millis(1000));
        w.quiet = Duration::from_millis(1990);
        assert_eq!(w.next_wait(capture, false, None), Duration::from_millis(50));
        // Once stalled, check every 250 ms until capture_at, then 250 ms for recovery.
        w.stalled = true;
        w.quiet = Duration::from_secs(2);
        assert_eq!(w.next_wait(capture, false, None), Duration::from_millis(250));
        w.quiet = Duration::from_millis(5900);
        assert_eq!(w.next_wait(capture, false, None), Duration::from_millis(100));
        w.captured = true;
        w.quiet = Duration::from_secs(7);
        assert_eq!(w.next_wait(capture, false, None), Duration::from_millis(250));
    }

    #[test]
    fn sleep_extends_restores_and_retries_failed_notify() {
        let _guard = STATE_LOCK.lock().unwrap();
        reset_sleep_state(30_000_000);
        let sent = RefCell::new(Vec::<String>::new());
        let fail = Cell::new(false);
        let notify = |msg: &str| {
            if fail.get() {
                return Err(std::io::Error::other("notify failed"));
            }
            sent.borrow_mut().push(msg.to_owned());
            Ok(true)
        };

        // Resume when not sleeping is a no-op.
        super::prepare_for_sleep_with(false, notify).unwrap();
        assert!(sent.borrow().is_empty());

        // Failed extend returns an error and does not mark SLEEPING.
        fail.set(true);
        assert!(super::prepare_for_sleep_with(true, notify).is_err());
        assert!(!super::SLEEPING.load(Ordering::SeqCst));
        fail.set(false);

        // Entering sleep extends to SLEEP_WATCHDOG (15 min) and resets the ping.
        super::prepare_for_sleep_with(true, notify).unwrap();
        assert!(super::SLEEPING.load(Ordering::SeqCst));
        assert_eq!(*sent.borrow(), ["WATCHDOG=1\nWATCHDOG_USEC=900000000"]);

        // A second sleep notice while already sleeping only refreshes WATCHDOG=1.
        super::prepare_for_sleep_with(true, notify).unwrap();
        assert_eq!(*sent.borrow(), ["WATCHDOG=1\nWATCHDOG_USEC=900000000", "WATCHDOG=1"]);

        // Failed restore sets RESTORE_PENDING so the next keepalive tick retries.
        fail.set(true);
        assert!(super::prepare_for_sleep_with(false, notify).is_err());
        assert!(!super::SLEEPING.load(Ordering::SeqCst));
        assert!(super::RESTORE_PENDING.load(Ordering::SeqCst));
        fail.set(false);
        super::on_keepalive_tick(notify);
        assert!(!super::RESTORE_PENDING.load(Ordering::SeqCst));
        assert_eq!(sent.borrow().last().map(String::as_str), Some("WATCHDOG=1\nWATCHDOG_USEC=30000000"));

        // A configured deadline longer than SLEEP_WATCHDOG is never shortened.
        reset_sleep_state(1_200_000_000);
        sent.borrow_mut().clear();
        super::prepare_for_sleep_with(true, notify).unwrap();
        assert_eq!(*sent.borrow(), ["WATCHDOG=1\nWATCHDOG_USEC=1200000000"]);
        reset_sleep_state(0);
    }

    #[test]
    fn watcher_clamps_cgroup_freeze_and_still_triggers_real_sleep_wedge() {
        let capture_at = Duration::from_secs(18);
        let deadline = Some(Duration::from_secs(30));

        // Even after one healthy quiet tick (1 s), a 10-minute kernel freeze
        // while the sleep deadline is extended credits no elapsed time, so
        // thaw followed by a normal beat produces zero false stalls.
        let mut w = super::WatchState::new(10);
        let first_quiet = w.step(10, super::HEALTHY_TICK, super::HEALTHY_TICK, true, capture_at, deadline);
        assert_eq!(first_quiet, super::WatchActions::default());
        assert_eq!(w.quiet, super::HEALTHY_TICK);
        let after_freeze = w.step(10, Duration::from_secs(600), super::HEALTHY_TICK, true, capture_at, deadline);
        assert_eq!(after_freeze, super::WatchActions::default());
        assert_eq!(w.quiet, super::HEALTHY_TICK);
        let thawed = w.step(11, Duration::from_millis(250), super::HEALTHY_TICK, true, capture_at, deadline);
        assert_eq!(thawed, super::WatchActions::default());
        assert_eq!(w.quiet, Duration::ZERO);

        // A genuine main-loop wedge while SLEEPING (systemd deadline extended
        // to 15 min) still logs a stall at 2 s, captures at 18 s, and triggers
        // WATCHDOG=trigger at the configured 30 s deadline.
        let mut stalled = false;
        let mut captured = false;
        let mut triggered = false;
        for _ in 0..120 {
            let slept = w.next_wait(capture_at, true, deadline);
            let a = w.step(11, slept, slept, true, capture_at, deadline);
            stalled |= a.stalled.is_some();
            captured |= a.capture.is_some();
            triggered |= a.trigger;
        }
        assert!(stalled && captured && triggered);
    }
}

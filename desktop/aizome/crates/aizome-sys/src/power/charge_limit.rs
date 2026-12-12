//! Battery charge thresholds (`/sys/class/power_supply/<battery>/charge_control_*`).
//!
//! Reading a battery's current thresholds needs no privileges; changing them
//! runs a small root helper (`aizome-charge-limit`) through pkexec, following
//! the same pattern as [`crate::tv`].
//!
//! The helper also saves any active limit to [`STATE_PATH`] so a boot-time
//! systemd unit can reapply it on laptops whose embedded controller resets
//! thresholds across reboots.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::service::{Task, Wake};

/// Where the kernel exposes power supplies.
pub const SYSFS_ROOT: &str = "/sys/class/power_supply";
/// Where active limits are persisted so they survive reboot.
pub const STATE_PATH: &str = "/var/lib/aizome/charge-limit.toml";
/// The helper that writes sysfs and [`STATE_PATH`], run as root.
pub const HELPER: &str = "aizome-charge-limit";
/// Lowest end threshold we allow, so a user can't trap a laptop near 0%.
pub const MIN_END_THRESHOLD: u8 = 20;
/// Default end threshold when turning the limit on for the first time.
pub const DEFAULT_END_THRESHOLD: u8 = 80;
/// Gap below `end` for the automatic start threshold on laptops that support it.
pub const DEFAULT_HYSTERESIS: u8 = 5;

const END_FILE: &str = "charge_control_end_threshold";
const START_FILE: &str = "charge_control_start_threshold";
const TYPE_FILE: &str = "type";

/// One battery's charge-limit state, as read from sysfs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChargeLimit {
    /// The battery's folder name under `/sys/class/power_supply/` (e.g. `"BAT1"`).
    pub battery: String,
    /// Stop charging at this percentage (`MIN_END_THRESHOLD..=100`, or whatever
    /// the kernel currently reports).
    pub end: u8,
    /// Resume charging below this percentage, if the laptop exposes
    /// `charge_control_start_threshold`.
    pub start: Option<u8>,
}

impl ChargeLimit {
    /// Whether this battery exposes a start threshold alongside the end threshold.
    pub fn supports_start(&self) -> bool {
        self.start.is_some()
    }

    /// Whether charging is currently capped below 100%.
    pub fn is_limited(&self) -> bool {
        self.end < 100
    }
}

/// One battery's persisted limit inside [`STATE_PATH`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedThreshold {
    pub end: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<u8>,
}

/// Persisted charge limits for all configured batteries, keyed by sysfs name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedLimits {
    #[serde(default)]
    pub batteries: BTreeMap<String, SavedThreshold>,
}

impl SavedLimits {
    pub fn read() -> SavedLimits {
        SavedLimits::read_from(Path::new(STATE_PATH))
    }

    pub fn read_from(path: &Path) -> SavedLimits {
        std::fs::read_to_string(path).ok().and_then(|t| SavedLimits::parse(&t)).unwrap_or_default()
    }

    /// Parse TOML, dropping any entry whose battery name or thresholds are invalid.
    pub fn parse(text: &str) -> Option<SavedLimits> {
        let raw: SavedLimits = toml::from_str(text).ok()?;
        let batteries = raw
            .batteries
            .into_iter()
            .filter(|(name, t)| valid_battery_name(name) && check_thresholds(t.start, t.end).is_ok())
            .collect();
        Some(SavedLimits { batteries })
    }

    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }
}

/// Whether `name` is a safe single directory component under `/sys/class/power_supply/`.
pub fn valid_battery_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Validate a requested `(start, end)` pair before sending it to the kernel.
///
/// - `end` must be in `MIN_END_THRESHOLD..=100`.
/// - If `start` is `Some(s)`, `s` must be strictly less than `end`.
pub fn check_thresholds(start: Option<u8>, end: u8) -> Result<()> {
    if !(MIN_END_THRESHOLD..=100).contains(&end) {
        return Err(Error::InvalidArgument(format!("Charge limit must be between {MIN_END_THRESHOLD}% and 100%")));
    }
    if let Some(s) = start
        && s >= end
    {
        return Err(Error::InvalidArgument(format!(
            "Start threshold ({s}%) must be below the stop threshold ({end}%)"
        )));
    }
    Ok(())
}

/// Recommended start threshold for `end` on laptops that support one:
/// `0` when unlimited (`100%`), otherwise `end - DEFAULT_HYSTERESIS`.
pub fn default_start_for(end: u8) -> u8 {
    if end >= 100 { 0 } else { end.saturating_sub(DEFAULT_HYSTERESIS) }
}

fn read_u8(path: &Path) -> Option<u8> {
    std::fs::read_to_string(path).ok()?.trim().parse::<u8>().ok()
}

/// Read one battery's charge-limit state under `root` (normally [`SYSFS_ROOT`]).
/// Returns `None` if the battery doesn't expose `charge_control_end_threshold`.
pub fn read_battery(root: &Path, battery: &str) -> Option<ChargeLimit> {
    if !valid_battery_name(battery) {
        return None;
    }
    let dir = root.join(battery);
    let end = read_u8(&dir.join(END_FILE))?;
    let start = read_u8(&dir.join(START_FILE));
    Some(ChargeLimit { battery: battery.to_owned(), end, start })
}

/// Discover every battery under `root` that exposes `charge_control_end_threshold`,
/// sorted by sysfs name.
pub fn read_all_from(root: &Path) -> Vec<ChargeLimit> {
    let Ok(rd) = std::fs::read_dir(root) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
        if !valid_battery_name(&name) {
            continue;
        }
        let dir = entry.path();
        if let Ok(kind) = std::fs::read_to_string(dir.join(TYPE_FILE))
            && kind.trim() != "Battery"
        {
            continue;
        }
        if let Some(limit) = read_battery(root, &name) {
            out.push(limit);
        }
    }
    out.sort_by(|a, b| a.battery.cmp(&b.battery));
    out
}

/// Discover every battery on this system that supports charge limits.
pub fn read_all() -> Vec<ChargeLimit> {
    read_all_from(Path::new(SYSFS_ROOT))
}

/// Write `end` (and `start`, if provided and supported) to `<root>/<battery>/`.
///
/// Many kernel drivers reject writes where `start >= end` at any intermediate
/// step, so raising the limit writes `end` before `start` and lowering it
/// writes `start` before `end`.
pub fn write_battery(root: &Path, battery: &str, start: Option<u8>, end: u8) -> Result<()> {
    if !valid_battery_name(battery) {
        return Err(Error::InvalidArgument(format!("Invalid battery name: {battery}")));
    }
    check_thresholds(start, end)?;
    let dir = root.join(battery);
    let end_path = dir.join(END_FILE);
    if !end_path.exists() {
        return Err(Error::NotFound(format!("{battery} does not support battery charge limits")));
    }
    let start_path = dir.join(START_FILE);
    let has_start = start_path.exists();
    let write_start = has_start.then_some(start).flatten();
    let current_end = read_u8(&end_path).unwrap_or(100);

    if end > current_end {
        std::fs::write(&end_path, format!("{end}\n"))?;
        if let Some(s) = write_start {
            std::fs::write(&start_path, format!("{s}\n"))?;
        }
    } else {
        if let Some(s) = write_start {
            std::fs::write(&start_path, format!("{s}\n"))?;
        }
        std::fs::write(&end_path, format!("{end}\n"))?;
    }
    Ok(())
}

/// Arguments passed to `aizome-charge-limit` for a `set` operation.
pub fn helper_args(battery: &str, start: Option<u8>, end: u8) -> Vec<String> {
    let mut args = vec!["set".into(), battery.into(), end.to_string()];
    if let Some(s) = start {
        args.push("--start".into());
        args.push(s.to_string());
    }
    args
}

/// One line sent to `aizome-charge-limit session`.
pub fn session_command(battery: &str, start: Option<u8>, end: u8) -> String {
    helper_args(battery, start, end).join(" ")
}

/// Parse one reply line from `aizome-charge-limit session`.
pub fn parse_session_reply(line: &str) -> Result<()> {
    let trimmed = line.trim();
    if trimmed == "ok" {
        Ok(())
    } else if let Some(msg) = trimmed.strip_prefix("err ") {
        Err(Error::Failed(msg.trim().to_owned()))
    } else if trimmed == "err" {
        Err(Error::Failed("charge-limit helper failed".into()))
    } else {
        Err(Error::Failed(format!("unexpected helper reply: {trimmed}")))
    }
}

/// Where the helper lives: `../libexec` beside this executable in Aizome's
/// package (the path its polkit action names), or the same directory in a
/// Cargo build.
fn helper() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    [dir.join("../libexec").join(HELPER), dir.join(HELPER)]
        .into_iter()
        .find(|p| p.is_file())
        .and_then(|p| p.canonicalize().ok())
}

fn pkexec_path() -> &'static Path {
    let wrapper = Path::new("/run/wrappers/bin/pkexec");
    if wrapper.exists() { wrapper } else { Path::new("pkexec") }
}

fn map_pkexec_exit(code: Option<i32>, stderr: String) -> Error {
    match code {
        Some(126) => Error::Cancelled,
        Some(127) => Error::NotAuthorized(if stderr.is_empty() {
            "Not allowed to change the battery charge limit".into()
        } else {
            stderr
        }),
        _ => Error::Failed(if stderr.is_empty() { "charge-limit helper exited unexpectedly".into() } else { stderr }),
    }
}

struct LiveSession {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl LiveSession {
    fn spawn(helper: &Path) -> Result<LiveSession> {
        let mut child = Command::new(pkexec_path())
            .arg("--disable-internal-agent")
            .arg(helper)
            .arg("session")
            .env_remove("SHELL")
            .env("LC_ALL", "C")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| Error::Unavailable(format!("pkexec: {e}")))?;

        let stdin = child.stdin.take().ok_or_else(|| Error::Failed("missing helper stdin".into()))?;
        let stdout = child.stdout.take().ok_or_else(|| Error::Failed("missing helper stdout".into()))?;
        let mut stdout = BufReader::new(stdout);

        let mut banner = String::new();
        let n = stdout.read_line(&mut banner).map_err(|e| Error::Failed(e.to_string()))?;
        if n > 0 && banner.trim() == "ready" {
            return Ok(LiveSession { child, stdin: Some(stdin), stdout });
        }

        drop(stdin);
        let mut stderr = String::new();
        if let Some(mut err) = child.stderr.take() {
            let _ = err.read_to_string(&mut stderr);
        }
        let status = child.wait().map_err(|e| Error::Failed(e.to_string()))?;
        Err(map_pkexec_exit(status.code(), stderr.trim().to_owned()))
    }

    fn send(&mut self, line: &str) -> std::result::Result<Result<()>, ()> {
        let Some(stdin) = self.stdin.as_mut() else { return Err(()) };
        if writeln!(stdin, "{line}").is_err() || stdin.flush().is_err() {
            return Err(());
        }
        let mut reply = String::new();
        match self.stdout.read_line(&mut reply) {
            Ok(0) | Err(_) => Err(()),
            Ok(_) => Ok(parse_session_reply(&reply)),
        }
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        // Closing stdin tells `aizome-charge-limit session` to exit cleanly.
        self.stdin.take();
        let _ = self.child.wait();
    }
}

/// Keeps one `pkexec aizome-charge-limit session` alive while Settings is open
/// so adjusting the slider/stepper doesn't re-prompt for a password on every
/// change. Ends cleanly when dropped.
#[derive(Default)]
pub struct ChargeLimitSession {
    live: Mutex<Option<LiveSession>>,
}

impl ChargeLimitSession {
    pub fn new() -> Arc<ChargeLimitSession> {
        Arc::new(ChargeLimitSession::default())
    }

    /// Apply `battery`'s thresholds, starting the helper session on the first call.
    pub fn set_limit(self: &Arc<Self>, wake: &Wake, battery: &str, start: Option<u8>, end: u8) -> Task<()> {
        if !valid_battery_name(battery) {
            return Task::ready(Err(Error::InvalidArgument(format!("Invalid battery name: {battery}"))));
        }
        if let Err(e) = check_thresholds(start, end) {
            return Task::ready(Err(e));
        }
        let Some(helper) = helper() else {
            return Task::ready(Err(Error::Unavailable(format!("{HELPER} isn't installed"))));
        };
        let cmd = session_command(battery, start, end);
        let session = Arc::clone(self);
        Task::spawn("charge-limit", wake, move || {
            let mut guard = session.live.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(live) = guard.as_mut() {
                if let Ok(result) = live.send(&cmd) {
                    return result;
                }
                // Existing helper exited; fall through and start a fresh session once.
                *guard = None;
            }
            let mut live = LiveSession::spawn(&helper)?;
            let result = live.send(&cmd).unwrap_or_else(|()| Err(Error::Failed("charge-limit helper exited".into())));
            *guard = Some(live);
            result
        })
    }
}

/// Ask `aizome-charge-limit` through pkexec for a single one-shot `set`.
pub fn set_limit(wake: &Wake, battery: &str, start: Option<u8>, end: u8) -> Task<()> {
    if !valid_battery_name(battery) {
        return Task::ready(Err(Error::InvalidArgument(format!("Invalid battery name: {battery}"))));
    }
    if let Err(e) = check_thresholds(start, end) {
        return Task::ready(Err(e));
    }
    let Some(helper) = helper() else {
        return Task::ready(Err(Error::Unavailable(format!("{HELPER} isn't installed"))));
    };
    let args = helper_args(battery, start, end);
    Task::spawn("charge-limit", wake, move || {
        let out = Command::new(pkexec_path())
            .arg("--disable-internal-agent")
            .arg(helper)
            .args(&args)
            .env_remove("SHELL")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| Error::Unavailable(format!("pkexec: {e}")))?;
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        match out.status.code() {
            Some(0) => Ok(()),
            code => Err(map_pkexec_exit(code, stderr)),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_sysfs(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aizome-charge-limit-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn threshold_validation_rejects_bad_ranges_and_inverted_bounds() {
        assert!(check_thresholds(None, 80).is_ok());
        assert!(check_thresholds(None, 20).is_ok());
        assert!(check_thresholds(None, 100).is_ok());
        assert!(check_thresholds(Some(0), 100).is_ok());
        assert!(check_thresholds(Some(75), 80).is_ok());
        assert!(check_thresholds(None, 19).is_err());
        assert!(check_thresholds(None, 0).is_err());
        assert!(check_thresholds(None, 101).is_err());
        assert!(check_thresholds(Some(80), 80).is_err());
        assert!(check_thresholds(Some(85), 80).is_err());
    }

    #[test]
    fn battery_name_validation_blocks_path_traversal() {
        assert!(valid_battery_name("BAT0"));
        assert!(valid_battery_name("BAT1"));
        assert!(valid_battery_name("macsmc-battery"));
        assert!(!valid_battery_name(""));
        assert!(!valid_battery_name("."));
        assert!(!valid_battery_name(".."));
        assert!(!valid_battery_name("../BAT0"));
        assert!(!valid_battery_name("BAT0/evil"));
        assert!(!valid_battery_name(".hidden"));
    }

    #[test]
    fn default_start_leaves_hysteresis_below_end() {
        assert_eq!(default_start_for(100), 0);
        assert_eq!(default_start_for(80), 75);
        assert_eq!(default_start_for(60), 55);
        assert_eq!(default_start_for(20), 15);
    }

    #[test]
    fn discovers_only_batteries_with_end_threshold_and_handles_optional_start() {
        let root = temp_sysfs("discover");
        // Line power: ignored.
        let ac = root.join("ACAD");
        std::fs::create_dir(&ac).unwrap();
        std::fs::write(ac.join("type"), "Mains\n").unwrap();

        // Battery without threshold support: ignored.
        let unsupported = root.join("BAT0");
        std::fs::create_dir(&unsupported).unwrap();
        std::fs::write(unsupported.join("type"), "Battery\n").unwrap();

        // Battery with both start and end thresholds (like Framework / ThinkPad).
        let bat1 = root.join("BAT1");
        std::fs::create_dir(&bat1).unwrap();
        std::fs::write(bat1.join("type"), "Battery\n").unwrap();
        std::fs::write(bat1.join(START_FILE), "75\n").unwrap();
        std::fs::write(bat1.join(END_FILE), "80\n").unwrap();

        // Battery with end threshold only (like ASUS).
        let bat2 = root.join("BAT2");
        std::fs::create_dir(&bat2).unwrap();
        std::fs::write(bat2.join("type"), "Battery\n").unwrap();
        std::fs::write(bat2.join(END_FILE), "60\n").unwrap();

        let limits = read_all_from(&root);
        assert_eq!(
            limits,
            vec![
                ChargeLimit { battery: "BAT1".into(), end: 80, start: Some(75) },
                ChargeLimit { battery: "BAT2".into(), end: 60, start: None },
            ]
        );
        assert!(limits[0].supports_start() && limits[0].is_limited());
        assert!(!limits[1].supports_start() && limits[1].is_limited());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn write_battery_updates_sysfs_for_both_and_end_only_batteries() {
        let root = temp_sysfs("write");
        let bat1 = root.join("BAT1");
        std::fs::create_dir(&bat1).unwrap();
        std::fs::write(bat1.join(START_FILE), "0\n").unwrap();
        std::fs::write(bat1.join(END_FILE), "100\n").unwrap();

        // Lower from 100 to 80 with start 75.
        write_battery(&root, "BAT1", Some(75), 80).unwrap();
        assert_eq!(read_battery(&root, "BAT1"), Some(ChargeLimit { battery: "BAT1".into(), end: 80, start: Some(75) }));

        // Raise from 80 back to 100 with start 0.
        write_battery(&root, "BAT1", Some(0), 100).unwrap();
        assert_eq!(read_battery(&root, "BAT1"), Some(ChargeLimit { battery: "BAT1".into(), end: 100, start: Some(0) }));

        // End-only battery ignores start gracefully.
        let bat2 = root.join("BAT2");
        std::fs::create_dir(&bat2).unwrap();
        std::fs::write(bat2.join(END_FILE), "100\n").unwrap();
        write_battery(&root, "BAT2", Some(75), 80).unwrap();
        assert_eq!(read_battery(&root, "BAT2"), Some(ChargeLimit { battery: "BAT2".into(), end: 80, start: None }));
        assert!(!bat2.join(START_FILE).exists());

        // Missing battery returns NotFound.
        assert!(matches!(write_battery(&root, "BAT9", None, 80), Err(Error::NotFound(_))));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn saved_limits_round_trip_and_filter_bad_entries() {
        let mut saved = SavedLimits::default();
        saved.batteries.insert("BAT1".into(), SavedThreshold { end: 80, start: Some(75) });
        let text = saved.to_toml();
        assert_eq!(SavedLimits::parse(&text), Some(saved));

        let dirty =
            "[batteries.\"../evil\"]\nend = 80\n[batteries.BAT0]\nend = 150\n[batteries.BAT1]\nend = 70\nstart = 65\n";
        let parsed = SavedLimits::parse(dirty).unwrap();
        assert_eq!(parsed.batteries.len(), 1);
        assert_eq!(parsed.batteries.get("BAT1"), Some(&SavedThreshold { end: 70, start: Some(65) }));
    }

    #[test]
    fn helper_args_formats_with_and_without_start() {
        assert_eq!(helper_args("BAT1", None, 80), ["set", "BAT1", "80"]);
        assert_eq!(helper_args("BAT1", Some(75), 80), ["set", "BAT1", "80", "--start", "75"]);
        assert_eq!(session_command("BAT1", Some(75), 80), "set BAT1 80 --start 75");
        assert!(parse_session_reply("ok\n").is_ok());
        assert_eq!(parse_session_reply("err bad limit\n"), Err(Error::Failed("bad limit".into())));
        assert!(parse_session_reply("wat\n").is_err());
    }
}

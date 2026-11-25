//! `aizome-charge-limit`: battery charge thresholds, as root. Settings runs it
//! through pkexec under its own polkit action (`org.aizome.Settei.charge-limit`),
//! and systemd runs `restore` on boot / power-supply arrival:
//!
//! - `set <battery> <end> [--start <start>]`: validate the battery name and
//!   thresholds, write `/sys/class/power_supply/<battery>/charge_control_*`,
//!   and update `/var/lib/aizome/charge-limit.toml` so the limit survives
//!   reboot (removing the battery's entry when `end == 100`).
//! - `restore`: read `/var/lib/aizome/charge-limit.toml` and apply every saved
//!   battery limit whose sysfs control exists. Missing batteries are skipped so
//!   boot never fails when hardware changes.

use std::fs::File;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use aizome_sys::power::charge_limit::{self, STATE_PATH, SYSFS_ROOT, SavedLimits, SavedThreshold};

fn main() {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        fail("this runs as root, through pkexec");
    }
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open("/run/aizome-charge-limit.lock")
        .unwrap_or_else(|e| fail(&e.to_string()));
    lock.lock().unwrap_or_else(|e| fail(&e.to_string()));

    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = dispatch(&args, Path::new(SYSFS_ROOT), Path::new(STATE_PATH));
    if let Err(e) = result {
        fail(&e);
    }
}

fn fail(why: &str) -> ! {
    eprintln!("{why}");
    std::process::exit(1);
}

fn dispatch(args: &[String], sysfs_root: &Path, state_path: &Path) -> Result<(), String> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    match refs.as_slice() {
        ["set", battery, end] => {
            let end = parse_u8(end, "charge limit")?;
            set_limit(sysfs_root, state_path, battery, None, end)
        }
        ["set", battery, end, "--start", start] => {
            let end = parse_u8(end, "charge limit")?;
            let start = parse_u8(start, "start threshold")?;
            set_limit(sysfs_root, state_path, battery, Some(start), end)
        }
        ["restore"] => restore_limits(sysfs_root, state_path),
        _ => Err("usage: aizome-charge-limit set <battery> <end> [--start <start>] | restore".into()),
    }
}

fn parse_u8(raw: &str, label: &str) -> Result<u8, String> {
    raw.parse::<u8>().map_err(|_| format!("invalid {label}: {raw}"))
}

fn set_limit(sysfs_root: &Path, state_path: &Path, battery: &str, start: Option<u8>, end: u8) -> Result<(), String> {
    charge_limit::write_battery(sysfs_root, battery, start, end).map_err(|e| e.to_string())?;
    let mut saved = SavedLimits::read_from(state_path);
    if end >= 100 {
        saved.batteries.remove(battery);
    } else {
        saved.batteries.insert(battery.to_owned(), SavedThreshold { end, start });
    }
    write_state(state_path, &saved)
}

fn restore_limits(sysfs_root: &Path, state_path: &Path) -> Result<(), String> {
    let saved = SavedLimits::read_from(state_path);
    let mut errors = Vec::new();
    for (battery, threshold) in &saved.batteries {
        if charge_limit::read_battery(sysfs_root, battery).is_none() {
            continue;
        }
        if let Err(e) = charge_limit::write_battery(sysfs_root, battery, threshold.start, threshold.end) {
            errors.push(format!("{battery}: {e}"));
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
}

/// Write the persisted limits atomically, or remove the file once no battery is
/// limited so boot stays a no-op.
fn write_state(path: &Path, saved: &SavedLimits) -> Result<(), String> {
    if saved.batteries.is_empty() {
        return match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        };
    }
    let dir = path.parent().ok_or("no folder for charge-limit state")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755));
    let tmp = path.with_extension("new");
    let mut file = File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    file.write_all(saved.to_toml().as_bytes()).map_err(|e| e.to_string())?;
    file.set_permissions(std::fs::Permissions::from_mode(0o644)).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
    File::open(dir).and_then(|d| d.sync_all()).map_err(|e| format!("{}: {e}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aizome-charge-limit-bin-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn set_writes_sysfs_persists_state_and_restore_reapplies_it() {
        let dir = temp_dir("roundtrip");
        let sysfs = dir.join("sysfs");
        let bat = sysfs.join("BAT1");
        std::fs::create_dir_all(&bat).unwrap();
        std::fs::write(bat.join("charge_control_start_threshold"), "0\n").unwrap();
        std::fs::write(bat.join("charge_control_end_threshold"), "100\n").unwrap();
        let state = dir.join("state/charge-limit.toml");

        let args = |xs: &[&str]| xs.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        dispatch(&args(&["set", "BAT1", "80", "--start", "75"]), &sysfs, &state).unwrap();
        assert_eq!(std::fs::read_to_string(bat.join("charge_control_end_threshold")).unwrap(), "80\n");
        assert_eq!(std::fs::read_to_string(bat.join("charge_control_start_threshold")).unwrap(), "75\n");
        assert!(state.exists());

        // Simulate a reboot resetting sysfs back to 0/100, then restore.
        std::fs::write(bat.join("charge_control_start_threshold"), "0\n").unwrap();
        std::fs::write(bat.join("charge_control_end_threshold"), "100\n").unwrap();
        dispatch(&args(&["restore"]), &sysfs, &state).unwrap();
        assert_eq!(std::fs::read_to_string(bat.join("charge_control_end_threshold")).unwrap(), "80\n");
        assert_eq!(std::fs::read_to_string(bat.join("charge_control_start_threshold")).unwrap(), "75\n");

        // Returning to 100% clears the saved state file.
        dispatch(&args(&["set", "BAT1", "100", "--start", "0"]), &sysfs, &state).unwrap();
        assert_eq!(std::fs::read_to_string(bat.join("charge_control_end_threshold")).unwrap(), "100\n");
        assert!(!state.exists());

        // Restoring with no state file is a clean no-op.
        dispatch(&args(&["restore"]), &sysfs, &state).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bad_arguments_and_traversal_are_rejected() {
        let dir = temp_dir("reject");
        let sysfs = dir.join("sysfs");
        let state = dir.join("charge-limit.toml");
        let args = |xs: &[&str]| xs.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();

        assert!(dispatch(&args(&["set", "../BAT1", "80"]), &sysfs, &state).is_err());
        assert!(dispatch(&args(&["set", "BAT1", "150"]), &sysfs, &state).is_err());
        assert!(dispatch(&args(&["set", "BAT1", "80", "--start", "80"]), &sysfs, &state).is_err());
        assert!(dispatch(&args(&["nope"]), &sysfs, &state).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

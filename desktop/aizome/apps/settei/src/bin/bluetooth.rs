//! `aizome-bluetooth`: bluetoothd's LE privacy (`aizome_sys::bluetooth::privacy`
//! says what it is and why it's chosen as it is), as root.
//!
//! - `prepare`: what bluetoothd starts with. systemd runs it just before
//!   bluetoothd, every time (bluetooth.service's ExecStartPre), and
//!   bluetoothd reads the main.conf it writes in the system's place.
//!   Through pkexec it's refused: what it writes is what bluetoothd read.
//! - `set automatic|on|off`: the person's choice, for bluetoothd's next
//!   start. Settings runs it through pkexec under its own polkit action.
//! - `restart`: restart bluetoothd, so that it starts with what's chosen.
//!   Settings runs it likewise, when the person says to.

use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use aizome_sys::bluetooth::privacy::{self, Choice, Pairings, Running, Why};

fn main() {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        fail("this runs as root: by systemd, or through pkexec");
    }
    let through_pkexec = std::env::var_os("PKEXEC_UID").is_some();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["prepare"] if through_pkexec => Err("bluetoothd's start prepares it".into()),
        ["prepare"] => prepare(),
        ["finish"] if through_pkexec => Err("bluetoothd's stop finishes it".into()),
        ["finish"] => finish(),
        ["set", choice] => match Choice::parse(choice) {
            Some(choice) => set(choice),
            None => Err(format!("no choice called {choice}")),
        },
        ["restart"] => restart(),
        _ => Err("usage: aizome-bluetooth prepare | finish | set automatic|on|off | restart".into()),
    };
    if let Err(e) = result {
        fail(&e);
    }
}

fn fail(why: &str) -> ! {
    eprintln!("{why}");
    std::process::exit(1);
}

/// `contents` at `path`, whole, with `mode` from the start: a file of this
/// write's own beside it, renamed over the old (two writers at once each
/// rename their own).
fn write(path: &Path, contents: &str, mode: u32) -> Result<(), String> {
    let dir = path.parent().ok_or_else(|| format!("no folder for {}", path.display()))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let new = dir.join(format!(".{name}.{}.{n}.new", std::process::id()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(&new)
            .map_err(|e| format!("{}: {e}", new.display()))?;
        // One left by a crash, made with another mode.
        file.set_permissions(std::fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())?;
        file.write_all(contents.as_bytes()).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        std::fs::rename(&new, path).map_err(|e| format!("{}: {e}", path.display()))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    result
}

fn words(on: bool, why: Why) -> String {
    let why = match why {
        Why::System => "main.conf sets it",
        Why::Chosen => "chosen in Settings",
        Why::NoPairings => "nothing is paired over LE",
        Why::AllHaveKey => "every device paired over LE has the key",
        Why::EarlierPairings => "a device paired over LE may not have the key",
        Why::Unprepared => {
            return "LE privacy as main.conf says: it couldn't be read, so bluetoothd reads it as it is".into();
        }
    };
    format!("LE privacy {}: {why}", if on { "on" } else { "off" })
}

struct HelperPaths<'a> {
    main_conf: &'a Path,
    choice: &'a Path,
    storage: &'a Path,
    pairings: &'a Path,
    config: &'a Path,
    running: &'a Path,
}

impl HelperPaths<'static> {
    fn system() -> Self {
        Self {
            main_conf: Path::new(privacy::MAIN_CONF),
            choice: Path::new(privacy::CHOICE),
            storage: Path::new(privacy::STORAGE),
            pairings: Path::new(privacy::PAIRINGS),
            config: Path::new(privacy::CONFIG),
            running: Path::new(privacy::RUNNING),
        }
    }
}

fn abort_unprepared(
    paths: &HelperPaths<'_>,
    choice: Choice,
    source: String,
    before: Option<&Pairings>,
    boot_id: Option<&str>,
    reason: &str,
) -> Result<(), String> {
    // Remove any published config so bluetoothd reads the system's main.conf,
    // seal PAIRINGS so an unstarted or unprepared run can never vouch for new
    // bonds, and record Why::Unprepared in RUNNING.
    let _ = std::fs::remove_file(paths.config);
    let mut pairings = privacy::decide_with_boot(choice, "", paths.storage, before, boot_id).pairings;
    pairings.privacy = None;
    pairings.boot_id = None;
    let _ = write(paths.pairings, &pairings.to_toml(), 0o600);
    let running = Running {
        privacy: false,
        why: Why::Unprepared,
        choice,
        main_conf: source,
        main_conf_hash: None,
        unkeyed_devices: Vec::new(),
    };
    let _ = write(paths.running, &running.to_toml(), 0o644);
    Err(format!("{reason}: {}", words(false, Why::Unprepared)))
}

fn prepare() -> Result<(), String> {
    prepare_with(&HelperPaths::system(), privacy::current_boot_id().as_deref())
}

fn prepare_with(paths: &HelperPaths<'_>, boot_id: Option<&str>) -> Result<(), String> {
    let source = std::fs::canonicalize(paths.main_conf).map(|p| p.display().to_string()).unwrap_or_default();
    let choice = Choice::read_from(paths.choice);
    let before = Pairings::read_from(paths.pairings);
    let main_conf = match privacy::read_main_conf(paths.main_conf) {
        Ok(text) => text,
        Err(e) => return abort_unprepared(paths, choice, source, before.as_ref(), boot_id, &e),
    };
    if let Err(e) = privacy::parse_system_privacy(&main_conf) {
        return abort_unprepared(paths, choice, source, before.as_ref(), boot_id, &e);
    }
    let decision = privacy::decide_with_boot(choice, &main_conf, paths.storage, before.as_ref(), boot_id);
    let (on, why) = (decision.privacy, decision.why);
    let config = if why == Why::System { main_conf.clone() } else { privacy::render(&main_conf, on) };
    let running = Running {
        privacy: on,
        why,
        choice,
        main_conf: source.clone(),
        main_conf_hash: Some(privacy::content_hash(&main_conf)),
        unkeyed_devices: decision.unkeyed_devices,
    };
    // Persist the ledger and running state BEFORE publishing the bind-mounted
    // runtime main.conf so a write failure never starts bluetoothd with a mode
    // that contradicts the ledger.
    if let Err(e) = write(paths.pairings, &decision.pairings.to_toml(), 0o600) {
        return abort_unprepared(paths, choice, source, before.as_ref(), boot_id, &e);
    }
    if let Err(e) = write(paths.running, &running.to_toml(), 0o644) {
        return abort_unprepared(paths, choice, source, before.as_ref(), boot_id, &e);
    }
    // Root's alone: the system's may hold a secret (a CSIS SIRK, say).
    if let Err(e) = write(paths.config, &config, 0o600) {
        return abort_unprepared(paths, choice, source, before.as_ref(), boot_id, &e);
    }
    eprintln!("{}", words(on, why));
    Ok(())
}

fn finish() -> Result<(), String> {
    finish_with(&HelperPaths::system(), privacy::current_boot_id().as_deref())
}

fn finish_with(paths: &HelperPaths<'_>, boot_id: Option<&str>) -> Result<(), String> {
    let before = Pairings::read_from(paths.pairings);
    let running_privacy = Running::read_from(paths.running)
        .filter(|r| r.why != Why::Unprepared)
        .map(|r| r.privacy);
    if before.is_none() && running_privacy.is_none() {
        return Ok(());
    }
    let sealed = privacy::seal(paths.storage, before.as_ref(), running_privacy, boot_id);
    write(paths.pairings, &sealed.to_toml(), 0o600)
}

fn set(choice: Choice) -> Result<(), String> {
    let path = Path::new(privacy::CHOICE);
    match choice {
        Choice::Automatic => match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", path.display())),
            _ => Ok(()),
        },
        _ => {
            let dir = path.parent().ok_or("no folder for the choice")?;
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755));
            write(path, &format!("{}\n", choice.word()), 0o644)
        }
    }
}

/// systemctl, from the system's folders only (pkexec's PATH is root's,
/// but nothing here relies on it).
fn systemctl() -> Result<PathBuf, String> {
    ["/run/current-system/sw/bin", "/usr/bin", "/bin"]
        .iter()
        .map(|d| Path::new(d).join("systemctl"))
        .find(|p| p.is_file())
        .ok_or_else(|| "systemctl isn't installed".to_owned())
}

fn restart() -> Result<(), String> {
    let out = Command::new(systemctl()?)
        .args(["restart", "bluetooth.service"])
        .output()
        .map_err(|e| format!("systemctl: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if why.is_empty() { format!("restarting bluetooth.service failed ({})", out.status) } else { why })
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::write;

    #[test]
    fn writes_at_once_each_land_with_their_mode() {
        let dir = std::env::temp_dir().join(format!("aizome-bluetooth-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("main.conf");
        std::thread::scope(|s| {
            for i in 0..8 {
                let path = &path;
                s.spawn(move || {
                    for _ in 0..20 {
                        write(path, &format!("{i}\n"), 0o600).unwrap();
                    }
                });
            }
        });
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(std::fs::read_to_string(&path).unwrap().trim().parse::<u32>().is_ok());
        // Nothing left beside it.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_failure_removes_config_and_seals_positive_ledger() {
        use super::{HelperPaths, finish_with, prepare_with};
        use aizome_sys::bluetooth::privacy::{Pairings, Running, Why};

        let dir = std::env::temp_dir().join(format!("aizome-bluetooth-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let storage = dir.join("bluetooth");
        std::fs::create_dir_all(&storage).unwrap();
        let main_conf = dir.join("etc-main.conf");
        std::fs::write(&main_conf, "[General]\nControllerMode=dual\n").unwrap();
        let choice = dir.join("choice");
        let pairings = dir.join("pairings.toml");
        let running = dir.join("state.toml");
        // Seed a positive ledger from a prior managed run.
        let prior = Pairings {
            privacy: Some(true),
            boot_id: Some("boot-1".into()),
            ..Pairings::default()
        };
        std::fs::write(&pairings, prior.to_toml()).unwrap();

        // Case 1: CONFIG write fails (target is an existing directory).
        let bad_config = dir.join("bad-config");
        std::fs::create_dir_all(&bad_config).unwrap();
        let paths = HelperPaths {
            main_conf: &main_conf,
            choice: &choice,
            storage: &storage,
            pairings: &pairings,
            config: &bad_config,
            running: &running,
        };
        assert!(prepare_with(&paths, Some("boot-1")).is_err());
        assert_eq!(Running::read_from(&running).unwrap().why, Why::Unprepared);
        assert_eq!(Pairings::read_from(&pairings).unwrap().privacy, None);

        // Case 2: PAIRINGS write fails while a stale CONFIG existed beforehand.
        let good_config = dir.join("run-main.conf");
        std::fs::write(&good_config, "[General]\nPrivacy=off\n").unwrap();
        let bad_pairings = dir.join("bad-pairings-dir");
        std::fs::create_dir_all(&bad_pairings).unwrap();
        let paths2 = HelperPaths {
            main_conf: &main_conf,
            choice: &choice,
            storage: &storage,
            pairings: &bad_pairings,
            config: &good_config,
            running: &running,
        };
        assert!(prepare_with(&paths2, Some("boot-1")).is_err());
        assert!(!good_config.exists(), "stale runtime main.conf must be removed on failure");
        assert_eq!(Running::read_from(&running).unwrap().why, Why::Unprepared);

        // Case 3: Successful prepare followed by pairing and finish_with seals the ledger.
        let paths3 = HelperPaths {
            main_conf: &main_conf,
            choice: &choice,
            storage: &storage,
            pairings: &pairings,
            config: &good_config,
            running: &running,
        };
        prepare_with(&paths3, Some("boot-1")).unwrap();
        assert!(good_config.exists());
        let adapter = storage.join("A8:7E:EA:4C:19:D1");
        std::fs::create_dir_all(adapter.join("F4:4E:FD:2A:03:6F")).unwrap();
        std::fs::write(
            adapter.join("identity"),
            "[General]\nIdentityResolvingKey=00112233445566778899AABBCCDDEEFF\n",
        )
        .unwrap();
        std::fs::write(adapter.join("F4:4E:FD:2A:03:6F").join("info"), "[LongTermKey]\nKey=AABB\n").unwrap();
        finish_with(&paths3, Some("boot-1")).unwrap();
        let sealed = Pairings::read_from(&pairings).unwrap();
        assert_eq!(sealed.privacy, None);
        assert_eq!(sealed.boot_id, None);
        assert_eq!(sealed.keyed.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

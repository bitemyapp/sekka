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
use std::process::{Command, Stdio};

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
        Why::Unprepared => return "LE privacy as main.conf says: bluetoothd reads it as it is".into(),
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

/// `main_conf_hash`: main.conf's, when prepare read and understood it and
/// what failed was a write (none when it couldn't read main.conf). Settings
/// tells the two apart, and offers a restart only for an unread main.conf
/// that can be read now.
fn abort_unprepared(
    paths: &HelperPaths<'_>,
    choice: Choice,
    source: String,
    main_conf_hash: Option<String>,
    before: Option<&Pairings>,
    invocation_id: Option<&str>,
    reason: &str,
) -> Result<(), String> {
    // Remove any published config so bluetoothd reads the system's main.conf,
    // seal PAIRINGS so an unstarted or unprepared run can never vouch for new
    // bonds, and record Why::Unprepared in RUNNING.
    let mut cleanup_err = None;
    match std::fs::remove_file(paths.config) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => cleanup_err = Some(format!("removing {}: {e}", paths.config.display())),
    }
    let mut pairings = privacy::decide_for_invocation(choice, "", paths.storage, before, invocation_id).pairings;
    pairings.privacy = None;
    pairings.invocation_id = None;
    if let Err(e) = write(paths.pairings, &pairings.to_toml(), 0o600) {
        eprintln!("warning: could not seal {}: {e}", paths.pairings.display());
    }
    let running = Running {
        privacy: false,
        why: Why::Unprepared,
        choice,
        main_conf: source,
        main_conf_hash,
        invocation_id: invocation_id.map(str::to_owned),
        unkeyed_devices: None,
        unkeyed_adapters: None,
        known_devices: None,
    };
    if let Err(e) = write(paths.running, &running.to_toml(), 0o644) {
        eprintln!("warning: could not record {}: {e}", paths.running.display());
        // Don't leave an optimistic or older Running file behind if the write
        // failed (e.g. ENOSPC): unlinking still succeeds and stops Settings
        // from trusting stale state.
        let _ = std::fs::remove_file(paths.running);
    }
    match cleanup_err {
        Some(ce) => Err(format!("{reason} (cleanup failed: {ce}): {}", words(false, Why::Unprepared))),
        None => Err(format!("{reason}: {}", words(false, Why::Unprepared))),
    }
}

fn prepare() -> Result<(), String> {
    prepare_with(&HelperPaths::system(), privacy::current_invocation_id().as_deref(), &last_run)
}

/// The kept pairings, with a run that `finish` never sealed (bluetoothd's
/// stop never came: the power went, say) sealed now, by
/// [`privacy::recover`]: `last_run` says which bluetooth.service run came
/// before this one.
fn recover(
    storage: &Path,
    before: Pairings,
    invocation_id: Option<&str>,
    last_run: &dyn Fn(Option<&str>) -> Option<String>,
) -> Pairings {
    let Some(run) = before.unfinished_run().map(str::to_owned) else { return before };
    let last = last_run(invocation_id);
    if last.as_deref() == Some(run.as_str()) {
        eprintln!("bluetoothd's last run ended without its stop: devices paired during it have the key");
    } else {
        eprintln!(
            "bluetoothd's last run ended without its stop, and the journal doesn't show it was the last before this \
             one: devices paired during it count as without the key"
        );
    }
    privacy::recover(storage, before, last.as_deref())
}

fn prepare_with(
    paths: &HelperPaths<'_>,
    invocation_id: Option<&str>,
    last_run: &dyn Fn(Option<&str>) -> Option<String>,
) -> Result<(), String> {
    let source = std::fs::canonicalize(paths.main_conf).map(|p| p.display().to_string()).unwrap_or_default();
    let choice = Choice::read_from(paths.choice);
    let before = Pairings::read_from(paths.pairings).map(|b| recover(paths.storage, b, invocation_id, last_run));
    let main_conf = match privacy::read_main_conf(paths.main_conf) {
        Ok(text) => text,
        Err(e) => return abort_unprepared(paths, choice, source, None, before.as_ref(), invocation_id, &e),
    };
    if let Err(e) = privacy::parse_system_privacy(&main_conf) {
        return abort_unprepared(paths, choice, source, None, before.as_ref(), invocation_id, &e);
    }
    // Read and understood: if a write fails below, Settings knows main.conf
    // wasn't the trouble.
    let read = || Some(privacy::content_hash(&main_conf));
    let decision = privacy::decide_for_invocation(choice, &main_conf, paths.storage, before.as_ref(), invocation_id);
    let (on, why) = (decision.privacy, decision.why);
    let config = if why == Why::System { main_conf.clone() } else { privacy::render(&main_conf, on) };
    let running = Running {
        privacy: on,
        why,
        choice,
        main_conf: source.clone(),
        main_conf_hash: read(),
        invocation_id: invocation_id.map(str::to_owned),
        unkeyed_devices: decision.unkeyed_devices,
        unkeyed_adapters: decision.unkeyed_adapters,
        known_devices: decision.known_devices,
    };
    // Persist the ledger and running state BEFORE publishing the bind-mounted
    // runtime main.conf so a write failure never starts bluetoothd with a mode
    // that contradicts the ledger.
    if let Err(e) = write(paths.pairings, &decision.pairings.to_toml(), 0o600) {
        return abort_unprepared(paths, choice, source, read(), before.as_ref(), invocation_id, &e);
    }
    if let Err(e) = write(paths.running, &running.to_toml(), 0o644) {
        return abort_unprepared(paths, choice, source, read(), before.as_ref(), invocation_id, &e);
    }
    // Root's alone: the system's may hold a secret (a CSIS SIRK, say).
    if let Err(e) = write(paths.config, &config, 0o600) {
        return abort_unprepared(paths, choice, source, read(), before.as_ref(), invocation_id, &e);
    }
    eprintln!("{}", words(on, why));
    Ok(())
}

fn finish() -> Result<(), String> {
    finish_with(&HelperPaths::system(), privacy::current_invocation_id().as_deref())
}

fn finish_with(paths: &HelperPaths<'_>, invocation_id: Option<&str>) -> Result<(), String> {
    let before = Pairings::read_from(paths.pairings);
    let running = Running::read_from(paths.running);
    let running_privacy = running
        .as_ref()
        .filter(|r| r.why != Why::Unprepared && invocation_id.is_some() && r.invocation_id.as_deref() == invocation_id)
        .map(|r| r.privacy);
    if before.is_none() && running_privacy.is_none() {
        return Ok(());
    }
    let sealed = privacy::seal(paths.storage, before.as_ref(), running_privacy, invocation_id);
    // Remove the transient runtime main.conf on stop (while RuntimeDirectoryPreserve
    // keeps state.toml so Settings knows the last running privacy mode while stopped).
    let _ = std::fs::remove_file(paths.config);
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

/// systemd's `name` (systemctl, journalctl), from the system's folders only
/// (pkexec's PATH is root's, and a unit's is its own, but nothing here
/// relies on either).
fn tool(name: &str) -> Result<PathBuf, String> {
    ["/run/current-system/sw/bin", "/usr/bin", "/bin"]
        .iter()
        .map(|d| Path::new(d).join(name))
        .find(|p| p.is_file())
        .ok_or_else(|| format!("{name} isn't installed"))
}

/// The unit whose runs [`last_run`] looks through.
const UNIT: &str = "bluetooth.service";

/// The bluetooth.service run before `current`, as systemd's journal has it:
/// none when it has none (a journal kept only in memory, or rotated away).
/// Every run is in it, Aizome's or not: systemd logs starting the unit, and
/// bluetoothd its version.
fn last_run(current: Option<&str>) -> Option<String> {
    let out = Command::new(tool("journalctl").ok()?)
        .arg(format!("--unit={UNIT}"))
        .args([
            "--reverse",
            "--lines=1000",
            "--output=json",
            "--output-fields=_SYSTEMD_UNIT,_SYSTEMD_INVOCATION_ID,UNIT,INVOCATION_ID",
            "--no-pager",
            "--quiet",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    last_run_in(&String::from_utf8_lossy(&out.stdout), current)
}

/// [`last_run`] from journalctl's JSON, newest entry first: the run of the
/// newest entry that isn't `current`'s. An entry names its run as
/// bluetoothd's (`_SYSTEMD_UNIT`, `_SYSTEMD_INVOCATION_ID`) or as systemd's
/// about the unit (`UNIT`, `INVOCATION_ID`); another unit's entry that
/// `--unit` also matches (systemd-coredump's, say) names none.
fn last_run_in(newest_first: &str, current: Option<&str>) -> Option<String> {
    newest_first
        .lines()
        .filter_map(|line| {
            let entry: serde_json::Value = serde_json::from_str(line).ok()?;
            let field = |name: &str| entry.get(name).and_then(serde_json::Value::as_str);
            let run = |unit: &str, id: &str| {
                (field(unit) == Some(UNIT)).then(|| field(id)).flatten().filter(|id| !id.is_empty())
            };
            run("_SYSTEMD_UNIT", "_SYSTEMD_INVOCATION_ID").or_else(|| run("UNIT", "INVOCATION_ID")).map(str::to_owned)
        })
        .find(|run| Some(run.as_str()) != current)
}

fn restart() -> Result<(), String> {
    let out = Command::new(tool("systemctl")?)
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
        // Seed a positive ledger from a prior managed invocation.
        let prior = Pairings { privacy: Some(true), invocation_id: Some("inv-1".into()), ..Pairings::default() };
        std::fs::write(&pairings, prior.to_toml()).unwrap();

        // Case 1: CONFIG write fails because its parent cannot be created (a regular
        // file stands in for the parent directory). Verify CONFIG does not exist,
        // RUNNING records Unprepared, and PAIRINGS is sealed to privacy=None.
        let blocking_file = dir.join("not-a-dir");
        std::fs::write(&blocking_file, "").unwrap();
        let bad_config = blocking_file.join("main.conf");
        let paths = HelperPaths {
            main_conf: &main_conf,
            choice: &choice,
            storage: &storage,
            pairings: &pairings,
            config: &bad_config,
            running: &running,
        };
        assert!(prepare_with(&paths, Some("inv-2"), &no_journal).is_err());
        assert!(!bad_config.exists());
        let r = Running::read_from(&running).unwrap();
        assert_eq!(r.why, Why::Unprepared);
        // main.conf was read: what failed was a write, which Settings tells apart.
        assert!(r.main_conf_hash.is_some() && !r.main_conf_unread());
        assert_eq!(Pairings::read_from(&pairings).unwrap().privacy, None);

        // Case 2: PAIRINGS write fails while a stale CONFIG existed beforehand.
        let good_config = dir.join("run-main.conf");
        std::fs::write(&good_config, "[General]\nPrivacy=off\n").unwrap();
        let bad_pairings = blocking_file.join("pairings.toml");
        let paths2 = HelperPaths {
            main_conf: &main_conf,
            choice: &choice,
            storage: &storage,
            pairings: &bad_pairings,
            config: &good_config,
            running: &running,
        };
        assert!(prepare_with(&paths2, Some("inv-2"), &no_journal).is_err());
        assert!(!good_config.exists(), "stale runtime main.conf must be removed on failure");
        assert_eq!(Running::read_from(&running).unwrap().why, Why::Unprepared);

        // Case 3: Successful prepare followed by pairing (real 16-byte LTK + IRK)
        // and finish_with for the matching invocation seals the ledger with credit.
        let paths3 = HelperPaths {
            main_conf: &main_conf,
            choice: &choice,
            storage: &storage,
            pairings: &pairings,
            config: &good_config,
            running: &running,
        };
        prepare_with(&paths3, Some("inv-3"), &no_journal).unwrap();
        assert!(good_config.exists());
        let adapter = storage.join("A8:7E:EA:4C:19:D1");
        std::fs::create_dir_all(adapter.join("F4:4E:FD:2A:03:6F")).unwrap();
        std::fs::write(adapter.join("identity"), "[General]\nIdentityResolvingKey=00112233445566778899AABBCCDDEEFF\n")
            .unwrap();
        std::fs::write(
            adapter.join("F4:4E:FD:2A:03:6F").join("info"),
            "[LongTermKey]\nKey=AABBCCDDEEFF00112233445566778899\n",
        )
        .unwrap();
        finish_with(&paths3, Some("inv-3")).unwrap();
        let sealed = Pairings::read_from(&pairings).unwrap();
        assert_eq!(sealed.privacy, None);
        assert_eq!(sealed.invocation_id, None);
        assert_eq!(sealed.keyed.len(), 1);

        // Case 4: main.conf that isn't UTF-8: unread, so no hash, and Settings
        // may offer a restart once it can be read.
        std::fs::write(&main_conf, b"# caf\xe9\n[General]\n").unwrap();
        assert!(prepare_with(&paths3, Some("inv-4"), &no_journal).is_err());
        let r = Running::read_from(&running).unwrap();
        assert!(r.why == Why::Unprepared && r.main_conf_hash.is_none() && r.main_conf_unread());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// No journal to ask.
    fn no_journal(_: Option<&str>) -> Option<String> {
        None
    }

    #[test]
    fn a_run_that_never_stopped_is_credited_only_if_it_was_the_last() {
        use super::{HelperPaths, prepare_with};
        use aizome_sys::bluetooth::privacy::{Pairings, Running, Why};

        let dir = std::env::temp_dir().join(format!("aizome-bluetooth-unfinished-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let storage = dir.join("bluetooth");
        let adapter = storage.join("A8:7E:EA:4C:19:D1");
        std::fs::create_dir_all(adapter.join("F4:4E:FD:2A:03:6F")).unwrap();
        // inv-1 started with privacy on, BlueZ made its key, and a keyboard
        // paired; then the power went, so `finish` never sealed the record.
        std::fs::write(adapter.join("identity"), "[General]\nIdentityResolvingKey=00112233445566778899AABBCCDDEEFF\n")
            .unwrap();
        std::fs::write(
            adapter.join("F4:4E:FD:2A:03:6F").join("info"),
            "[LongTermKey]\nKey=AABBCCDDEEFF00112233445566778899\n",
        )
        .unwrap();
        let main_conf = dir.join("etc-main.conf");
        std::fs::write(&main_conf, "[General]\nControllerMode=dual\n").unwrap();
        let (choice, pairings, running, config) =
            (dir.join("choice"), dir.join("pairings.toml"), dir.join("state.toml"), dir.join("run-main.conf"));
        let paths = HelperPaths {
            main_conf: &main_conf,
            choice: &choice,
            storage: &storage,
            pairings: &pairings,
            config: &config,
            running: &running,
        };
        let unfinished = Pairings { privacy: Some(true), invocation_id: Some("inv-1".into()), ..Pairings::default() };
        let start = |last: Option<&'static str>| {
            std::fs::write(&pairings, unfinished.to_toml()).unwrap();
            prepare_with(&paths, Some("inv-2"), &move |current: Option<&str>| {
                assert_eq!(current, Some("inv-2"));
                last.map(str::to_owned)
            })
            .unwrap();
            let r = Running::read_from(&running).unwrap();
            (r.privacy, r.why)
        };
        // The journal's last run before this one is inv-1: nothing else ran.
        assert_eq!(start(Some("inv-1")), (true, Why::AllHaveKey));
        assert_eq!(Pairings::read_from(&pairings).unwrap().keyed.len(), 1);
        // Another bluetoothd ran since (one Aizome didn't prepare), or the
        // journal doesn't say: without the key.
        assert_eq!(start(Some("inv-other")), (false, Why::EarlierPairings));
        assert_eq!(start(None), (false, Why::EarlierPairings));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_last_run_is_the_newest_other_run_the_journal_names() {
        use super::last_run_in;
        let journal = [
            // This run: systemd starting it, and prepare's own line.
            r#"{"UNIT":"bluetooth.service","INVOCATION_ID":"new"}"#,
            r#"{"_SYSTEMD_UNIT":"bluetooth.service","_SYSTEMD_INVOCATION_ID":"new"}"#,
            // systemd-coredump about bluetoothd: not a run of the unit.
            r#"{"_SYSTEMD_UNIT":"systemd-coredump@0-1-0.service","_SYSTEMD_INVOCATION_ID":"dump"}"#,
            "not json",
            r#"{"_SYSTEMD_UNIT":"bluetooth.service","_SYSTEMD_INVOCATION_ID":""}"#,
            r#"{"_SYSTEMD_UNIT":"bluetooth.service","_SYSTEMD_INVOCATION_ID":"old"}"#,
            r#"{"UNIT":"bluetooth.service","INVOCATION_ID":"older"}"#,
        ]
        .join("\n");
        assert_eq!(last_run_in(&journal, Some("new")).as_deref(), Some("old"));
        // systemd's own line about the unit names a run too.
        let systemd_only = r#"{"UNIT":"bluetooth.service","INVOCATION_ID":"older"}"#;
        assert_eq!(last_run_in(systemd_only, Some("new")).as_deref(), Some("older"));
        assert_eq!(last_run_in("", Some("new")), None);
        assert_eq!(last_run_in(r#"{"UNIT":"bluetooth.service","INVOCATION_ID":"new"}"#, Some("new")), None);
    }
}

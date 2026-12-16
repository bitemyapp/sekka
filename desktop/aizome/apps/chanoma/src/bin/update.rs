// SPDX-License-Identifier: MIT OR Apache-2.0
//! `aizome-chanoma-update`: scoped system update helper for Chanoma, run as
//! root through `pkexec` under the `org.aizome.Chanoma.update-system` polkit
//! action.
//!
//! Why this exists instead of giving the TV account `sudo` or access to
//! `io.github.bitemyapp.Yukimi.change-system`:
//! - Accepts only no arguments (`update`) or `follow <branch>` for a validated
//!   maintainer branch on `bitemyapp/sekka` (no `--packages`, `--programs`,
//!   `--choose`, `--lock`, arbitrary `--follow`, `refs/pull/...`, `rollback`,
//!   `clean`, or `delete`).
//! - Verifies as root that the system configuration (`/etc/nixos` or the
//!   configured flake directory) and `/etc/yukimi/system.json` cannot be
//!   modified by an unprivileged user (and for `aizome-tv-kiosk` callers,
//!   verifies that the caller matches the root-owned
//!   `/var/lib/aizome/tv-account.toml` record and requires strictly root-owned
//!   configuration).
//! - Resolves `yukimi-helper` only from the root-owned Polkit action or
//!   `/run/current-system/sw/bin/yukimi-helper` inside `/nix/store/`.
//! - Clears the inherited environment and `exec`s `yukimi-helper` with fixed
//!   automatic-mode update arguments (`--sekka`, `--sekka --follow sekka=…`,
//!   `--update <movable inputs>`, or `--channels`, always with `--mode auto`),
//!   preserving `stdin` (pipe close cancellation before commit), `stdout`
//!   (JSON completion report), and `stderr` (`@nix` progress log).

use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use aizome_sys::tv::{self, TvAccount};
use yukimi_config::lock::FlakeLock;
use yukimi_config::{branch, edit, packages, sekka};
use yukimi_system::setup::{FACTS, Kind, Setup};

const YUKIMI_ACTION: &str = "io.github.bitemyapp.Yukimi.change-system";
const YUKIMI_POLICY: &str = "io.github.bitemyapp.Yukimi.policy";
const YUKIMI_FALLBACK: &str = "/run/current-system/sw/bin/yukimi-helper";
const ACTION_DIRS: [&str; 3] =
    ["/run/current-system/sw/share/polkit-1/actions", "/etc/polkit-1/actions", "/usr/share/polkit-1/actions"];
const SAFE_PATH: &str = "/run/current-system/sw/bin:/run/wrappers/bin";
const LOCALE_ARCHIVE_LINK: &str = "/run/current-system/sw/lib/locale/locale-archive";
const TV_KIOSK_GROUP: &str = "aizome-tv-kiosk";
const ADMIN_GROUP: &str = "wheel";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Caller {
    Root,
    Wheel { uid: u32 },
    TvKiosk { uid: u32 },
    Other { uid: u32 },
}

impl Caller {
    /// Additional UID allowed to own the configuration directory besides root
    /// (e.g., an administrator keeping their flake in their home directory).
    fn allowed_config_owner(&self) -> Option<u32> {
        match self {
            Caller::Wheel { uid } => Some(*uid),
            Caller::Root | Caller::TvKiosk { .. } | Caller::Other { .. } => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Action {
    Update,
    Follow(String),
}

/// Only plain branch names on `bitemyapp/sekka` are allowed — never full refs
/// such as `refs/pull/<n>/head`, which could reference untrusted external PRs.
fn valid_sekka_branch(name: &str) -> bool {
    branch::valid(name) && !name.starts_with("refs/")
}

fn parse_args(args: &[String]) -> Result<Action, String> {
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] | ["update"] => Ok(Action::Update),
        ["follow", target] => {
            if !valid_sekka_branch(target) {
                return Err(format!("Not a valid Sekka branch name: {target:?}"));
            }
            Ok(Action::Follow(target.to_owned()))
        }
        _ => Err("usage: aizome-chanoma-update [update | follow <branch>]".into()),
    }
}

/// Extract the `org.freedesktop.policykit.exec.path` annotation for `action`
/// from a polkit `.policy` XML document.
fn exec_path(policy: &str, action: &str) -> Option<String> {
    let start = policy.find(&format!("<action id=\"{action}\""))?;
    let body = &policy[start..];
    let body = &body[..body.find("</action>")?];
    let key = "<annotate key=\"org.freedesktop.policykit.exec.path\">";
    let value = &body[body.find(key)? + key.len()..];
    let value = value[..value.find("</annotate>")?].trim();
    let value = value.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&");
    value.starts_with('/').then_some(value)
}

/// Look up `uid`'s account name and primary GID in `/etc/passwd`.
fn passwd_entry(passwd_text: &str, uid: u32) -> Option<(String, u32)> {
    for line in passwd_text.lines() {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let _pw = fields.next()?;
        let entry_uid: u32 = fields.next()?.parse().ok()?;
        let gid: u32 = fields.next()?.parse().ok()?;
        if entry_uid == uid {
            return Some((name.to_owned(), gid));
        }
    }
    None
}

/// All group names `user` (with primary `primary_gid`) belongs to according to
/// `/etc/group`.
fn user_groups(group_text: &str, user: &str, primary_gid: u32) -> BTreeSet<String> {
    let mut groups = BTreeSet::new();
    for line in group_text.lines() {
        let mut fields = line.split(':');
        let Some(name) = fields.next() else { continue };
        let Some(_pw) = fields.next() else { continue };
        let Some(gid) = fields.next().and_then(|g| g.parse::<u32>().ok()) else { continue };
        let members = fields.next().unwrap_or("");
        if gid == primary_gid || members.split(',').any(|m| m == user) {
            groups.insert(name.to_owned());
        }
    }
    groups
}

/// Check a single path metadata entry for ownership and writability.
///
/// Symlinks on Linux always report mode `0777`; for those only ownership is
/// checked here (the canonical target's own permissions are checked separately).
/// `/nix/store` on NixOS is intentionally `1775 root:nixbld` (sticky bit set,
/// not world-writable).
fn check_meta(path: &Path, meta: &std::fs::Metadata, root_uid: u32, allow_owner: Option<u32>) -> Result<(), String> {
    let uid = meta.uid();
    let mode = meta.mode();
    let is_symlink = meta.file_type().is_symlink();
    if uid == root_uid {
        if is_symlink {
            return Ok(());
        }
        if path == Path::new("/nix/store") && (mode & 0o002 == 0) && (mode & 0o1000 != 0) {
            return Ok(());
        }
        if mode & 0o022 != 0 {
            return Err(format!(
                "{} is writable by non-root users (mode {:o}), so Chanoma will not run a system update from it",
                path.display(),
                mode & 0o7777
            ));
        }
        Ok(())
    } else if allow_owner == Some(uid) {
        if is_symlink {
            return Ok(());
        }
        if mode & 0o002 != 0 {
            return Err(format!(
                "{} is world-writable (mode {:o}), so Chanoma will not run a system update from it",
                path.display(),
                mode & 0o7777
            ));
        }
        Ok(())
    } else {
        Err(format!(
            "{} is owned by uid {uid} rather than root, so Chanoma cannot update this configuration from this account",
            path.display()
        ))
    }
}

/// Verify that `path` and every ancestor (down to `stop_at`, or `/` if `None`),
/// both as written and after canonicalization, satisfy ownership and
/// non-writability rules.
fn verify_path_tree(
    path: &Path,
    root_uid: u32,
    allow_owner: Option<u32>,
    forbid_symlink: bool,
    stop_at: Option<&Path>,
) -> Result<PathBuf, String> {
    let lmeta = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if forbid_symlink && lmeta.file_type().is_symlink() {
        return Err(format!("{} must not be a symbolic link", path.display()));
    }
    check_meta(path, &lmeta, root_uid, allow_owner)?;
    check_ancestors(path, root_uid, allow_owner, stop_at)?;
    let canonical = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let cmeta = std::fs::symlink_metadata(&canonical).map_err(|e| format!("{}: {e}", canonical.display()))?;
    check_meta(&canonical, &cmeta, root_uid, allow_owner)?;
    check_ancestors(&canonical, root_uid, allow_owner, stop_at)?;
    Ok(canonical)
}

fn check_ancestors(path: &Path, root_uid: u32, allow_owner: Option<u32>, stop_at: Option<&Path>) -> Result<(), String> {
    let mut current = path.parent();
    while let Some(dir) = current {
        if dir.as_os_str().is_empty() {
            break;
        }
        let lmeta = std::fs::symlink_metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        check_meta(dir, &lmeta, root_uid, allow_owner)?;
        if lmeta.file_type().is_symlink() {
            let meta = std::fs::metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            check_meta(dir, &meta, root_uid, allow_owner)?;
        }
        if stop_at.is_some_and(|bound| dir == bound) {
            break;
        }
        current = dir.parent();
    }
    Ok(())
}

/// Verify the caller UID (from `PKEXEC_UID`, or `0` when run directly as root)
/// against `/etc/passwd`, `/etc/group`, and for `aizome-tv-kiosk` callers,
/// against the root-owned `/var/lib/aizome/tv-account.toml` record.
fn verify_caller(
    uid: u32,
    passwd_path: &Path,
    group_path: &Path,
    tv_record_path: &Path,
    root_uid: u32,
    stop_at: Option<&Path>,
) -> Result<Caller, String> {
    if uid == 0 {
        return Ok(Caller::Root);
    }
    let passwd = std::fs::read_to_string(passwd_path).map_err(|e| format!("{}: {e}", passwd_path.display()))?;
    let (user, primary_gid) =
        passwd_entry(&passwd, uid).ok_or_else(|| format!("Caller uid {uid} has no account entry"))?;
    let group_text = std::fs::read_to_string(group_path).map_err(|e| format!("{}: {e}", group_path.display()))?;
    let groups = user_groups(&group_text, &user, primary_gid);
    if groups.contains(ADMIN_GROUP) {
        return Ok(Caller::Wheel { uid });
    }
    if groups.contains(TV_KIOSK_GROUP) {
        verify_path_tree(tv_record_path, root_uid, None, true, stop_at)?;
        let record = TvAccount::read_from(tv_record_path)
            .ok_or_else(|| format!("{} is missing or invalid", tv_record_path.display()))?;
        if record.user != user {
            return Err(format!(
                "Account {user} is in {TV_KIOSK_GROUP} but does not match the recorded TV account ({})",
                record.user
            ));
        }
        return Ok(Caller::TvKiosk { uid });
    }
    Ok(Caller::Other { uid })
}

fn caller_from_env() -> Result<Caller, String> {
    // SAFETY: getuid has no preconditions.
    let real_uid = unsafe { libc::getuid() };
    let uid = match std::env::var("PKEXEC_UID") {
        Ok(value) => value.parse::<u32>().map_err(|_| format!("Invalid PKEXEC_UID: {value:?}"))?,
        Err(std::env::VarError::NotPresent) if real_uid == 0 => 0,
        Err(std::env::VarError::NotPresent) => {
            return Err("This helper must be started through pkexec (or directly as root)".into());
        }
        Err(_) => return Err("PKEXEC_UID is not valid UTF-8".into()),
    };
    verify_caller(uid, Path::new("/etc/passwd"), Path::new("/etc/group"), Path::new(tv::PATH), 0, None)
}

/// Verify `/etc/yukimi/system.json` (when present) and the detected NixOS
/// configuration directory and key files before passing them to `yukimi-helper`.
fn verify_configuration(
    setup: &Setup,
    facts_path: &Path,
    caller: &Caller,
    root_uid: u32,
    stop_at: Option<&Path>,
) -> Result<(), String> {
    // `/etc/yukimi/system.json` determines `facts.configuration`; it must
    // always be root-owned and never writable by non-root users.
    if facts_path.symlink_metadata().is_ok() {
        verify_path_tree(facts_path, root_uid, None, false, stop_at)?;
    }
    let allow_owner = caller.allowed_config_owner();
    let dir = verify_path_tree(&setup.dir, root_uid, allow_owner, false, stop_at)?;
    if !dir.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    for name in ["flake.nix", "flake.lock", "configuration.nix"] {
        let candidate = setup.dir.join(name);
        if candidate.symlink_metadata().is_ok() {
            verify_path_tree(&candidate, root_uid, allow_owner, false, stop_at)?;
        }
    }
    if let Some(main) = &setup.main
        && main.symlink_metadata().is_ok()
    {
        verify_path_tree(main, root_uid, allow_owner, false, stop_at)?;
    }
    Ok(())
}

/// Compute the fixed `yukimi-helper` arguments solely from root's inspection
/// of the verified system configuration.
fn plan_helper_args(setup: &Setup, action: &Action) -> Result<Vec<String>, String> {
    match (setup.kind, action) {
        (Kind::Channels, Action::Update) => {
            Ok(vec!["change".into(), "--channels".into(), "--mode".into(), "auto".into()])
        }
        (Kind::Channels, Action::Follow(_)) => {
            Err("Switching Sekka branches is only supported on a Sekka flake installation".into())
        }
        (Kind::Flake, Action::Follow(target)) => {
            if !valid_sekka_branch(target) {
                return Err(format!("Not a valid Sekka branch name: {target:?}"));
            }
            let flake_path = setup.dir.join("flake.nix");
            let flake_text =
                std::fs::read_to_string(&flake_path).map_err(|e| format!("Reading {}: {e}", flake_path.display()))?;
            if !sekka::supported(&flake_text) {
                return Err("Switching update branches from Chanoma is only supported on Sekka flakes".into());
            }
            // Verify the prepared Sekka URL can safely switch to `target` without changing the repository.
            let prepared = sekka::prepare(&flake_text)?;
            let url = edit::string_value(&prepared, &["inputs", "sekka", "url"])
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "flake.nix has no inputs.sekka.url to switch".to_owned())?;
            if branch::for_input("sekka", &url, target).is_none() {
                return Err(format!("inputs.sekka.url ({url}) cannot follow branch {target:?}"));
            }
            Ok(vec![
                "change".into(),
                "--sekka".into(),
                "--follow".into(),
                format!("sekka={target}"),
                "--mode".into(),
                "auto".into(),
            ])
        }
        (Kind::Flake, Action::Update) => {
            let flake_path = setup.dir.join("flake.nix");
            let flake_text =
                std::fs::read_to_string(&flake_path).map_err(|e| format!("Reading {}: {e}", flake_path.display()))?;
            if sekka::supported(&flake_text) {
                return Ok(vec!["change".into(), "--sekka".into(), "--mode".into(), "auto".into()]);
            }
            let lock_path = setup.dir.join("flake.lock");
            let lock_text =
                std::fs::read_to_string(&lock_path).map_err(|e| format!("Reading {}: {e}", lock_path.display()))?;
            let lock = FlakeLock::parse(&lock_text).map_err(|e| format!("Parsing {}: {e}", lock_path.display()))?;
            let mut inputs: Vec<String> = lock
                .inputs()
                .into_iter()
                .filter(|input| input.follows.is_none() && input.locked.is_some())
                .map(|input| input.name)
                .collect();
            inputs.sort();
            inputs.dedup();
            if inputs.is_empty() {
                return Err("This flake has no updatable inputs in flake.lock".into());
            }
            if let Some(bad) = inputs.iter().find(|name| !packages::valid_attribute(name)) {
                return Err(format!("Refusing to update unexpected flake input name {bad:?}"));
            }
            Ok(vec!["change".into(), "--update".into(), inputs.join(","), "--mode".into(), "auto".into()])
        }
    }
}

/// Resolve `yukimi-helper` from root-owned system locations only, never from
/// the caller's `PATH`.
fn find_trusted_yukimi_helper(
    action_dirs: &[&Path],
    fallback: &Path,
    root_uid: u32,
    require_store: bool,
    stop_at: Option<&Path>,
) -> Result<PathBuf, String> {
    let mut candidate = None;
    for dir in action_dirs {
        let policy_path = dir.join(YUKIMI_POLICY);
        if policy_path.symlink_metadata().is_err() {
            continue;
        }
        verify_path_tree(&policy_path, root_uid, None, false, stop_at)?;
        let Ok(text) = std::fs::read_to_string(&policy_path) else { continue };
        if let Some(path) = exec_path(&text, YUKIMI_ACTION).map(PathBuf::from)
            && path.is_file()
        {
            candidate = Some(path);
            break;
        }
    }
    let path = match candidate {
        Some(path) => path,
        None => {
            if fallback.symlink_metadata().is_err() {
                return Err(
                    "Yukimi's helper isn't installed, so Chanoma cannot update this system (enable programs.yukimi.enable)."
                        .into(),
                );
            }
            fallback.to_path_buf()
        }
    };
    let canonical = verify_path_tree(&path, root_uid, None, false, stop_at)?;
    if !canonical.is_file() {
        return Err(format!("{} is not a regular file", canonical.display()));
    }
    if require_store && !canonical.starts_with("/nix/store/") {
        return Err(format!("Refusing to execute yukimi-helper outside /nix/store: {}", canonical.display()));
    }
    Ok(canonical)
}

fn run() -> Result<(), String> {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return Err("aizome-chanoma-update runs as root, through pkexec".into());
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let action = parse_args(&args)?;
    let caller = caller_from_env()?;
    let setup = Setup::detect();
    verify_configuration(&setup, Path::new(FACTS), &caller, 0, None)?;
    let helper_args = plan_helper_args(&setup, &action)?;
    let dirs = ACTION_DIRS.map(Path::new);
    let helper = find_trusted_yukimi_helper(&dirs, Path::new(YUKIMI_FALLBACK), 0, true, None)?;

    let mut command = Command::new(&helper);
    command.args(&helper_args).env_clear().env("PATH", SAFE_PATH).env("HOME", "/root").env("LANG", "C.UTF-8");
    if let Ok(archive) = std::fs::canonicalize(LOCALE_ARCHIVE_LINK)
        && archive.starts_with("/nix/store/")
    {
        command.env("LOCALE_ARCHIVE", archive);
    }
    let error = command.exec();
    Err(format!("Failed to execute {}: {error}", helper.display()))
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct Sandbox {
        root: PathBuf,
    }

    impl Sandbox {
        fn new(label: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "chanoma-update-helper-{}-{}-{label}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self { root }
        }

        fn write(&self, rel: &str, text: &str, mode: u32) -> PathBuf {
            let p = self.root.join(rel);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
                let mut cur = Some(parent);
                while let Some(d) = cur {
                    std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755)).unwrap();
                    if d == self.root {
                        break;
                    }
                    cur = d.parent();
                }
            }
            std::fs::write(&p, text).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
            p
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn current_uid() -> u32 {
        // SAFETY: geteuid has no preconditions.
        unsafe { libc::geteuid() }
    }

    #[test]
    fn rejects_untrusted_arguments() {
        assert_eq!(parse_args(&[]).unwrap(), Action::Update);
        assert_eq!(parse_args(&["update".into()]).unwrap(), Action::Update);
        assert_eq!(parse_args(&["follow".into(), "nightly".into()]).unwrap(), Action::Follow("nightly".into()));
        assert_eq!(
            parse_args(&["follow".into(), "chanoma-system-updates".into()]).unwrap(),
            Action::Follow("chanoma-system-updates".into())
        );
        assert_eq!(
            parse_args(&["follow".into(), "feature/test-1".into()]).unwrap(),
            Action::Follow("feature/test-1".into())
        );
        for bad in [
            vec!["--packages", "htop"],
            vec!["change", "--sekka"],
            vec!["update", "--mode", "switch"],
            vec!["--follow", "sekka=main"],
            vec!["follow"],
            vec!["follow", ""],
            vec!["follow", "-main"],
            vec!["follow", "refs/pull/123/head"],
            vec!["follow", "refs/heads/main"],
            vec!["follow", "a..b"],
            vec!["follow", "sekka=main"],
            vec!["follow", "main", "extra"],
            vec!["--choose", "calamares.autoLogin=tv"],
            vec!["--lock", "/tmp/evil.lock"],
            vec!["rollback", "1"],
            vec!["clean"],
        ] {
            let bad: Vec<String> = bad.into_iter().map(str::to_owned).collect();
            assert!(parse_args(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn verifies_caller_identity_and_tv_record() {
        let sb = Sandbox::new("caller");
        let uid = current_uid();
        let passwd = sb.write(
            "etc/passwd",
            "root:x:0:0:root:/root:/bin/sh\n\
             alice:x:1000:100:Alice:/home/alice:/bin/sh\n\
             tv:x:1001:1001:TV:/home/tv:/sbin/nologin\n\
             impostor:x:1002:1002:Impostor:/home/impostor:/bin/sh\n\
             bob:x:1003:100:Bob:/home/bob:/bin/sh\n",
            0o644,
        );
        let group = sb.write(
            "etc/group",
            "wheel:x:1:alice\n\
             aizome-tv-kiosk:x:999:tv,impostor\n",
            0o644,
        );
        let record = sb.write("var/lib/aizome/tv-account.toml", "user = \"tv\"\nauth = \"none\"\n", 0o644);

        assert_eq!(verify_caller(0, &passwd, &group, &record, uid, Some(&sb.root)).unwrap(), Caller::Root);
        assert_eq!(
            verify_caller(1000, &passwd, &group, &record, uid, Some(&sb.root)).unwrap(),
            Caller::Wheel { uid: 1000 }
        );
        assert_eq!(
            verify_caller(1001, &passwd, &group, &record, uid, Some(&sb.root)).unwrap(),
            Caller::TvKiosk { uid: 1001 }
        );
        assert_eq!(
            verify_caller(1003, &passwd, &group, &record, uid, Some(&sb.root)).unwrap(),
            Caller::Other { uid: 1003 }
        );
        // Another account in aizome-tv-kiosk not matching tv-account.toml is refused.
        assert!(verify_caller(1002, &passwd, &group, &record, uid, Some(&sb.root)).is_err());
        // Group-writable tv-account.toml is refused.
        std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o664)).unwrap();
        assert!(verify_caller(1001, &passwd, &group, &record, uid, Some(&sb.root)).is_err());
        // Symlinked tv-account.toml is refused.
        let target = sb.write("var/lib/aizome/real.toml", "user = \"tv\"\nauth = \"none\"\n", 0o644);
        std::fs::remove_file(&record).unwrap();
        std::os::unix::fs::symlink(&target, &record).unwrap();
        assert!(verify_caller(1001, &passwd, &group, &record, uid, Some(&sb.root)).is_err());
    }

    #[test]
    fn enforces_configuration_ownership_and_non_writability() {
        let sb = Sandbox::new("config");
        let uid = current_uid();
        let facts = sb.write("etc/yukimi/system.json", "{}", 0o644);
        sb.write("etc/nixos/flake.nix", "{ inputs.sekka.url = \"github:bitemyapp/sekka\"; }", 0o644);
        sb.write("etc/nixos/flake.lock", "{\"nodes\":{\"root\":{}},\"root\":\"root\",\"version\":7}", 0o644);
        let setup = Setup::detect_in(&sb.root.join("etc/nixos"), Default::default(), "htpc");

        // Root-owned 0755/0644 config passes for TV kiosk caller.
        assert!(verify_configuration(&setup, &facts, &Caller::TvKiosk { uid: 1001 }, uid, Some(&sb.root)).is_ok());

        // Group-writable flake.nix is refused for TV kiosk caller.
        let flake = sb.root.join("etc/nixos/flake.nix");
        std::fs::set_permissions(&flake, std::fs::Permissions::from_mode(0o664)).unwrap();
        assert!(verify_configuration(&setup, &facts, &Caller::TvKiosk { uid: 1001 }, uid, Some(&sb.root)).is_err());
        std::fs::set_permissions(&flake, std::fs::Permissions::from_mode(0o644)).unwrap();

        // World-writable parent directory is refused.
        std::fs::set_permissions(sb.root.join("etc/nixos"), std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(verify_configuration(&setup, &facts, &Caller::TvKiosk { uid: 1001 }, uid, Some(&sb.root)).is_err());
        std::fs::set_permissions(sb.root.join("etc/nixos"), std::fs::Permissions::from_mode(0o755)).unwrap();

        // Non-root-owned config directory is refused for TV kiosk caller,
        // but accepted when owned by a wheel caller (and not world-writable).
        let fake_root = uid.wrapping_add(1);
        assert!(
            verify_configuration(&setup, &facts, &Caller::TvKiosk { uid: 1001 }, fake_root, Some(&sb.root)).is_err()
        );
        // With facts absent (root-only check wouldn't trip on facts), wheel caller owning config passes.
        let missing_facts = sb.root.join("etc/yukimi/missing.json");
        assert!(
            verify_configuration(&setup, &missing_facts, &Caller::Wheel { uid }, fake_root, Some(&sb.root)).is_ok()
        );
        // World-writable config is still refused even for wheel owner.
        std::fs::set_permissions(&flake, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(
            verify_configuration(&setup, &missing_facts, &Caller::Wheel { uid }, fake_root, Some(&sb.root)).is_err()
        );
    }

    #[test]
    fn plans_fixed_update_args_for_sekka_flake_and_channels() {
        let sb = Sandbox::new("plan");
        // Channels setup -> --channels; follow rejected.
        sb.write("channels/configuration.nix", "{ imports = [ ./hardware-configuration.nix ]; }", 0o644);
        let channels_setup = Setup::detect_in(&sb.root.join("channels"), Default::default(), "htpc");
        assert_eq!(
            plan_helper_args(&channels_setup, &Action::Update).unwrap(),
            ["change", "--channels", "--mode", "auto"]
        );
        assert!(plan_helper_args(&channels_setup, &Action::Follow("main".into())).is_err());

        // Sekka flake -> --sekka, and follow switches only the sekka input.
        sb.write(
            "sekka/flake.nix",
            r#"{
  inputs = {
    sekka.url = "git+https://github.com/bitemyapp/sekka?ref=nightly&shallow=1";
    nixpkgs.follows = "sekka/nixpkgs";
  };
  outputs = { self, nixpkgs, sekka, ... }: { };
}"#,
            0o644,
        );
        let sekka_setup = Setup::detect_in(&sb.root.join("sekka"), Default::default(), "htpc");
        assert_eq!(plan_helper_args(&sekka_setup, &Action::Update).unwrap(), ["change", "--sekka", "--mode", "auto"]);
        assert_eq!(
            plan_helper_args(&sekka_setup, &Action::Follow("main".into())).unwrap(),
            ["change", "--sekka", "--follow", "sekka=main", "--mode", "auto"]
        );
        assert_eq!(
            plan_helper_args(&sekka_setup, &Action::Follow("chanoma-system-updates".into())).unwrap(),
            ["change", "--sekka", "--follow", "sekka=chanoma-system-updates", "--mode", "auto"]
        );
        assert!(plan_helper_args(&sekka_setup, &Action::Follow("refs/pull/1/head".into())).is_err());

        // Generic flake -> --update <movable root inputs>; follow rejected.
        sb.write(
            "flake/flake.nix",
            "{ inputs.nixpkgs.url = \"github:NixOS/nixpkgs/nixos-unstable\"; outputs = _: {}; }",
            0o644,
        );
        sb.write(
            "flake/flake.lock",
            r#"{
  "nodes": {
    "aizome": {
      "locked": { "owner": "bitemyapp", "repo": "aizome", "rev": "aaaa", "type": "github" },
      "original": { "owner": "bitemyapp", "repo": "aizome", "type": "github" }
    },
    "nixpkgs": {
      "locked": { "owner": "NixOS", "repo": "nixpkgs", "rev": "bbbb", "type": "github" },
      "original": { "owner": "NixOS", "repo": "nixpkgs", "type": "github" }
    },
    "root": {
      "inputs": {
        "aizome": "aizome",
        "nixpkgs": "nixpkgs",
        "linked": ["nixpkgs"]
      }
    }
  },
  "root": "root",
  "version": 7
}"#,
            0o644,
        );
        let generic_setup = Setup::detect_in(&sb.root.join("flake"), Default::default(), "htpc");
        assert_eq!(
            plan_helper_args(&generic_setup, &Action::Update).unwrap(),
            ["change", "--update", "aizome,nixpkgs", "--mode", "auto"]
        );
        assert!(plan_helper_args(&generic_setup, &Action::Follow("main".into())).is_err());
    }

    #[test]
    fn resolves_yukimi_helper_only_from_trusted_locations() {
        let sb = Sandbox::new("helper");
        let uid = current_uid();
        let helper = sb.write("store/yukimi-helper", "#!/bin/sh\n", 0o755);
        let actions = sb.root.join("actions");
        std::fs::create_dir_all(&actions).unwrap();
        std::fs::set_permissions(&actions, std::fs::Permissions::from_mode(0o755)).unwrap();
        let fallback = sb.root.join("sw/bin/yukimi-helper");
        std::fs::create_dir_all(fallback.parent().unwrap()).unwrap();
        std::fs::set_permissions(sb.root.join("sw"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(sb.root.join("sw/bin"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&helper, &fallback).unwrap();

        // Fallback works when policy is absent (store requirement disabled for temp sandbox).
        assert_eq!(
            find_trusted_yukimi_helper(&[actions.as_path()], &fallback, uid, false, Some(&sb.root)).unwrap(),
            helper.canonicalize().unwrap()
        );
        // Requiring /nix/store rejects paths outside /nix/store.
        assert!(find_trusted_yukimi_helper(&[actions.as_path()], &fallback, uid, true, Some(&sb.root)).is_err());

        // Policy exec.path takes precedence.
        let helper2 = sb.write("store/yukimi-helper-2", "#!/bin/sh\n", 0o755);
        let policy = sb.write(
            "actions/io.github.bitemyapp.Yukimi.policy",
            &format!(
                r#"<policyconfig>
  <action id="io.github.bitemyapp.Yukimi.change-system">
    <annotate key="org.freedesktop.policykit.exec.path">{}</annotate>
  </action>
</policyconfig>"#,
                helper2.display()
            ),
            0o644,
        );
        assert_eq!(
            find_trusted_yukimi_helper(&[actions.as_path()], &fallback, uid, false, Some(&sb.root)).unwrap(),
            helper2.canonicalize().unwrap()
        );
        // Group-writable policy file is rejected.
        std::fs::set_permissions(&policy, std::fs::Permissions::from_mode(0o664)).unwrap();
        assert!(find_trusted_yukimi_helper(&[actions.as_path()], &fallback, uid, false, Some(&sb.root)).is_err());
        // Group-writable helper binary is rejected.
        std::fs::set_permissions(&policy, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::set_permissions(&helper2, std::fs::Permissions::from_mode(0o775)).unwrap();
        assert!(find_trusted_yukimi_helper(&[actions.as_path()], &fallback, uid, false, Some(&sb.root)).is_err());
    }
}

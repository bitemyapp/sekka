// SPDX-License-Identifier: GPL-3.0-or-later

use super::absolute;
use anyhow::{Context, Result, ensure};
use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

// addGeneration renders a profile and its immediate specialisations together.
// Keep the exact running payload for verification even when it is a child.
fn includes(parent: &Path, active: &Path) -> Result<bool> {
    if parent == active {
        return Ok(true);
    }
    let children = match fs::read_dir(parent.join("specialisation")) {
        Ok(children) => children,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    for child in children {
        if child?.path().canonicalize()? == active {
            return Ok(true);
        }
    }
    Ok(false)
}

// The pinned renderer lists generations newest first. A proposed upgrade
// may add a generation between plan and activation. Links are intentionally
// absent from the disk expectation so a cleanup may remove older entries.
fn retained(
    links: &[(u64, PathBuf)],
    active: &Path,
    top: &Path,
    limit: usize,
    setting: bool,
) -> Result<bool> {
    // The default entry's children are independent of the submenu limit.
    if includes(top, active)? {
        return Ok(true);
    }
    // Nix createGeneration reuses only the latest link for --set.
    // Switching to a numbered generation never creates a link.
    let mut additional = usize::from(setting);
    for (index, (_, link)) in links.iter().enumerate() {
        // addProfile counts the slot before skipping a missing generation.
        // Never follow an older link once the recovery entry is known.
        let parent = match link.canonicalize() {
            Ok(parent) => parent,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        if parent == top {
            if index == 0 {
                additional = 0;
            }
            continue;
        }
        if includes(&parent, active)? {
            ensure!(
                index + additional < limit,
                "boot.loader.grub.configurationLimit would omit the running system. Raise it to at least {} and rebuild before activating",
                index + additional + 1
            );
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn recovery(top: &Path, limit: usize, setting: bool) -> Result<Option<PathBuf>> {
    recovery_in(
        top,
        limit,
        setting,
        Path::new("/nix/var/nix/profiles"),
        [
            Path::new("/run/booted-system"),
            Path::new("/run/current-system"),
        ],
    )
}

fn generation_links(profiles: &Path) -> Result<Vec<(u64, PathBuf)>> {
    let mut links = Vec::new();
    for entry in fs::read_dir(profiles)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(number) = name
            .to_str()
            .and_then(|s| s.strip_prefix("system-"))
            .and_then(|s| s.strip_suffix("-link"))
            .and_then(|s| s.parse::<u64>().ok())
        else {
            continue;
        };
        links.push((number, entry.path()));
    }
    links.sort_unstable_by_key(|(number, _)| std::cmp::Reverse(*number));
    Ok(links)
}

fn recovery_in(
    top: &Path,
    limit: usize,
    setting: bool,
    profiles: &Path,
    systems: [&Path; 2],
) -> Result<Option<PathBuf>> {
    let mut links = None;
    let mut unlisted = None;
    for link in systems {
        let active = match fs::canonicalize(link) {
            Ok(path) => path,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        if active == top || unlisted.as_ref() == Some(&active) {
            return Ok(None);
        }
        let paths = match &links {
            Some(paths) => paths,
            None => links.insert(generation_links(profiles)?),
        };
        if retained(paths, &active, top, limit, setting)? {
            for file in ["nixos-version", "kernel", "initrd", "init"] {
                ensure!(
                    active.join(file).is_file(),
                    "missing recovery {file} in {}",
                    active.display()
                );
            }
            return Ok(Some(active));
        }
        unlisted = Some(active);
    }
    // Fresh installation or no retained profile for the running closure.
    Ok(None)
}

fn grub_path(word: &str) -> Result<&Path> {
    // GrubFs emits an optional ($driveN) variable from its search command.
    let path = if let Some(suffix) = word.strip_prefix("($drive") {
        let (number, path) = suffix
            .split_once(')')
            .context("missing GRUB drive delimiter")?;
        ensure!(
            !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()),
            "invalid GRUB drive in {word}"
        );
        path
    } else {
        word
    };
    ensure!(absolute(Path::new(path)), "invalid GRUB file path {word}");
    Ok(Path::new(path))
}

/// The upstream renderer leaves the live menu and its recovery files
/// in place. Only a verified candidate can be published.
pub(super) struct Candidate {
    dir: PathBuf,
    keep: HashSet<PathBuf>,
    archive_id: String,
    published: bool,
}

// The renderer can fail after rebuilding just some of the archives. Never
// discard an older batch, or a batch referenced by an already renamed menu.
impl Drop for Candidate {
    fn drop(&mut self) {
        if self.published {
            return;
        }
        if let Ok(files) = fs::read_dir(self.dir.with_file_name("kernels")) {
            let suffix = format!("-secrets.{}", self.archive_id);
            for file in files.flatten() {
                if file
                    .file_name()
                    .as_encoded_bytes()
                    .ends_with(suffix.as_bytes())
                {
                    let _ = fs::remove_file(file.path());
                }
            }
        }
    }
}

impl Candidate {
    pub(super) fn render(
        top: &Path,
        contract: &super::Contract,
        recovery: Option<&Path>,
    ) -> Result<Self> {
        let dir = contract.directory();
        let tmp = dir.join("grub.cfg.tmp");
        let manifest = dir.join("grub.cfg.tmp.keep");
        for path in [&tmp, &manifest] {
            match fs::remove_file(path) {
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        let archive_id = fs::read_to_string("/proc/sys/kernel/random/uuid")?
            .trim()
            .to_owned();
        ensure!(super::disk::is_uuid(&archive_id), "invalid archive ID");
        let mut candidate = Self {
            dir,
            keep: HashSet::new(),
            archive_id,
            published: false,
        };
        ensure!(
            std::process::Command::new(&contract.renderer)
                .env("SEKKA_GRUB_ARCHIVE_ID", &candidate.archive_id)
                .arg(top)
                .status()?
                .success(),
            "GRUB renderer failed"
        );
        candidate.keep = serde_json::from_slice(&fs::read(&manifest)?)?;
        fs::remove_file(manifest)?;
        let cfg = fs::read_to_string(tmp)?;
        verify(&cfg, top, &contract.boot_path, recovery, &candidate)?;
        Ok(candidate)
    }

    pub(super) fn publish(mut self) -> Result<()> {
        // Make new payloads durable before selecting them, and the menu
        // durable before deleting anything that the old menu referenced.
        super::sync_boot(&self.dir)?;
        fs::rename(self.dir.join("grub.cfg.tmp"), self.dir.join("grub.cfg"))?;
        self.published = true;
        fs::File::open(&self.dir)?.sync_all()?;
        let kernels = self.dir.with_file_name("kernels");
        let files = match fs::read_dir(kernels) {
            Ok(files) => files,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        for entry in files {
            let file = entry?;
            if !self.keep.contains(&file.path())
                && !file.file_name().as_encoded_bytes().starts_with(b".")
                && !file.file_type()?.is_dir()
            {
                fs::remove_file(file.path())?;
            }
        }
        Ok(())
    }
}

fn verify(
    cfg: &str,
    top: &Path,
    boot: &Path,
    recovery: Option<&Path>,
    candidate: &Candidate,
) -> Result<()> {
    let mut entries = cfg.split("\nmenuentry ");
    let header = entries.next().context("missing GRUB header")?;
    ensure!(
        header.lines().any(|l| l.trim() == "set default=0"),
        "expected default GRUB entry 0"
    );
    let verify_entry = |top: &Path, boot: &Path, entry: &str| {
        verify_entry_in_store(top, boot, entry, Path::new("/nix/store"), candidate)
    };
    verify_entry(
        top,
        boot,
        entries.next().context("missing default GRUB entry")?,
    )
    .context("verifying default GRUB entry")?;
    if let Some(active) = recovery {
        let init = format!("init={}", active.join("init").canonicalize()?.display());
        let entry = entries
            .find(|e| e.split_whitespace().any(|word| word == init))
            .context("missing recovery GRUB entry for the running system")?;
        verify_entry(active, boot, entry).context("verifying recovery GRUB entry")?;
    }
    Ok(())
}

// These paths are interpreted by GRUB on the root filesystem. A symlink or
// another filesystem mounted at kernels/ can make a Linux-only check pass.
fn boot_payload(boot: &Path, path: &Path) -> Result<fs::Metadata> {
    use std::os::unix::fs::MetadataExt;

    let dir = boot.join("kernels").symlink_metadata()?;
    let meta = path.symlink_metadata()?;
    ensure!(
        dir.is_dir()
            && dir.dev() == boot.metadata()?.dev()
            && meta.dev() == dir.dev()
            && meta.is_file()
            && meta.len() != 0,
        "expected a nonempty regular boot payload on the root filesystem: {}",
        path.display()
    );
    Ok(meta)
}

// The pinned renderer reuses any existing destination without comparing it.
// Compare only copies, in bounded chunks even for a large initrd.
fn verify_copy(boot: &Path, source: &Path, copied: &Path) -> Result<()> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let mut remaining = boot_payload(boot, copied)?.len();
    let mut original = fs::File::open(source)?;
    let mut copy = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(copied)?;
    ensure!(
        original.metadata()?.len() == remaining && copy.metadata()?.len() == remaining,
        "wrong payload size"
    );
    let (mut a, mut b) = ([0; 64 * 1024], [0; 64 * 1024]);
    while remaining > 0 {
        let n = remaining.min(a.len() as u64) as usize;
        original.read_exact(&mut a[..n])?;
        copy.read_exact(&mut b[..n])?;
        ensure!(a[..n] == b[..n], "payload bytes differ from the store");
        remaining -= n as u64;
    }
    Ok(())
}

fn verify_entry_in_store(
    top: &Path,
    boot: &Path,
    entry: &str,
    store: &Path,
    candidate: &Candidate,
) -> Result<()> {
    let mut lines = entry.lines().map(str::trim);
    let mut linux = lines
        .find(|line| line.starts_with("linux "))
        .context("missing Linux entry")?
        .split_whitespace()
        .skip(1);
    let kernel = linux.next().context("missing kernel")?;
    let init = format!("init={}", top.join("init").canonicalize()?.display());
    ensure!(linux.next() == Some(&init), "wrong init in GRUB menu");
    let mut initrds = lines
        .next()
        .and_then(|l| l.strip_prefix("initrd "))
        .context("missing initrd")?
        .split_whitespace();
    let initrd = initrds.next().context("missing initrd")?;
    for (key, path) in [("kernel", kernel), ("initrd", initrd)] {
        // NixOS can either refer to the store directly or copy into kernels/.
        let source = top.join(key).canonicalize()?;
        let copied = boot.join("kernels").join(
            source
                .strip_prefix(store)?
                .to_string_lossy()
                .replace('/', "-"),
        );
        let actual = grub_path(path)?;
        ensure!(
            (actual == source || actual == copied) && source.is_file(),
            "wrong {key} in GRUB menu: found {path}, expected {} or {}",
            source.display(),
            copied.display()
        );
        if actual == copied {
            ensure!(candidate.keep.contains(actual), "unretained copied {key}");
            verify_copy(boot, &source, &copied)
                .with_context(|| format!("invalid copied {key} at {}", copied.display()))?;
        }
    }
    // Older entries may lose the second archive if their appender failed.
    // NixOS links the appender only when this generation declares secrets.
    let appender = top.join("append-initrd-secrets");
    if !matches!(appender.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound) {
        ensure!(appender.is_file(), "invalid initrd secrets appender");
        let generation = top
            .file_name()
            .context("missing generation name")?
            .to_str()
            .context("invalid generation name")?;
        let word = initrds.next().context("missing initrd secrets archive")?;
        let archive = grub_path(word)?;
        let expected = boot
            .join("kernels")
            .join(format!("{generation}-secrets.{}", candidate.archive_id));
        ensure!(
            archive == expected && candidate.keep.contains(archive),
            "wrong initrd secrets archive"
        );
        boot_payload(boot, archive)
            .with_context(|| format!("invalid initrd secrets archive {}", archive.display()))?;
    }
    ensure!(initrds.next().is_none(), "unexpected extra initrd");
    Ok(())
}

#[cfg(test)]
mod entry_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn fixture(name: &str, check: impl FnOnce(&Path, &Path, &Path)) {
        let scratch = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("grub-{name}-{}", std::process::id()));
        let store = scratch.join("store");
        let top = store.join("generation");
        let boot = scratch.join("boot");
        fs::create_dir(&scratch).unwrap();
        fs::create_dir_all(&top).unwrap();
        fs::create_dir_all(boot.join("kernels")).unwrap();
        fs::write(top.join("init"), "init").unwrap();
        fs::write(top.join("kernel"), "kernel").unwrap();
        fs::write(top.join("initrd"), vec![7; 131_073]).unwrap();
        check(&top, &boot, &store);
        fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn copied_payloads_must_match_the_store() {
        fixture("copies", |top, boot, store| {
            let kernel = boot.join("kernels/generation-kernel");
            let initrd = boot.join("kernels/generation-initrd");
            let entry = format!(
                "linux ($drive1){} init={}/init\ninitrd ($drive1){}",
                kernel.display(),
                top.display(),
                initrd.display()
            );
            let candidate = Candidate {
                dir: boot.join("grub"),
                keep: HashSet::from([kernel.clone(), initrd.clone()]),
                archive_id: "batch".into(),
                published: false,
            };
            let valid = || verify_entry_in_store(top, boot, &entry, store, &candidate).is_ok();
            fs::copy(top.join("kernel"), &kernel).unwrap();
            fs::copy(top.join("initrd"), &initrd).unwrap();
            assert!(valid());
            let mut corrupt = fs::read(&initrd).unwrap();
            *corrupt.last_mut().unwrap() ^= 1;
            fs::write(&initrd, corrupt).unwrap();
            assert!(!valid());
            fs::copy(top.join("initrd"), &initrd).unwrap();
            fs::write(&kernel, "short").unwrap();
            assert!(!valid());
            fs::remove_file(&kernel).unwrap();
            symlink(top.join("kernel"), &kernel).unwrap();
            assert!(!valid());
            fs::remove_file(&kernel).unwrap();
            fs::create_dir(&kernel).unwrap();
            assert!(!valid());
        });
    }

    #[test]
    fn initrd_secrets_require_the_generations_own_nonempty_archive() {
        fixture("secrets", |top, boot, store| {
            let entry = format!(
                "linux {0}/kernel init={0}/init\ninitrd {0}/initrd",
                top.display()
            );
            let archive = boot.join("kernels/generation-secrets.batch");
            let candidate = Candidate {
                dir: boot.join("grub"),
                keep: HashSet::from([archive.clone()]),
                archive_id: "batch".into(),
                published: false,
            };
            let valid = |tail: &str| {
                verify_entry_in_store(top, boot, &format!("{entry}{tail}"), store, &candidate)
                    .is_ok()
            };
            assert!(valid(""));
            let appender = top.join("append-initrd-secrets");
            symlink("missing", &appender).unwrap();
            assert!(!valid(""));
            fs::remove_file(&appender).unwrap();
            fs::write(&appender, "appender").unwrap();
            assert!(!valid(""));
            let extra = format!(" ($drive1){}", archive.display());
            assert!(!valid(&extra));
            fs::write(&archive, []).unwrap();
            assert!(!valid(&extra));
            fs::write(&archive, "archive").unwrap();
            assert!(valid(&extra));
            assert!(!valid(&extra.replace("generation-", "other-")));
            assert!(!valid(&extra.repeat(2)));
            fs::remove_file(&archive).unwrap();
            symlink(top.join("initrd"), &archive).unwrap();
            assert!(!valid(&extra));
        });
    }
}

#[test]
fn store_and_copied_payloads_accept_only_nixos_drive_prefixes() {
    let kernel = Path::new("/nix/store/linux/bzImage");
    assert_eq!(grub_path("/nix/store/linux/bzImage").unwrap(), kernel);
    assert_eq!(
        grub_path("($drive2)/nix/store/linux/bzImage").unwrap(),
        kernel
    );
    assert_eq!(
        grub_path("($drive1)/boot/kernels/x-initrd").unwrap(),
        Path::new("/boot/kernels/x-initrd")
    );
    for bad in [
        "($drive)/boot/x",
        "($driveA)/boot/x",
        "(hd0)/boot/x",
        "($drive1)relative",
        "($drive1)/boot/../x",
    ] {
        assert!(grub_path(bad).is_err());
    }
}

#[test]
fn recovery_skips_stale_links_but_counts_their_menu_slots() {
    use std::os::unix::fs::symlink;
    let scratch = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("grub-profiles-{}", std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let top = scratch.join("new");
    let running = scratch.join("running");
    let profiles = scratch.join("profiles");
    fs::create_dir(&top).unwrap();
    fs::create_dir(&running).unwrap();
    for file in ["nixos-version", "kernel", "initrd", "init"] {
        fs::write(running.join(file), []).unwrap();
    }
    let systems = [running.as_path(), running.as_path()];
    // A refresh of the booted system does not need the profiles at all.
    assert_eq!(
        recovery_in(&running, 1, false, &profiles, systems).unwrap(),
        None
    );
    fs::create_dir(&profiles).unwrap();
    symlink(&running, profiles.join("system-9-link")).unwrap();
    // A loop after the match would fail if we followed it eagerly.
    symlink("system-1-link", profiles.join("system-1-link")).unwrap();
    symlink("missing", profiles.join("system-10-link")).unwrap();
    let check = |limit, setting| recovery_in(&top, limit, setting, &profiles, systems);
    assert_eq!(check(2, false).unwrap().as_deref(), Some(running.as_path()));
    let omitted = |limit, setting| check(limit, setting).unwrap_err().to_string();
    assert!(omitted(1, false).contains("at least 2"));
    assert!(omitted(2, true).contains("at least 3"));
    // If the newest link already points at the target, --set reuses it.
    symlink(&top, profiles.join("system-11-link")).unwrap();
    assert_eq!(check(3, true).unwrap().as_deref(), Some(running.as_path()));
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn reserve_a_slot_when_nix_env_set_would_add_a_link() {
    let scratch = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("grub-slots-{}", std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let running = scratch.join("running");
    let older = scratch.join("older");
    let upgrade = scratch.join("upgrade");
    fs::create_dir(&running).unwrap();
    fs::create_dir(&older).unwrap();
    let paths = [(2, running.clone()), (1, older.clone())];
    assert!(retained(&paths, &running, &upgrade, 1, true).is_err());
    assert!(retained(&paths, &running, &upgrade, 2, true).unwrap());
    // --set of an existing non-latest toplevel can still add a generation.
    assert!(retained(&paths, &running, &older, 1, true).is_err());
    assert!(retained(&paths, &running, &older, 1, false).unwrap());
    assert!(!retained(&paths, &scratch.join("absent"), &upgrade, 1, true).unwrap());
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn a_booted_specialisation_uses_its_parents_slot() {
    let scratch = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("grub-children-{}", std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let parent = scratch.join("parent");
    let active = scratch.join("child");
    let other = scratch.join("other");
    fs::create_dir(&active).unwrap();
    fs::create_dir_all(parent.join("specialisation")).unwrap();
    std::os::unix::fs::symlink(&active, parent.join("specialisation/recovery")).unwrap();
    fs::create_dir(&other).unwrap();
    let links = [(2, other.clone()), (1, parent.clone())];
    assert!(retained(&links, &active, &other, 1, true).is_err());
    assert!(retained(&links, &active, &other, 2, true).unwrap());
    assert!(retained(&links, &active, &scratch.join("new"), 2, true).is_err());
    assert!(retained(&links, &active, &parent, 1, false).unwrap());
    fs::remove_dir_all(&scratch).unwrap();
}

// SPDX-License-Identifier: GPL-3.0-or-later

use super::absolute;
use anyhow::{Context, Result, ensure};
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
fn retained(links: &[PathBuf], active: &Path, top: &Path, limit: usize) -> Result<bool> {
    // The default entry's children are independent of the submenu limit.
    if includes(top, active)? {
        return Ok(true);
    }
    let additional = usize::from(!links.iter().any(|path| path == top));
    for (index, parent) in links.iter().enumerate() {
        if includes(parent, active)? {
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

pub(super) fn recovery(top: &Path, limit: usize) -> Result<Option<PathBuf>> {
    let mut links = Vec::new();
    for entry in fs::read_dir("/nix/var/nix/profiles")? {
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
        links.push((number, entry.path().canonicalize()?));
    }
    links.sort_unstable_by_key(|(number, _)| std::cmp::Reverse(*number));
    let paths = links.into_iter().map(|(_, path)| path).collect::<Vec<_>>();
    for link in ["/run/booted-system", "/run/current-system"] {
        let active = match fs::canonicalize(link) {
            Ok(path) => path,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        if active == top {
            return Ok(None);
        }
        if retained(&paths, &active, top, limit)? {
            for file in ["nixos-version", "kernel", "initrd", "init"] {
                ensure!(
                    active.join(file).is_file(),
                    "missing recovery {file} in {}",
                    active.display()
                );
            }
            return Ok(Some(active));
        }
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

pub(super) fn verify(top: &Path, boot: &Path, recovery: Option<&Path>) -> Result<()> {
    let cfg = fs::read_to_string(boot.join("grub/grub.cfg"))?;
    let mut entries = cfg.split("\nmenuentry ");
    let header = entries.next().context("missing GRUB header")?;
    ensure!(
        header.lines().any(|l| l.trim() == "set default=0"),
        "expected default GRUB entry 0"
    );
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

fn verify_entry(top: &Path, boot: &Path, entry: &str) -> Result<()> {
    let mut lines = entry.lines().map(str::trim);
    let mut linux = lines
        .find(|line| line.starts_with("linux "))
        .context("missing Linux entry")?
        .split_whitespace()
        .skip(1);
    let kernel = linux.next().context("missing kernel")?;
    let init = format!("init={}", top.join("init").canonicalize()?.display());
    ensure!(linux.next() == Some(&init), "wrong init in GRUB menu");
    let initrd = lines
        .next()
        .and_then(|l| l.strip_prefix("initrd "))
        .and_then(|s| s.split_whitespace().next())
        .context("missing initrd")?;
    for (key, path) in [("kernel", kernel), ("initrd", initrd)] {
        // NixOS can either refer to the store directly or copy into kernels/.
        let source = top.join(key).canonicalize()?;
        let copied = boot.join("kernels").join(
            source
                .strip_prefix("/nix/store")?
                .to_string_lossy()
                .replace('/', "-"),
        );
        let actual = grub_path(path)?;
        ensure!(
            (actual == source || actual == copied) && actual.is_file(),
            "wrong {key} in GRUB menu: found {path}, expected {} or {}",
            source.display(),
            copied.display()
        );
    }
    Ok(())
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
fn reserve_a_slot_for_a_proposed_upgrade_but_not_an_existing_generation() {
    let paths = vec![PathBuf::from("running"), PathBuf::from("older")];
    let running = Path::new("running");
    let upgrade = Path::new("upgrade");
    assert!(retained(&paths, running, upgrade, 1).is_err());
    assert!(retained(&paths, running, upgrade, 2).unwrap());
    assert!(retained(&paths, running, Path::new("older"), 1).unwrap());
    assert!(!retained(&paths, Path::new("absent"), upgrade, 1).unwrap());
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
    let links = vec![other.clone(), parent.clone()];
    assert!(retained(&links, &active, &other, 1).is_err());
    assert!(retained(&links, &active, &other, 2).unwrap());
    assert!(retained(&links, &active, &scratch.join("new"), 2).is_err());
    assert!(retained(&links, &active, &parent, 1).unwrap());
    fs::remove_dir_all(&scratch).unwrap();
}

// SPDX-License-Identifier: GPL-3.0-or-later

mod disk;
mod menu;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, bail, ensure};
use disk::Observation;
pub use disk::VerifiedDisk;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::env;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

#[derive(Deserialize)]
struct BootSpec {
    #[serde(rename = "computer.sekka.boot.v1")]
    contract: serde_json::Value,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Legacy,
    Managed,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Contract {
    mode: Mode,
    root_uuid: String,
    boot_path: PathBuf,
    configuration_limit: usize,
    extra_config: String,
    extra_per_entry_config: String,
    extra_entries: String,
    devices: Vec<String>,
    grub: PathBuf,
    grub_name: String,
    grub_version: String,
    target: String,
    args: Vec<String>,
    force_install: bool,
    efi_mount_point: String,
    renderer: PathBuf,
    program: PathBuf,
    util_linux: PathBuf,
}

fn absolute(path: &Path) -> bool {
    path.is_absolute()
        && path != Path::new("/")
        && !path.components().any(|c| c == Component::ParentDir)
}

// NixOS appends extraConfig after its default and one-shot selection.
// Accept literal console commands only, so these lines cannot change the
// selected entry or introduce a second command after a valid one.
fn console_line(line: &str) -> bool {
    let line = line.trim_matches([' ', '\t']);
    if line.contains(['\0', '\r', '\\']) {
        return false;
    }
    if line.is_empty() || line.starts_with('#') {
        return true;
    }
    matches!(
        line.split_ascii_whitespace().next(),
        Some("serial" | "terminal_input" | "terminal_output")
    ) && line
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" \t-_=.".contains(&b))
}

impl Contract {
    fn directory(&self) -> PathBuf {
        PathBuf::from("/boot/grub")
    }

    fn legacy_target(&self) -> Option<&Path> {
        self.devices.iter().find(|d| *d != "nodev").map(Path::new)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.target == "i386-pc" && disk::is_uuid(&self.root_uuid),
            "unsupported platform or root UUID"
        );
        // One embedded core image must have one success record and one
        // interruption marker. Path equality accepts redundant separators
        // and "." but never resolves ".." or a symlink.
        ensure!(
            self.boot_path == Path::new("/boot"),
            "managed GRUB requires /boot. For a custom boot path, review the disk layout and set calamares.grubOnBootDisk = false to explicitly use native NixOS GRUB"
        );
        ensure!(
            self.extra_config.lines().all(console_line)
                && self.extra_per_entry_config.is_empty()
                && self.extra_entries.is_empty(),
            "managed GRUB accepts only serial, terminal_input and terminal_output commands in extraConfig and requires empty extraPerEntryConfig and extraEntries. For custom scripts, review the disk layout and set calamares.grubOnBootDisk = false to use native NixOS GRUB"
        );
        for path in [&self.grub, &self.renderer, &self.program, &self.util_linux] {
            ensure!(
                absolute(path) && path.starts_with("/nix/store"),
                "expected an absolute store path"
            );
        }
        ensure!(
            !self.devices.is_empty()
                && (self.mode == Mode::Legacy) == self.legacy_target().is_some(),
            "conflicting managed and configured GRUB devices"
        );
        for dev in self.devices.iter().filter(|d| *d != "nodev") {
            let path = Path::new(dev);
            ensure!(
                absolute(path)
                    && path.starts_with("/dev")
                    && Some(path) == self.legacy_target()
                    && !dev.contains([',', '\n', '\0']),
                "unsupported or conflicting disk {dev}"
            );
        }
        for field in [&self.efi_mount_point, &self.grub_name, &self.grub_version] {
            ensure!(!field.contains(['\n', '\0']), "invalid GRUB state field");
        }
        // Never let extra arguments select another disk, platform, directory,
        // source of GRUB modules, or bypass the verification above.
        for arg in &self.args {
            ensure!(
                matches!(
                    arg.as_str(),
                    "--recheck" | "--no-floppy" | "--verbose" | "--no-rs-codes"
                ) || arg.strip_prefix("--modules=").is_some_and(|modules| {
                    !modules.trim().is_empty()
                        && modules
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b" -_".contains(&c))
                }),
                "unsupported managed GRUB argument {arg:?}"
            );
        }
        Ok(())
    }

    // Preserve NixOS's five literal lines and its JSON object. Only our own
    // complete, canonical record proves success. Stock rewrites, truncation,
    // invalid JSON and unknown versions all require verified initialization.
    fn record(&self, identity: &disk::Identity) -> Vec<u8> {
        let fields = json!({
            "extraGrubInstallArgs": self.args, "grub": self.grub, "grubEfi": "",
            "sekka": {
                "version":1, "mode":self.mode, "rootUuid":self.root_uuid,
                "disk":identity, "target":self.target, "bootPath": self.boot_path,
                "forceInstall":self.force_install,
            }
        });
        format!(
            "{}\n{}\nno\n{}\n{}\n{fields}\n",
            self.grub_name,
            self.grub_version,
            self.devices.join(","),
            self.efi_mount_point
        )
        .into_bytes()
    }

    fn install(&self, disk: VerifiedDisk) -> Result<()> {
        let mut command = Command::new(self.grub.join("sbin/grub-install"));
        command
            .arg("--recheck")
            .arg(format!("--target={}", self.target))
            .arg("--boot-directory=/boot")
            .args(&self.args);
        if self.force_install {
            command.arg("--force");
        }
        eprintln!("Installing BIOS GRUB on {}", disk.path().display());
        ensure!(
            command.arg(disk.path()).status()?.success(),
            "grub-install failed"
        );
        Ok(())
    }
}

#[derive(Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Action {
    Menu,
    Install,
}

#[derive(Serialize)]
struct Plan {
    action: Action,
    expectation: String,
    #[serde(skip)]
    record: Vec<u8>,
}

fn forced(bootloader: Option<&str>, grub: Option<&str>) -> bool {
    bootloader == Some("1") || grub == Some("1")
}

impl Plan {
    fn decide(
        top: &Path,
        contract: &Contract,
        disk: &Observation,
        state: Option<&[u8]>,
        force: bool,
        resolve: impl FnOnce(&Path) -> Result<u64>,
    ) -> Result<Self> {
        let record = contract.record(&disk.identity);
        let action = if !force && state == Some(&record) {
            Action::Menu
        } else {
            contract.check_constraint(disk, resolve)?;
            Action::Install
        };
        let observed = state.map(|bytes| format!("{:x}", Sha256::digest(bytes)));
        let facts = serde_json::to_vec(&(top, contract, disk, observed, force, &action))?;
        let expectation = format!("{:x}", Sha256::digest(facts));
        Ok(Self {
            action,
            expectation,
            record,
        })
    }

    fn authorize(&self, refresh: bool, expected: Option<&str>) -> Result<()> {
        ensure!(
            expected.is_none_or(|token| token == self.expectation),
            "GRUB plan no longer matches the expectation"
        );
        ensure!(
            !refresh || self.action == Action::Menu,
            "menu refresh requires an already verified GRUB installation"
        );
        Ok(())
    }

    fn execute<C>(
        &self,
        dir: &Path,
        refresh: bool,
        expected: Option<&str>,
        render: impl FnOnce() -> Result<C>,
        install: impl FnOnce() -> Result<()>,
        publish: impl FnOnce(C) -> Result<()>,
    ) -> Result<()> {
        self.authorize(refresh, expected)?;
        let candidate = render()?;
        if refresh || self.action == Action::Menu {
            return publish(candidate);
        }
        commit(dir, &self.record, || {
            install()?;
            publish(candidate)
        })
    }
}

// Flush all related files together, including newly created parent directories,
// GRUB modules, copied kernels and any separate initrd with secrets.
fn sync_boot(dir: &Path) -> Result<()> {
    let file = File::open(dir)?;
    // SAFETY: syncfs borrows a live descriptor for this call only.
    if unsafe { libc::syncfs(file.as_raw_fd()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

fn read_state(dir: &Path) -> Result<Option<Vec<u8>>> {
    let pending = dir.join("state.sekka-pending");
    match pending.symlink_metadata() {
        Ok(_) => bail!(
            "interrupted GRUB installation, inspect {} before retrying",
            pending.display()
        ),
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let state = dir.join("state");
    match state.symlink_metadata() {
        Ok(meta) => {
            ensure!(meta.is_file(), "expected a regular GRUB state file");
            Ok(Some(fs::read(state)?))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

// A durable proposed record is also the interruption marker. Rename only
// after the physical install and menu publication have both succeeded.
fn commit(dir: &Path, record: &[u8], operation: impl FnOnce() -> Result<()>) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let directory = File::open(dir)?;
    let pending = dir.join("state.sekka-pending");
    let mut marker = File::create_new(&pending)?;
    marker.write_all(record)?;
    marker.sync_all()?;
    directory.sync_all()?;
    operation()
        .with_context(|| format!("installation incomplete, inspect {}", pending.display()))?;
    fs::rename(pending, dir.join("state"))?;
    directory.sync_all()?;
    Ok(())
}

pub fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let (operation, argument) = match args.as_slice() {
        [top] => ("apply", top),
        [op, flag, top] if op == "plan" && flag == "--set" => ("plan-set", top),
        [op, top] if matches!(op.as_str(), "plan" | "refresh-menu") => (op.as_str(), top),
        _ => bail!("usage: sekka-grub [plan [--set]|refresh-menu] TOPLEVEL"),
    };
    // switch-to-configuration already owns this lock during apply.
    let refresh = operation == "refresh-menu";
    let lock;
    if refresh {
        fs::create_dir_all("/run/nixos")?;
        lock = File::options()
            .append(true)
            .create(true)
            .open("/run/nixos/switch-to-configuration.lock")?;
        lock.try_lock()
            .context("another NixOS activation is running")?;
    }
    let top = fs::canonicalize(argument)?;
    ensure!(top.starts_with("/nix/store"), "expected a store toplevel");
    let BootSpec { contract } = serde_json::from_slice(&fs::read(top.join("boot.json"))?)?;
    ensure!(
        contract["mode"] != "specialisation",
        "Only the parent generation can install GRUB. Choose this specialisation in the boot menu or use switch-to-configuration test."
    );
    let contract: Contract = serde_json::from_value(contract)?;
    contract.validate()?;
    ensure!(
        contract.program.canonicalize()? == env::current_exe()?,
        "wrong generation boot program"
    );
    let dir = contract.directory();
    let disk = contract.observe()?;
    let state = read_state(&dir)?;
    let force = forced(
        env::var("NIXOS_INSTALL_BOOTLOADER").ok().as_deref(),
        env::var("NIXOS_INSTALL_GRUB").ok().as_deref(),
    );
    let plan = Plan::decide(&top, &contract, &disk, state.as_deref(), force, disk::block)?;
    for input in [
        top.join("init"),
        top.join("kernel"),
        top.join("initrd"),
        contract.renderer.clone(),
        contract.grub.join("sbin/grub-install"),
    ] {
        ensure!(
            input.is_file(),
            "missing generation input {}",
            input.display()
        );
    }
    let recovery = menu::recovery(&top, contract.configuration_limit, operation == "plan-set")?;
    if matches!(operation, "plan" | "plan-set") {
        println!("{}", serde_json::to_string(&plan)?);
        return Ok(());
    }
    let expected = env::var_os("SEKKA_GRUB_EXPECTATION")
        .map(|s| s.into_string())
        .transpose()
        .map_err(|_| anyhow::anyhow!("invalid GRUB expectation"))?;
    if refresh || expected.is_some() {
        ensure!(
            fs::canonicalize("/nix/var/nix/profiles/system")? == top,
            "selected system changed after planning"
        );
    }
    plan.execute(
        &dir,
        refresh,
        expected.as_deref(),
        || menu::Candidate::render(&top, &contract, recovery.as_deref()),
        || {
            sync_boot(&dir)?;
            contract.install(contract.verify(&disk)?)
        },
        menu::Candidate::publish,
    )
}

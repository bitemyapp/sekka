// SPDX-License-Identifier: GPL-3.0-or-later

use crate::Contract;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;

const BIOS_BOOT: &str = "21686148-6449-6e6f-744e-656564454649";

#[derive(Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Identity {
    disk_guid: String,
    bios_partition_guid: String,
}

#[derive(Serialize, PartialEq)]
pub(crate) struct Observation {
    pub identity: Identity,
    path: PathBuf,
    device: u64,
    root: u64,
}

/// Only the live verifier can turn an observation into an installation target.
/// Deliberately neither cloneable nor deserializable.
///
/// ```compile_fail
/// let target: sekka_grub::VerifiedDisk = "/dev/vda".into();
/// ```
pub struct VerifiedDisk(PathBuf);

impl VerifiedDisk {
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

pub(crate) fn block(path: &Path) -> Result<u64> {
    let meta = fs::metadata(path).with_context(|| format!("cannot resolve {}", path.display()))?;
    ensure!(
        meta.file_type().is_block_device(),
        "{} is not a block device",
        path.display()
    );
    Ok(meta.rdev())
}

fn sysfs(device: u64) -> Result<PathBuf> {
    let major = libc::major(device);
    let minor = libc::minor(device);
    Ok(fs::canonicalize(format!("/sys/dev/block/{major}:{minor}"))?)
}

fn check_node(sys_path: &Path, path: &Path) -> Result<()> {
    // Match Genkan's virtual block exclusion, without rejecting a real
    // NVMe namespace under /sys/devices/virtual/nvme-subsystem.
    ensure!(
        !sys_path.starts_with("/sys/devices/virtual/block")
            && fs::canonicalize(path)? == path
            && fs::read_dir(sys_path.join("holders"))?.next().is_none(),
        "{} must be a direct device without holders",
        path.display()
    );
    Ok(())
}

fn node(sys_path: &Path) -> Result<PathBuf> {
    let path = Path::new("/dev").join(sys_path.file_name().context("missing kernel name")?);
    check_node(sys_path, &path)?;
    ensure!(
        sysfs(block(&path)?)? == sys_path,
        "device node does not match sysfs"
    );
    Ok(path)
}

pub(crate) fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
        && s != "00000000-0000-0000-0000-000000000000"
}

#[derive(Deserialize)]
struct Table {
    label: String,
    id: String,
    sectorsize: u64,
    partitions: Vec<Partition>,
}

#[derive(Deserialize)]
struct Partition {
    node: PathBuf,
    uuid: String,
    #[serde(rename = "type")]
    kind: String,
    start: u64,
    size: u64,
}

impl Table {
    fn identity(self, root: &Path, bios: &Path, root_size: u64) -> Result<Identity> {
        ensure!(
            self.label == "gpt" && self.sectorsize == 512 && is_uuid(&self.id),
            "expected a GPT disk with 512-byte logical sectors"
        );
        let [first, second, ..] = self.partitions.as_slice() else {
            anyhow::bail!("missing BIOS boot and root partitions");
        };
        // Genkan reserves 1–3 MiB for core.img; a swap partition may follow root.
        ensure!(
            first.node == bios
                && first.start == 2048
                && first.size == 4096
                && first.kind.eq_ignore_ascii_case(BIOS_BOOT)
                && is_uuid(&first.uuid)
                && second.node == root
                && second.start == 6144
                && second.size == root_size
                && self.partitions[1..]
                    .iter()
                    .all(|p| !p.kind.eq_ignore_ascii_case(BIOS_BOOT) && p.start >= 6144),
            "expected Genkan's BIOS boot partition and direct XFS root"
        );
        Ok(Identity {
            disk_guid: self.id,
            bios_partition_guid: first.uuid.clone(),
        })
    }
}

fn probe(command: &mut Command) -> Result<String> {
    let output = command
        .env("LC_ALL", "C")
        .output()
        .with_context(|| format!("running {command:?}"))?;
    ensure!(
        output.status.success(),
        "{command:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

fn check_boot_dir(grub: &Path, root: u64) -> Result<()> {
    check_boot_paths(grub, root, &fs::read("/proc/self/mountinfo")?)
}

fn check_boot_paths(grub: &Path, root: u64, mounts: &[u8]) -> Result<()> {
    let boot = grub.parent().context("missing boot directory")?;
    let kernels = boot.join("kernels");
    // Same-device binds can hide individual files as well as directories.
    // Only the fixed prefix matters, so escaped names below it need no decoding.
    use std::os::unix::ffi::OsStrExt;
    for line in mounts
        .split(|&b| b == b'\n')
        .filter(|line| !line.is_empty())
    {
        let field = line
            .split(|&b| b == b' ')
            .nth(4)
            .context("missing mount point")?;
        let point = Path::new(std::ffi::OsStr::from_bytes(field));
        ensure!(
            point != boot && !point.starts_with(grub) && !point.starts_with(&kernels),
            "unexpected mount point at {}",
            point.display()
        );
    }
    for path in [boot, grub, &kernels] {
        // Fresh installation can precede the creation of these directories.
        match path.symlink_metadata() {
            Ok(meta) => ensure!(
                meta.is_dir() && meta.dev() == root,
                "{} must be a directory on the XFS root",
                path.display()
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

impl Contract {
    fn root_device(&self) -> PathBuf {
        Path::new("/dev/disk/by-uuid").join(&self.root_uuid)
    }

    pub(crate) fn observe(&self) -> Result<Observation> {
        let root = fs::metadata("/")?.dev();
        ensure!(
            block(&self.root_device())? == root,
            "the mounted root is not {}",
            self.root_device().display()
        );
        check_boot_dir(&self.directory(), root)?;

        let partition = sysfs(root)?;
        let parent = partition.parent().context("missing parent disk")?;
        ensure!(
            fs::read_to_string(partition.join("partition"))?.trim() == "2"
                && fs::read_to_string(parent.join("queue/logical_block_size"))?.trim() == "512",
            "expected partition 2 on a direct disk with 512-byte logical sectors"
        );
        let path = node(parent)?;
        let device = block(&path)?;
        let part = node(&partition)?;
        let bios = fs::read_dir(parent)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| fs::read_to_string(p.join("partition")).is_ok_and(|n| n.trim() == "1"))
            .context("missing BIOS partition 1")?;
        // The disk table and the kernel partition map can disagree until
        // the next reboot. Never embed into space the kernel uses elsewhere.
        ensure!(
            fs::read_to_string(bios.join("start"))?.trim() == "2048"
                && fs::read_to_string(bios.join("size"))?.trim() == "4096"
                && fs::read_to_string(partition.join("start"))?.trim() == "6144",
            "unexpected live partition geometry"
        );
        let root_size = fs::read_to_string(partition.join("size"))?.trim().parse()?;
        let bios = node(&bios)?;

        let blkid = self.util_linux.join("blkid");
        let fields = probe(Command::new(&blkid).args(["-p", "-o", "export"]).arg(&part))?;
        let uuid = format!("UUID={}", self.root_uuid);
        ensure!(
            fields.lines().any(|l| l == "TYPE=xfs") && fields.lines().any(|l| l == uuid),
            "expected XFS root with {uuid}"
        );
        // A single udev symlink cannot prove uniqueness after a clone.
        let matches =
            probe(Command::new(blkid).args(["-c", "/dev/null", "-o", "device", "-t", &uuid]))?;
        let mut lines = matches.lines();
        ensure!(
            block(Path::new(lines.next().context("missing root UUID")?))? == root
                && lines.next().is_none(),
            "ambiguous root {uuid}"
        );

        #[derive(Deserialize)]
        struct Report {
            partitiontable: Table,
        }
        let json = probe(
            Command::new(self.util_linux.join("sfdisk"))
                .arg("--json")
                .arg(&path),
        )?;
        let table = serde_json::from_str::<Report>(&json)?.partitiontable;
        let identity = table.identity(&part, &bios, root_size)?;
        Ok(Observation {
            identity,
            path,
            device,
            root,
        })
    }

    pub(crate) fn check_constraint(
        &self,
        disk: &Observation,
        resolve: impl FnOnce(&Path) -> Result<u64>,
    ) -> Result<()> {
        if let Some(target) = self.legacy_target() {
            ensure!(
                resolve(target).is_ok_and(|id| id == disk.device),
                "{} is not the disk containing {}; replace {} in the existing boot.loader.grub setting with the whole-disk /dev/disk/by-id path for {}. For a standard Genkan layout you can instead replace the GRUB device setting with calamares.grubOnBootDisk = true and rebuild. Do not add a second target.",
                target.display(),
                self.root_device().display(),
                target.display(),
                disk.path.display()
            );
        }
        Ok(())
    }

    pub(crate) fn verify(&self, planned: &Observation) -> Result<VerifiedDisk> {
        let current = self.observe()?;
        ensure!(&current == planned, "disk changed after planning");
        self.check_constraint(&current, block)?;
        Ok(VerifiedDisk(current.path))
    }
}

#[cfg(test)]
pub(crate) fn fixture(device: u64) -> Observation {
    Observation {
        identity: Identity {
            disk_guid: "b62c9cfc-b285-42ef-aeb7-457304dcd744".into(),
            bios_partition_guid: "0fce3762-dc53-459d-a11d-c8a6a625aa59".into(),
        },
        path: format!("/dev/disk{device}").into(),
        device,
        root: device + 2,
    }
}

#[test]
fn same_device_mounts_cannot_hide_boot_state_or_payloads() {
    let boot = std::env::temp_dir().join(format!("grub-mounts-{}", std::process::id()));
    let grub = boot.join("grub");
    let kernels = boot.join("kernels");
    fs::create_dir(&boot).unwrap();
    let root = boot.metadata().unwrap().dev();
    let mounts = "45 1 8:2 / / rw - xfs /dev/sda2 rw\n";
    check_boot_paths(&grub, root, mounts.as_bytes()).unwrap();
    fs::create_dir(&grub).unwrap();
    fs::create_dir(&kernels).unwrap();
    check_boot_paths(&grub, root, mounts.as_bytes()).unwrap();
    for sibling in ["efi", "grub2", "kernels.old"] {
        let line = format!(
            "54 45 8:2 /old {} rw - xfs /dev/sda2 rw",
            boot.join(sibling).display()
        );
        check_boot_paths(&grub, root, line.as_bytes()).unwrap();
    }
    for path in [
        &boot,
        &grub,
        &kernels,
        &grub.join("state"),
        &grub.join("i386-pc"),
        &kernels.join("initrd"),
    ] {
        let bound = format!(
            "{mounts}54 45 8:2 /old {} rw - xfs /dev/sda2 rw\n",
            path.display()
        );
        assert!(check_boot_paths(&grub, root, bound.as_bytes()).is_err());
    }
    fs::remove_dir_all(boot).unwrap();
}

#[test]
fn gpt_agrees_with_the_kernel_and_has_one_embedding_partition() {
    let root = Path::new("/dev/vda2");
    let bios = Path::new("/dev/vda1");
    let sample = serde_json::json!({
        "label":"gpt", "sectorsize":512, "id":fixture(1).identity.disk_guid,
        "partitions":[
            {"node":bios, "start":2048, "size":4096, "type":BIOS_BOOT, "uuid":fixture(1).identity.bios_partition_guid},
            {"node":root, "start":6144, "size":64000, "type":"linux", "uuid":"root"}
        ]
    });
    let table = || serde_json::from_value::<Table>(sample.clone()).unwrap();
    let valid = |t: Table| t.identity(root, bios, 64000).is_ok();
    assert!(valid(table()));
    let mut bad = table();
    bad.partitions[0].size -= 1;
    assert!(!valid(bad));
    let mut bad = table();
    bad.partitions[1].size += 1;
    assert!(!valid(bad));
    let mut bad = table();
    bad.partitions[1].kind = BIOS_BOOT.into();
    assert!(!valid(bad));
    let mut bad = table();
    bad.sectorsize = 4096;
    assert!(!valid(bad));
    assert!(
        table()
            .identity(Path::new("/dev/vdb2"), bios, 64000)
            .is_err()
    );
}

#[test]
fn kernel_nodes_and_partitions_must_be_direct_and_unstacked() {
    use std::os::unix::fs::symlink;
    let scratch = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("grub-test-sys-{}", std::process::id()));
    fs::create_dir(&scratch).unwrap();
    for name in ["nvme0n1", "nvme0n1p1", "nvme0n1p2"] {
        let sys = scratch.join(format!("sys-{name}"));
        let path = scratch.join(name);
        let alias = scratch.join(format!("alias-{name}"));
        fs::create_dir_all(sys.join("holders")).unwrap();
        fs::write(&path, []).unwrap();
        assert!(check_node(&sys, &path).is_ok());
        symlink(&path, &alias).unwrap();
        assert!(check_node(&sys, &alias).is_err());
        fs::write(sys.join("holders/dm-1"), []).unwrap();
        assert!(check_node(&sys, &path).is_err());
    }
    fs::remove_dir_all(&scratch).unwrap();
}

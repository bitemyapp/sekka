//! Keep a removable folder's configured path (and all the keys derived
//! from it), but read the folder at the filesystem's current mount.

use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::AsRawFd;
use std::path::{Component, Path, PathBuf};

use aizome_sys::disks::DisksState;
use serde::{Deserialize, Serialize};

/// The mounted filesystem and the folder chosen within that view. A bind
/// mount or a Btrfs subvolume can have the same UUID and a different root.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct VolumeFolder {
    pub uuid: String,
    pub root: PathBuf,
    pub relative: PathBuf,
}

pub type Bindings = BTreeMap<PathBuf, VolumeFolder>;

/// A mount confirmed at this path in our own mount namespace.
struct Mount {
    at: PathBuf,
    root: PathBuf,
    source: String,
    identity: Identity,
}

enum Identity {
    Live(String),
    /// A Btrfs mount left behind on unplug. It can return cached directory
    /// entries even after its backing device has disappeared.
    Detached(Vec<String>),
    /// The kernel view and the UDisks snapshot disagree.
    Unavailable,
}

/// A mount point, usually /run/media/USER/LABEL, as opposed to the
/// account's folder of mounts or an ordinary folder elsewhere.
fn media_mount(folder: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    let root = roots.iter().filter(|r| folder.starts_with(r)).max_by_key(|r| r.components().count())?;
    let Component::Normal(name) = folder.strip_prefix(root).ok()?.components().next()? else { return None };
    Some(root.join(name))
}

fn mount_at(at: &Path, disks: &DisksState) -> Option<Mount> {
    let vol = aizome_index::volume::of(at).ok()?;
    if vol.mount != at {
        return None;
    }
    let identity = if vol.detached() {
        Identity::Detached(btrfs_ids(at))
    } else if let Some(block) = disks.block_by_device(&vol.source) {
        let mounted = block.filesystem.as_ref().is_some_and(|fs| fs.mount_points.iter().any(|p| Path::new(p) == at));
        if !mounted || vol.uuid.as_ref().is_some_and(|u| !u.eq_ignore_ascii_case(&block.id_uuid)) {
            Identity::Unavailable
        } else if block.id_uuid.is_empty() {
            return None; // A filesystem with no UUID still works by its chosen path.
        } else {
            Identity::Live(block.id_uuid.clone())
        }
    } else if let Some(uuid) = vol.uuid {
        // Also works when the app is started with --no-drives.
        Identity::Live(uuid)
    } else {
        return None;
    };
    Some(Mount { at: vol.mount, root: vol.root, source: vol.source, identity })
}

/// Reconcile saved folders with mounted filesystems. Each result belongs
/// to the folder at the same position; None keeps an identified but absent
/// or ambiguous drive offline. Ordinary folders keep their given paths.
pub fn resolve(
    folders: &[PathBuf],
    bindings: &mut Bindings,
    roots: &[PathBuf],
    disks: &DisksState,
) -> Vec<Option<PathBuf>> {
    let mut places: BTreeSet<PathBuf> = folders.iter().filter_map(|f| media_mount(f, roots)).collect();
    for fs in disks.blocks.iter().filter_map(|b| b.filesystem.as_ref()) {
        for path in &fs.mount_points {
            let at = Path::new(path);
            if media_mount(at, roots).as_deref() == Some(at) {
                places.insert(at.to_owned());
            }
        }
    }
    let mounts = places.iter().filter_map(|at| mount_at(at, disks)).collect::<Vec<_>>();
    bindings.retain(|folder, _| folders.contains(folder));
    folders.iter().map(|folder| resolve_one(folder, bindings, roots, &mounts)).collect()
}

fn resolve_one(folder: &Path, bindings: &mut Bindings, roots: &[PathBuf], mounts: &[Mount]) -> Option<PathBuf> {
    let at = media_mount(folder, roots);
    let binding = match bindings.get(folder) {
        Some(binding) => binding,
        None => {
            let Some(old) = mounts.iter().find(|m| Some(&m.at) == at.as_ref()) else {
                return Some(folder.to_owned());
            };
            let uuid = match &old.identity {
                Identity::Live(uuid) => uuid,
                Identity::Detached(ids) => {
                    // Old settings named only a path. Adopt a new mount
                    // only with the old mount's filesystem identity.
                    let mut candidates = mounts.iter().filter_map(|m| match &m.identity {
                        Identity::Live(uuid)
                            if m.root == old.root && ids.iter().any(|id| id.eq_ignore_ascii_case(uuid)) =>
                        {
                            Some(uuid)
                        }
                        _ => None,
                    });
                    let first = candidates.next()?;
                    if candidates.any(|other| !other.eq_ignore_ascii_case(first)) {
                        return None;
                    }
                    first
                }
                Identity::Unavailable => return None,
            };
            let binding = VolumeFolder {
                uuid: uuid.clone(),
                root: old.root.clone(),
                relative: folder.strip_prefix(&old.at).ok()?.to_owned(),
            };
            let effective = current(&binding, at.as_deref(), mounts)?;
            bindings.insert(folder.to_owned(), binding);
            return Some(effective);
        }
    };
    current(binding, at.as_deref(), mounts)
}

fn current(binding: &VolumeFolder, original: Option<&Path>, mounts: &[Mount]) -> Option<PathBuf> {
    // Settings are persisted data. Joining an absolute path or '..' could
    // select a folder outside the filesystem the household chose.
    if binding.uuid.is_empty() || !binding.relative.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let mut matching = mounts
        .iter()
        .filter(|m| matches!(&m.identity, Identity::Live(uuid) if uuid.eq_ignore_ascii_case(&binding.uuid)));
    let first = matching.next()?;
    let mut selected = None;
    for m in std::iter::once(first).chain(matching) {
        if m.source != first.source {
            return None; // Two mounted block devices claim this UUID.
        }
        if m.root == binding.root && (selected.is_none() || Some(m.at.as_path()) == original) {
            selected = Some(m);
        }
    }
    Some(selected?.at.join(&binding.relative))
}

/// BTRFS_IOC_FS_INFO (linux/btrfs.h). The mounted fsid can be temporary
/// when a previously mounted copy is still around. Request the metadata
/// UUID too; on an ordinary filesystem it remains the on-disk UUID.
fn btrfs_ids(at: &Path) -> Vec<String> {
    #[repr(C)]
    struct FsInfo {
        max_id: u64,
        num_devices: u64,
        fsid: [u8; 16],
        geometry_and_checksum: [u8; 16],
        flags: u64,
        generation: u64,
        metadata_uuid: [u8; 16],
        reserved: [u8; 944],
    }
    const _: () = assert!(std::mem::size_of::<FsInfo>() == 1024);
    const METADATA_UUID: u64 = 1 << 2;
    let Ok(dir) = std::fs::File::open(at) else { return Vec::new() };
    // SAFETY: FsInfo is the kernel ABI of integer and byte fields. The
    // ioctl reads flags and fills this initialized, correctly sized buffer.
    let mut info: FsInfo = unsafe { std::mem::zeroed() };
    info.flags = METADATA_UUID;
    if unsafe { libc::ioctl(dir.as_raw_fd(), libc::_IOR::<FsInfo>(0x94, 31), &mut info) } != 0 {
        return Vec::new();
    }
    [info.fsid, info.metadata_uuid]
        .into_iter()
        .filter(|id| *id != [0; 16])
        .map(|id| {
            let h = format!("{:032x}", u128::from_be_bytes(id));
            format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live(at: &str, source: &str, uuid: &str) -> Mount {
        Mount { at: PathBuf::from(at), root: "/".into(), source: source.into(), identity: Identity::Live(uuid.into()) }
    }

    fn detached(at: &str, ids: &[&str]) -> Mount {
        Mount {
            at: at.into(),
            root: "/".into(),
            source: "<missing disk>".into(),
            identity: Identity::Detached(ids.iter().map(|s| s.to_string()).collect()),
        }
    }

    fn resolve_test(mounts: &[Mount], bindings: &mut Bindings) -> Option<PathBuf> {
        resolve_one(Path::new("/media/tv/drive/roms"), bindings, &["/media".into(), "/media/tv".into()], mounts)
    }

    #[test]
    fn a_path_only_setting_on_a_detached_btrfs_mount_follows_its_disk() {
        let old = detached("/media/tv/drive", &["temporary-uuid", "disk-uuid"]);
        let live = live("/media/tv/drive1", "/dev/sdb1", "disk-uuid");
        let mut bindings = Bindings::new();
        assert_eq!(resolve_test(&[old, live], &mut bindings), Some("/media/tv/drive1/roms".into()));
        let saved = bindings.get(Path::new("/media/tv/drive/roms")).unwrap();
        assert_eq!(
            (&*saved.uuid, saved.root.as_path(), saved.relative.as_path()),
            ("disk-uuid", Path::new("/"), Path::new("roms"))
        );
        let restored: Bindings = serde_json::from_slice(&serde_json::to_vec(&bindings).unwrap()).unwrap();
        assert_eq!(restored, bindings);
    }

    #[test]
    fn the_folder_follows_its_first_mount_even_if_another_disk_takes_its_name() {
        let mut bindings = Bindings::new();
        assert_eq!(
            resolve_test(&[live("/media/tv/drive", "/dev/sda1", "A")], &mut bindings),
            Some("/media/tv/drive/roms".into())
        );
        let replacement = || live("/media/tv/drive", "/dev/sda1", "B");
        assert_eq!(resolve_test(&[replacement()], &mut bindings), None);
        let returned = live("/media/tv/renamed", "/dev/sdd2", "a");
        assert_eq!(resolve_test(&[replacement(), returned], &mut bindings), Some("/media/tv/renamed/roms".into()));
        assert_eq!(resolve_test(&[], &mut bindings), None);
    }

    #[test]
    fn neither_a_similar_label_nor_another_subvolume_is_evidence() {
        let old = || detached("/media/tv/drive", &["A"]);
        let mut bindings = Bindings::new();
        assert_eq!(resolve_test(&[old(), live("/media/tv/drive1", "/dev/sdb1", "B")], &mut bindings), None);
        let mut different_root = live("/media/tv/drive1", "/dev/sdb1", "A");
        different_root.root = "/snapshot".into();
        assert_eq!(resolve_test(&[old(), different_root], &mut bindings), None);
        assert_eq!(resolve_test(&[detached("/media/tv/drive", &[])], &mut bindings), None);
        assert!(bindings.is_empty());
    }

    #[test]
    fn multiple_block_devices_with_the_same_uuid_are_ambiguous_even_at_the_saved_path() {
        let a = || live("/media/tv/drive", "/dev/sda1", "A");
        let b = || live("/media/tv/drive1", "/dev/sdb1", "A");
        let mut bindings = Bindings::new();
        assert_eq!(resolve_test(&[a(), b()], &mut bindings), None);
        assert!(bindings.is_empty());
        assert!(resolve_test(&[a()], &mut bindings).is_some());
        assert_eq!(resolve_test(&[a(), b()], &mut bindings), None);
        // Another mount of the same source and root is an alias. Prefer
        // the chosen mount when it's available.
        let alias = live("/media/tv/alias", "/dev/sda1", "A");
        assert_eq!(resolve_test(&[alias, a()], &mut bindings), Some("/media/tv/drive/roms".into()));
    }

    #[test]
    fn an_ordinary_folder_works_without_any_disk_service_and_paths_stay_volume_relative() {
        let home = Path::new("/home/tv/Games");
        let roots = [PathBuf::from("/media/tv")];
        let mut bindings = Bindings::new();
        assert_eq!(resolve(&[home.to_owned()], &mut bindings, &roots, &DisksState::default()), [Some(home.to_owned())]);
        let mount = live("/media/tv/drive", "/dev/sda1", "A");
        let whole = Path::new("/media/tv/drive");
        assert_eq!(resolve_one(whole, &mut bindings, &roots, std::slice::from_ref(&mount)), Some(whole.to_owned()));
        let id = bindings.get_mut(whole).unwrap();
        id.relative = "../another/Games".into();
        assert_eq!(resolve_one(whole, &mut bindings, &roots, &[mount]), None);
    }
}

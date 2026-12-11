//! The kernel's radio switches: `/dev/rfkill` events (read to follow them,
//! written to block or unblock every radio at once, which is airplane mode,
//! or one Bluetooth adapter's, which keeps it off across restarts) and
//! `/sys/class/rfkill` (read when the device can't be opened, and for the
//! switches' names).
//!
//! On a systemd system the seat's user may read and write `/dev/rfkill`
//! (udev's `uaccess` tag), so airplane mode needs no polkit prompt.

use super::model::{Radio, RadioKind};
use crate::error::{Error, Result};
use crate::service::Stop;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

pub(crate) const DEVICE: &str = "/dev/rfkill";
pub(crate) const SYSFS: &str = "/sys/class/rfkill";

const OP_ADD: u8 = 0;
const OP_DEL: u8 = 1;
const OP_CHANGE: u8 = 2;
const OP_CHANGE_ALL: u8 = 3;
const TYPE_ALL: u8 = 0;
/// `struct rfkill_event`'s first version; later ones only add bytes.
const EVENT_SIZE: usize = 8;

/// One `struct rfkill_event`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Event {
    pub index: u32,
    pub kind: u8,
    pub op: u8,
    pub soft: bool,
    pub hard: bool,
}

pub(crate) fn parse_event(bytes: &[u8]) -> Option<Event> {
    let index = u32::from_ne_bytes(bytes.get(0..4)?.try_into().ok()?);
    Some(Event {
        index,
        kind: *bytes.get(4)?,
        op: *bytes.get(5)?,
        soft: *bytes.get(6)? != 0,
        hard: *bytes.get(7)? != 0,
    })
}

/// The event that blocks (or unblocks) every radio.
pub(crate) fn block_all_event(blocked: bool) -> [u8; EVENT_SIZE] {
    let mut event = [0u8; EVENT_SIZE];
    event[4] = TYPE_ALL;
    event[5] = OP_CHANGE_ALL;
    event[6] = u8::from(blocked);
    event
}

/// Apply an event to the radios known so far.
pub(crate) fn apply(radios: &mut BTreeMap<u32, Radio>, event: Event) {
    match event.op {
        OP_ADD | OP_CHANGE => {
            radios.insert(
                event.index,
                Radio {
                    index: event.index,
                    kind: RadioKind::from_u8(event.kind),
                    soft_blocked: event.soft,
                    hard_blocked: event.hard,
                },
            );
        }
        OP_DEL => {
            radios.remove(&event.index);
        }
        _ => {}
    }
}

/// The event that blocks (or unblocks) one radio, if it is of this type.
pub(crate) fn block_one_event(index: u32, kind: u8, blocked: bool) -> [u8; EVENT_SIZE] {
    let mut event = [0u8; EVENT_SIZE];
    event[..4].copy_from_slice(&index.to_ne_bytes());
    event[4] = kind;
    event[5] = OP_CHANGE;
    event[6] = u8::from(blocked);
    event
}

/// Write events to the device in order, each in a write of its own as the
/// kernel reads them.
pub(crate) fn send(device: &Path, events: &[[u8; EVENT_SIZE]]) -> Result<()> {
    let mut file = std::fs::OpenOptions::new().write(true).open(device)?;
    for event in events {
        file.write_all(event)?;
    }
    Ok(())
}

/// The rfkill type of Bluetooth radios.
pub(crate) const TYPE_BLUETOOTH: u8 = 2;

/// Every Linux `RFKILL_TYPE_*` except `ALL` (0) and `BLUETOOTH` (2):
/// WLAN (1), UWB (3), WIMAX (4), WWAN (5), GPS (6), FM (7), NFC (8).
pub(crate) const NON_BT_TYPES: [u8; 7] = [1, 3, 4, 5, 6, 7, 8];

/// The event that blocks or unblocks every radio of one type (`TYPE_BLUETOOTH`).
pub(crate) fn block_type_event(kind: u8, blocked: bool) -> [u8; EVENT_SIZE] {
    let mut event = block_all_event(blocked);
    event[4] = kind;
    event
}

/// One rfkill switch as read from `/sys/class/rfkill/rfkillN`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SysfsRadio {
    pub name: String,
    pub radio: Radio,
    /// Stable parent device path (e.g. a USB/PCI device path under
    /// `/sys/devices/...`, excluding `/sys/devices/virtual`), when available.
    pub device_path: Option<String>,
    /// Optional controller address if exposed under `rfkillN/device/address`.
    pub address: Option<String>,
}

/// Whether an rfkill switch name identifies a specific Bluetooth HCI
/// controller (`hci0`, `hci1`, …) rather than a platform-wide switch.
pub(crate) fn is_hci_name(name: &str) -> bool {
    name.strip_prefix("hci").is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn stable_device_path(rfkill_dir: &Path) -> Option<String> {
    let canonical = std::fs::canonicalize(rfkill_dir.join("device")).ok()?;
    let mut path = canonical.as_path();
    // For Bluetooth controllers (`.../usb1/1-2/1-2:1.0/bluetooth/hci0`),
    // strip the dynamic `bluetooth/hciN` tail so re-enumeration keeps the
    // physical bus path stable.
    if path.file_name().and_then(|n| n.to_str()).is_some_and(is_hci_name)
        && path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some("bluetooth")
        && let Some(bus_dev) = path.parent().and_then(Path::parent)
    {
        path = bus_dev;
    }
    let display = path.to_string_lossy();
    if display == "/sys/devices/virtual" || display.starts_with("/sys/devices/virtual/") {
        return None;
    }
    Some(display.into_owned())
}

/// The radios, from sysfs (`rfkillN/{index,type,soft,hard}`).
pub(crate) fn read_sysfs(root: &Path) -> Vec<Radio> {
    read_sysfs_detailed(root).into_iter().map(|entry| entry.radio).collect()
}

/// The radios with the kernel's names for them (`rfkillN/name`: `phy0`,
/// and `hci0` for a Bluetooth controller's own switch), from sysfs.
pub(crate) fn read_sysfs_named(root: &Path) -> Vec<(String, Radio)> {
    read_sysfs_detailed(root).into_iter().map(|entry| (entry.name, entry.radio)).collect()
}

/// The radios with names and stable sysfs device identity from `/sys/class/rfkill`.
pub(crate) fn read_sysfs_detailed(root: &Path) -> Vec<SysfsRadio> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let read = |dir: &Path, name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    let mut radios: Vec<SysfsRadio> = entries
        .flatten()
        .filter_map(|entry| {
            let dir = entry.path();
            let index = read(&dir, "index").trim().parse().ok()?;
            let kind = match read(&dir, "type").trim() {
                "wlan" => RadioKind::Wlan,
                "bluetooth" => RadioKind::Bluetooth,
                "ultrawideband" => RadioKind::Uwb,
                "wimax" => RadioKind::Wimax,
                "wwan" => RadioKind::Wwan,
                "gps" => RadioKind::Gps,
                "fm" => RadioKind::Fm,
                "nfc" => RadioKind::Nfc,
                _ => RadioKind::Other,
            };
            let radio = Radio {
                index,
                kind,
                soft_blocked: read(&dir, "soft").trim() == "1",
                hard_blocked: read(&dir, "hard").trim() == "1",
            };
            let address = std::fs::read_to_string(dir.join("device/address"))
                .ok()
                .map(|s| s.trim().to_ascii_uppercase())
                .filter(|s| !s.is_empty());
            Some(SysfsRadio {
                name: read(&dir, "name").trim().to_owned(),
                radio,
                device_path: stable_device_path(&dir),
                address,
            })
        })
        .collect();
    radios.sort_by_key(|entry| entry.radio.index);
    radios
}

/// Follow `/dev/rfkill` on a thread until `stop`, calling `changed` with
/// all radios after each burst of events. Returns false (and starts
/// nothing) when the device can't be opened.
pub(crate) fn watch(device: PathBuf, stop: Stop, changed: impl Fn(Vec<Radio>) + Send + 'static) -> bool {
    use std::os::unix::fs::OpenOptionsExt;
    let Ok(mut file) = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&device) else {
        return false;
    };
    let stop_fd = stop.fd();
    let spawned = std::thread::Builder::new().name("aizome-sys rfkill".into()).spawn(move || {
        let mut radios = BTreeMap::new();
        let mut buf = [0u8; 64];
        while !stop.stopped() {
            let mut fds = [
                libc::pollfd { fd: stop_fd.as_ref().map_or(-1, |f| f.as_raw_fd()), events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: file.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            ];
            let timeout = if stop_fd.is_some() { -1 } else { 500 };
            // SAFETY: two valid pollfds for the duration of the call.
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
            if ready < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return;
            }
            if fds[0].revents != 0 || stop.stopped() {
                return;
            }
            if ready == 0 || fds[1].revents == 0 {
                continue;
            }
            let mut any = false;
            // Each read returns one event (of the kernel's size, which may
            // be larger than the first version's 8 bytes).
            loop {
                match file.read(&mut buf) {
                    Ok(n) if n >= EVENT_SIZE => {
                        if let Some(event) = parse_event(&buf[..n]) {
                            apply(&mut radios, event);
                            any = true;
                        }
                    }
                    Ok(0) => return,
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => return,
                }
            }
            if any {
                changed(radios.values().cloned().collect());
            }
        }
    });
    spawned.is_ok()
}

/// An error for an rfkill write the person isn't allowed to make.
pub(crate) fn is_permission(error: &Error) -> bool {
    matches!(error, Error::NotAuthorized(_) | Error::NotFound(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_round_trip() {
        let bytes = block_all_event(true);
        let event = parse_event(&bytes).unwrap();
        assert_eq!((event.kind, event.op, event.soft, event.hard), (TYPE_ALL, OP_CHANGE_ALL, true, false));
        assert_eq!(parse_event(&bytes[..5]), None);
    }

    #[test]
    fn events_track_radios() {
        let mut radios = BTreeMap::new();
        let event = |index, op, soft| Event { index, kind: 1, op, soft, hard: false };
        apply(&mut radios, event(2, OP_ADD, false));
        apply(&mut radios, event(3, OP_ADD, false));
        apply(&mut radios, event(2, OP_CHANGE, true));
        apply(&mut radios, event(3, OP_DEL, false));
        let radios: Vec<Radio> = radios.into_values().collect();
        assert_eq!(radios.len(), 1);
        assert!(radios[0].soft_blocked);
        assert_eq!(radios[0].kind, RadioKind::Wlan);
    }

    #[test]
    fn sysfs_radios() {
        let root = std::env::temp_dir().join(format!("aizome-sys-rfkill-{}", std::process::id()));
        let dir = root.join("rfkill0");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, value) in
            [("index", "0\n"), ("name", "hci0\n"), ("type", "bluetooth\n"), ("soft", "1\n"), ("hard", "0\n")]
        {
            std::fs::write(dir.join(name), value).unwrap();
        }
        let radios = read_sysfs(&root);
        let named = read_sysfs_named(&root);
        std::fs::remove_dir_all(&root).unwrap();
        let radio = Radio { index: 0, kind: RadioKind::Bluetooth, soft_blocked: true, hard_blocked: false };
        assert_eq!(named, [("hci0".to_owned(), radio.clone())]);
        assert_eq!(radios, [radio]);
    }

    #[test]
    fn blocking_writes_one_event() {
        let path = std::env::temp_dir().join(format!("aizome-sys-rfkill-dev-{}", std::process::id()));
        std::fs::write(&path, b"").unwrap();
        send(&path, &[block_all_event(true)]).unwrap();
        let written = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(written, block_all_event(true));
    }

    #[test]
    fn one_radio_is_blocked_by_its_index() {
        let bytes = block_one_event(7, TYPE_BLUETOOTH, true);
        let event = parse_event(&bytes).unwrap();
        assert_eq!((event.index, event.kind, event.op, event.soft), (7, TYPE_BLUETOOTH, OP_CHANGE, true));
    }
}

// SPDX-License-Identifier: MIT OR Apache-2.0
//! All calls are asynchronous, with bounded deadlines. Each session is pinned
//! to BlueZ's unique bus owner: a daemon restart cannot complete an old action
//! against a newly discovered device. Discovery belongs to our bus connection.
use crate::model::{ADAPTER, DEVICE, Objects, Snapshot};
use glib::variant::{ObjectPath, ToVariant};
use gtk::{gio, glib};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const RFKILL_DEVICE: &str = "/dev/rfkill";
const RFKILL_SYSFS: &str = "/sys/class/rfkill";
const RFKILL_TYPE_BLUETOOTH: u8 = 2;
const RFKILL_OP_CHANGE: u8 = 2;
const POWER_ON_TIMEOUT: Duration = Duration::from_secs(5);
const POWER_POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, PartialEq, Eq)]
struct RfkillSwitch {
    index: u32,
    name: String,
    soft: bool,
    hard: bool,
}

fn is_hci_name(name: &str) -> bool {
    name.strip_prefix("hci")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn read_bluetooth_switches(sysfs: &Path) -> Vec<RfkillSwitch> {
    let Ok(entries) = std::fs::read_dir(sysfs) else {
        return Vec::new();
    };
    let read = |dir: &Path, name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    let mut switches: Vec<RfkillSwitch> = entries
        .flatten()
        .filter_map(|entry| {
            let dir = entry.path();
            if read(&dir, "type").trim() != "bluetooth" {
                return None;
            }
            let index = read(&dir, "index").trim().parse().ok()?;
            Some(RfkillSwitch {
                index,
                name: read(&dir, "name").trim().to_owned(),
                soft: read(&dir, "soft").trim() == "1",
                hard: read(&dir, "hard").trim() == "1",
            })
        })
        .collect();
    switches.sort_by_key(|s| s.index);
    switches
}

fn rfkill_unblock_event(index: u32) -> [u8; 8] {
    let mut event = [0u8; 8];
    event[..4].copy_from_slice(&index.to_ne_bytes());
    event[4] = RFKILL_TYPE_BLUETOOTH;
    event[5] = RFKILL_OP_CHANGE;
    event[6] = 0;
    event
}

/// Unblock only the selected Bluetooth controller's own `hciN` switch, leaving
/// other disabled controllers and unrelated laptop-internal platform switches
/// (such as `tpacpi_bluetooth_sw`) alone while preserving hardware-switch
/// diagnostics for this controller.
fn unblock_selected_controller(device: &Path, sysfs: &Path, adapter_path: &str) -> Result<bool> {
    let adapter_name = adapter_path.rsplit('/').next().unwrap_or_default();
    let switches = read_bluetooth_switches(sysfs);
    let Some(own) = switches.iter().find(|s| s.name == adapter_name) else {
        return Ok(false);
    };
    if own.hard {
        return Err("Bluetooth is blocked by a hardware rfkill switch.".into());
    }
    if !own.soft {
        return Ok(false);
    }
    write_rfkill_events(device, &[rfkill_unblock_event(own.index)])?;
    Ok(true)
}

/// Only called if BlueZ itself rejects power-on with `Blocked` after the
/// controller's own `hciN` switch was unblocked: check non-`hciN` platform
/// switches for hardware block or lift soft-blocked platform switches.
fn try_unblock_platform_switches(device: &Path, sysfs: &Path) -> Result<bool> {
    let switches = read_bluetooth_switches(sysfs);
    let platform: Vec<&RfkillSwitch> = switches.iter().filter(|s| !is_hci_name(&s.name)).collect();
    if platform.iter().any(|s| s.hard) {
        return Err("Bluetooth is blocked by a hardware rfkill switch.".into());
    }
    let events: Vec<[u8; 8]> = platform
        .into_iter()
        .filter(|s| s.soft)
        .map(|s| rfkill_unblock_event(s.index))
        .collect();
    if events.is_empty() {
        return Ok(false);
    }
    write_rfkill_events(device, &events)?;
    Ok(true)
}

fn write_rfkill_events(device: &Path, events: &[[u8; 8]]) -> Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .open(device)
        .map_err(|e| format!("Could not unblock Bluetooth via rfkill: {e}"))?;
    for event in events {
        file.write_all(event)
            .map_err(|e| format!("Could not unblock Bluetooth via rfkill: {e}"))?;
    }
    Ok(())
}

pub const AGENT_PATH: &str = "/org/tatami/Bluetooth/agent";
pub type Result<T> = std::result::Result<T, String>;

pub struct Bluez {
    pub connection: gio::DBusConnection,
    pub owner: String,
    pub agent_ready: Cell<bool>,
    pub stopped: Cell<bool>,
    scan: RefCell<Option<String>>,
    rfkill_device: PathBuf,
    rfkill_sysfs: PathBuf,
}

impl Bluez {
    pub fn new(connection: gio::DBusConnection, owner: &str) -> Self {
        Self::with_rfkill(
            connection,
            owner,
            PathBuf::from(RFKILL_DEVICE),
            PathBuf::from(RFKILL_SYSFS),
        )
    }

    pub fn with_rfkill(
        connection: gio::DBusConnection,
        owner: &str,
        rfkill_device: PathBuf,
        rfkill_sysfs: PathBuf,
    ) -> Self {
        Self {
            connection,
            owner: owner.into(),
            agent_ready: Cell::new(false),
            stopped: Cell::new(false),
            scan: RefCell::new(None),
            rfkill_device,
            rfkill_sysfs,
        }
    }

    pub async fn call(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        parameters: glib::Variant,
        timeout: i32,
    ) -> Result<glib::Variant> {
        self.connection
            .call_future(
                Some(&self.owner),
                path,
                interface,
                method,
                Some(&parameters),
                None,
                gio::DBusCallFlags::NONE,
                timeout,
            )
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn read(&self) -> Result<Snapshot> {
        let result = self
            .call(
                "/",
                "org.freedesktop.DBus.ObjectManager",
                "GetManagedObjects",
                ().to_variant(),
                5000,
            )
            .await?;
        let (objects,) = result
            .get::<(Objects,)>()
            .ok_or("Bluetooth returned an invalid device list")?;
        Ok(Snapshot::parse(objects))
    }

    pub async fn register(&self) -> Result<()> {
        let path = ObjectPath::try_from(AGENT_PATH).unwrap();
        self.call(
            "/org/bluez",
            "org.bluez.AgentManager1",
            "RegisterAgent",
            (&path, "KeyboardDisplay").to_variant(),
            5000,
        )
        .await?;
        self.agent_ready.set(true);
        // Our agent is used for our own Pair calls without replacing the
        // desktop's default agent. Incoming pairing is deliberately not offered.
        Ok(())
    }

    pub async fn set(
        &self,
        path: &str,
        interface: &str,
        property: &str,
        value: glib::Variant,
    ) -> Result<()> {
        self.call(
            path,
            "org.freedesktop.DBus.Properties",
            "Set",
            (interface, property, value).to_variant(),
            5000,
        )
        .await
        .map(|_| ())
    }

    async fn set_with_timeout(
        &self,
        path: &str,
        interface: &str,
        property: &str,
        value: glib::Variant,
        timeout_ms: i32,
    ) -> Result<()> {
        self.call(
            path,
            "org.freedesktop.DBus.Properties",
            "Set",
            (interface, property, value).to_variant(),
            timeout_ms,
        )
        .await
        .map(|_| ())
    }

    async fn get_property_with_timeout<T: glib::variant::FromVariant>(
        &self,
        path: &str,
        interface: &str,
        property: &str,
        timeout_ms: i32,
    ) -> Result<T> {
        let reply = self
            .call(
                path,
                "org.freedesktop.DBus.Properties",
                "Get",
                (interface, property).to_variant(),
                timeout_ms,
            )
            .await?;
        let (variant,) = reply
            .get::<(glib::Variant,)>()
            .ok_or_else(|| format!("BlueZ returned an invalid {property} value"))?;
        variant
            .get::<T>()
            .ok_or_else(|| format!("BlueZ returned an unexpected {property} type"))
    }

    /// Switch `path` on or off. Turning on unblocks the selected controller's
    /// rfkill switch first (so an adapter switched off in Aizome can be turned
    /// back on in Tatami) without lifting other disabled controllers' blocks,
    /// while preserving physical hardware-switch errors and bounding all D-Bus
    /// round trips to one deadline.
    pub async fn set_powered(&self, path: &str, on: bool) -> Result<()> {
        if !on {
            return self.set(path, ADAPTER, "Powered", false.to_variant()).await;
        }
        let deadline = Instant::now() + POWER_ON_TIMEOUT;
        let remaining_ms = |d: Instant| -> Result<i32> {
            let rem = d
                .checked_duration_since(Instant::now())
                .filter(|r| !r.is_zero())
                .ok_or_else(|| "Timed out turning Bluetooth on.".to_owned())?;
            Ok(rem.as_millis().clamp(1, 5000) as i32)
        };
        let mut unblocked =
            unblock_selected_controller(&self.rfkill_device, &self.rfkill_sysfs, path)?;
        let mut platform_checked = false;
        let mut last_err = match self
            .set_with_timeout(
                path,
                ADAPTER,
                "Powered",
                true.to_variant(),
                remaining_ms(deadline)?,
            )
            .await
        {
            Ok(()) => return Ok(()),
            Err(e) if e.contains("org.bluez.Error.Busy") => e,
            Err(e) if e.contains("org.bluez.Error.Blocked") => {
                if !platform_checked {
                    platform_checked = true;
                    if try_unblock_platform_switches(&self.rfkill_device, &self.rfkill_sysfs)? {
                        unblocked = true;
                    }
                }
                if !unblocked {
                    return Err(e);
                }
                e
            }
            Err(e) => return Err(e),
        };
        let mut settled_retries: u8 = 0;
        loop {
            let state: String = self
                .get_property_with_timeout(path, ADAPTER, "PowerState", remaining_ms(deadline)?)
                .await
                .unwrap_or_default();
            let powered: bool = self
                .get_property_with_timeout(path, ADAPTER, "Powered", remaining_ms(deadline)?)
                .await?;
            match state.as_str() {
                "on" => return Ok(()),
                "off-enabling" | "on-disabling" => {}
                "off-blocked" => {
                    if !platform_checked {
                        platform_checked = true;
                        if try_unblock_platform_switches(&self.rfkill_device, &self.rfkill_sysfs)? {
                            unblocked = true;
                        }
                    }
                    if !unblocked {
                        return Err(last_err);
                    }
                }
                "" if powered => return Ok(()),
                _ if powered => return Ok(()),
                _ => {
                    if settled_retries >= 3 {
                        return Err(last_err);
                    }
                    settled_retries += 1;
                    match self
                        .set_with_timeout(
                            path,
                            ADAPTER,
                            "Powered",
                            true.to_variant(),
                            remaining_ms(deadline)?,
                        )
                        .await
                    {
                        Ok(()) => return Ok(()),
                        Err(e)
                            if e.contains("org.bluez.Error.Busy")
                                || (unblocked && e.contains("org.bluez.Error.Blocked")) =>
                        {
                            last_err = e;
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(last_err);
            };
            if remaining.is_zero() {
                return Err(last_err);
            }
            glib::timeout_future(POWER_POLL_INTERVAL.min(remaining)).await;
        }
    }

    pub async fn device(&self, path: &str, method: &str) -> Result<()> {
        let result = self
            .call(
                path,
                DEVICE,
                method,
                ().to_variant(),
                if method == "Pair" { 120_000 } else { 30_000 },
            )
            .await
            .map(|_| ());
        match result {
            Err(error)
                if (method == "Connect" && error.contains("org.bluez.Error.AlreadyConnected"))
                    || (method == "Disconnect"
                        && error.contains("org.bluez.Error.NotConnected"))
                    || (method == "Pair" && error.contains("org.bluez.Error.AlreadyExists")) =>
            {
                Ok(())
            }
            other => other,
        }
    }

    pub async fn remove(&self, adapter: &str, device: &str) -> Result<()> {
        let path = ObjectPath::try_from(device).map_err(|e| e.to_string())?;
        self.call(adapter, ADAPTER, "RemoveDevice", (path,).to_variant(), 5000)
            .await
            .map(|_| ())
    }

    /// Reconcile only our discovery session; never stop another client's scan
    /// or toggle global Discoverable/Pairable properties just by opening a window.
    pub fn observe(&self, snapshot: &Snapshot) {
        let active = self.scan.borrow().clone();
        if let Some(path) = active
            && !snapshot
                .adapters
                .iter()
                .any(|a| a.path == path && a.powered && a.discovering)
        {
            self.scan.borrow_mut().take();
        }
    }

    pub fn scanning(&self) -> bool {
        self.scan.borrow().is_some()
    }

    pub async fn scan(&self, adapter: Option<&str>) -> Result<()> {
        if self.scan.borrow().as_deref() == adapter {
            return Ok(());
        }
        let previous = self.scan.borrow_mut().take();
        if let Some(previous) = previous {
            let result = self
                .call(&previous, ADAPTER, "StopDiscovery", ().to_variant(), 5000)
                .await;
            if let Err(error) = result {
                // An adapter that went away or powered off already lost its session.
                if !error.contains("NotReady")
                    && !error.contains("UnknownObject")
                    && !error.contains("DoesNotExist")
                {
                    *self.scan.borrow_mut() = Some(previous);
                    return Err(error);
                }
            }
        }
        if let Some(path) = adapter.filter(|_| !self.stopped.get()) {
            let filter = HashMap::from([("Transport", "auto".to_variant())]);
            self.call(
                path,
                ADAPTER,
                "SetDiscoveryFilter",
                (filter,).to_variant(),
                5000,
            )
            .await?;
            self.call(path, ADAPTER, "StartDiscovery", ().to_variant(), 5000)
                .await?;
            *self.scan.borrow_mut() = Some(path.into());
        }
        Ok(())
    }

    pub async fn stop(&self) {
        self.stopped.set(true);
        let _ = self.scan(None).await;
        if self.agent_ready.replace(false) {
            let path = ObjectPath::try_from(AGENT_PATH).unwrap();
            let _ = self
                .call(
                    "/org/bluez",
                    "org.bluez.AgentManager1",
                    "UnregisterAgent",
                    (path,).to_variant(),
                    5000,
                )
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unblock_selected_controller_targets_only_selected_and_rejects_hard_block() {
        let dir = std::env::temp_dir().join(format!("tatami-bt-rfkill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sysfs = dir.join("sys");
        let dev = dir.join("rfkill");
        let write_sw = |idx: u32, name: &str, soft: bool, hard: bool| {
            let sw = sysfs.join(format!("rfkill{idx}"));
            std::fs::create_dir_all(&sw).unwrap();
            std::fs::write(sw.join("index"), format!("{idx}\n")).unwrap();
            std::fs::write(sw.join("name"), format!("{name}\n")).unwrap();
            std::fs::write(sw.join("type"), "bluetooth\n").unwrap();
            std::fs::write(sw.join("soft"), if soft { "1\n" } else { "0\n" }).unwrap();
            std::fs::write(sw.join("hard"), if hard { "1\n" } else { "0\n" }).unwrap();
        };
        write_sw(3, "hci0", true, false);
        write_sw(4, "hci1", true, false);
        write_sw(5, "tpacpi_bluetooth_sw", false, true);
        std::fs::write(&dev, b"").unwrap();
        // Hard-blocked laptop-internal switch must not reject an independent USB controller.
        assert!(unblock_selected_controller(&dev, &sysfs, "/org/bluez/hci0").unwrap());
        // Only index 3 (hci0) was unblocked; hci1 (index 4) and tpacpi (5) were untouched.
        assert_eq!(std::fs::read(&dev).unwrap(), rfkill_unblock_event(3));

        // Hardware block on hci0 fails with rfkill diagnostic without writing.
        write_sw(3, "hci0", true, true);
        std::fs::write(&dev, b"").unwrap();
        let err = unblock_selected_controller(&dev, &sysfs, "/org/bluez/hci0").unwrap_err();
        assert!(err.contains("rfkill"), "{err}");
        assert!(std::fs::read(&dev).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

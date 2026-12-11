//! Networks, through NetworkManager's D-Bus API.
//!
//! [`Network`] follows NetworkManager's `ObjectManager` (devices, access
//! points, active connections, IP configurations, saved profiles), so the
//! [`NetworkState`] snapshot is always current without polling. Wi-Fi
//! networks come grouped by name with their strength, security, bands and
//! whether they're known or connected.
//!
//! Actions:
//! - Wi-Fi, mobile and networking switches; **airplane mode** blocks every
//!   radio through `/dev/rfkill` (Wi-Fi, Bluetooth, mobile, as the hardware
//!   key does), falling back, when rfkill can't be written, to
//!   NetworkManager's Wi-Fi and mobile switches and BlueZ's adapters
//!   (those on are switched on again after, kept in
//!   [`RadioPaths::fallback`] meanwhile);
//! - scan; join a network (with a password, enterprise credentials, or a
//!   hidden one by name); disconnect; forget; auto-connect; metered;
//! - VPN and WireGuard: activate, deactivate, import a `.conf` / `.ovpn`
//!   file (through `nmcli connection import`, which runs the VPN plugin's
//!   importer);
//! - a hotspot sharing this machine's connection.
//!
//! This client does not register a secret agent: the independent
//! `aizome-network-agent` session service handles NetworkManager's later
//! credential requests, including keyring and VPN authentication.
//! Passwords supplied here go into the profile when joining (owned by
//! the system, readable by root only), and a new
//! profile that fails to join is removed again, so a mistyped password
//! leaves nothing behind. A saved network joined with a new password gets
//! it in memory first and keeps it only once joining works.
//!
//! Needs NetworkManager on the system bus (`networking.networkmanager.enable`).
//! Changing system connections asks polkit; NixOS's NetworkManager allows
//! the active session's user (in the `networkmanager` group, or through
//! polkit's `org.freedesktop.NetworkManager.*` actions).

mod model;
mod profile;
pub(crate) mod rfkill;

pub use profile::{IPV6_METHODS, Profile, read_profile};

pub use model::{
    AccessPoint, ActiveConnection, ActiveState, Band, ConnectionKind, ConnectionSettings, Connectivity, Details,
    Device, DeviceKind, DeviceState, Enterprise, IpConfig, Ipv4Method, Metered, NetworkState, NmState, Proxy, Radio,
    RadioKind, SavedConnection, Security, WifiNetwork, bars, describe_reason, signal_icon, ssid_name,
};

use crate::bus::{self, Bus, Event, Objects, Opts, PropsExt, signals_from};
use crate::error::{Error, Result};
use crate::service::{Model, Stop, Task, Wake, lock, service_handle};
use model::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

/// How long joining a network may take before giving up.
const JOIN_TIMEOUT: Duration = Duration::from_secs(45);

/// Where the radio switches are; tests point these elsewhere.
#[derive(Clone, Debug)]
pub struct RadioPaths {
    /// `/dev/rfkill`.
    pub device: PathBuf,
    /// `/sys/class/rfkill`.
    pub sysfs: PathBuf,
    /// Airplane mode turned on without rfkill (NetworkManager's radios and
    /// BlueZ's adapters switched off instead): the adapters it switched off,
    /// one per line, to switch on again. Gone while it's off.
    pub fallback: PathBuf,
    /// The Bluetooth radio switches that were off already when airplane
    /// mode went on (their names, one per line), to leave off when it ends.
    /// Kept across restarts, as the radios' blocks are.
    pub bluetooth_off: PathBuf,
}

impl Default for RadioPaths {
    fn default() -> RadioPaths {
        let dir = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        let runtime = dir("XDG_RUNTIME_DIR").unwrap_or_else(std::env::temp_dir);
        let state = dir("XDG_STATE_HOME")
            .or_else(|| dir("HOME").map(|home| home.join(".local/state")))
            .unwrap_or_else(|| runtime.clone());
        RadioPaths {
            device: rfkill::DEVICE.into(),
            sysfs: rfkill::SYSFS.into(),
            fallback: runtime.join("aizome-airplane-mode"),
            bluetooth_off: state.join("aizome/airplane-mode-bluetooth-off"),
        }
    }
}

/// BlueZ, for airplane mode without rfkill.
const BLUEZ: &str = "org.bluez";
const IFACE_ADAPTER: &str = "org.bluez.Adapter1";

/// BlueZ's adapters that are on.
fn bluetooth_on(bus: &Bus) -> Vec<String> {
    match Objects::load(bus, BLUEZ, "/") {
        Ok(objects) => {
            objects.with(IFACE_ADAPTER).filter(|(_, p)| p.bool("Powered")).map(|(path, _)| path.to_owned()).collect()
        }
        Err(_) => Vec::new(),
    }
}

/// Airplane mode where rfkill can't be written: NetworkManager's Wi-Fi and
/// mobile radios, and BlueZ's adapters (those on, kept in `fallback` to
/// switch on again when it ends).
fn airplane_without_rfkill(bus: &Bus, fallback: &Path, on: bool) -> Result<()> {
    bus.set(NM, NM_PATH, NM, "WirelessEnabled", !on)?;
    // Mobile broadband, where NetworkManager has it.
    if let Err(e) = bus.set(NM, NM_PATH, NM, "WwanEnabled", !on) {
        log::debug!("aizome-sys: airplane mode: mobile broadband: {e}");
    }
    if on {
        let adapters = bluetooth_on(bus);
        for a in &adapters {
            if let Err(e) = bus.set(BLUEZ, a, IFACE_ADAPTER, "Powered", false) {
                log::warn!("aizome-sys: airplane mode: switching {a} off: {e}");
            }
        }
        std::fs::write(fallback, adapters.join("\n"))?;
    } else {
        let adapters = std::fs::read_to_string(fallback).unwrap_or_default();
        for a in adapters.lines().filter(|l| !l.trim().is_empty()) {
            if let Err(e) = bus.set(BLUEZ, a.trim(), IFACE_ADAPTER, "Powered", true) {
                log::warn!("aizome-sys: airplane mode: switching {a} on: {e}");
            }
        }
        let _ = std::fs::remove_file(fallback);
    }
    Ok(())
}

/// Stable identity of a Bluetooth rfkill switch so restoring airplane mode
/// keeps the right controller off even if USB controllers enumerate in a
/// different `hciN` order across a reboot.
#[derive(Clone, Debug, PartialEq, Eq)]
struct BtIdentity {
    mac: Option<String>,
    dev: Option<String>,
    name: Option<String>,
}

impl BtIdentity {
    fn from_switch(sw: &rfkill::SysfsRadio, bluez_addrs: &HashMap<String, String>) -> Self {
        let mac = bluez_addrs.get(&sw.name).cloned().or_else(|| sw.address.clone());
        let dev = sw.device_path.clone();
        let name = (!sw.name.is_empty()).then(|| sw.name.clone());
        Self { mac, dev, name }
    }

    fn format(&self) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(mac) = &self.mac {
            parts.push(format!("mac:{mac}"));
        }
        if let Some(dev) = &self.dev {
            parts.push(format!("dev:{dev}"));
        }
        if parts.is_empty() {
            // Only static non-hci platform switch names (e.g. `tpacpi_bluetooth_sw`)
            // can safely match by name; bare `hciN` names can swap across re-enumeration.
            let name = self.name.as_deref().filter(|n| !rfkill::is_hci_name(n))?;
            parts.push(format!("name:{name}"));
        }
        Some(parts.join("|"))
    }

    fn parse(line: &str) -> Option<Self> {
        let line = line.trim();
        if line.is_empty() || line == "airplane=1" {
            return None;
        }
        let mut id = Self { mac: None, dev: None, name: None };
        if line.contains(':') {
            for part in line.split('|') {
                if let Some(v) = part.strip_prefix("mac:").filter(|v| !v.is_empty()) {
                    id.mac = Some(v.to_ascii_uppercase());
                } else if let Some(v) = part.strip_prefix("dev:").filter(|v| !v.is_empty()) {
                    id.dev = Some(v.to_owned());
                } else if let Some(v) = part.strip_prefix("name:").filter(|v| !v.is_empty()) {
                    id.name = Some(v.to_owned());
                }
            }
        } else {
            // Backwards compatibility with legacy bare `hciN` records.
            id.name = Some(line.to_owned());
        }
        (id.mac.is_some() || id.dev.is_some() || id.name.is_some()).then_some(id)
    }

    /// Match a saved entry against a live switch. When stable identity
    /// (`mac` or `dev`) was recorded, never fall back to a bare `hciN` name
    /// match against a different controller.
    fn matches(&self, live: &Self) -> bool {
        if let (Some(a), Some(b)) = (&self.mac, &live.mac) {
            return a.eq_ignore_ascii_case(b);
        }
        if let (Some(a), Some(b)) = (&self.dev, &live.dev) {
            return a == b;
        }
        if self.mac.is_none()
            && self.dev.is_none()
            && let (Some(a), Some(b)) = (&self.name, &live.name)
        {
            return a == b;
        }
        false
    }
}

/// Live BlueZ adapter addresses keyed by controller basename (`hci0` -> `AA:BB:...`).
/// Checks `bus.owner(BLUEZ)` first so reading never D-Bus-activates a stopped BlueZ.
fn bluez_addresses(bus: Option<&Bus>) -> HashMap<String, String> {
    let Some(bus) = bus else { return HashMap::new() };
    let Some(owner) = bus.owner(BLUEZ) else { return HashMap::new() };
    let Ok(objects) = Objects::load(bus, &owner, "/") else { return HashMap::new() };
    objects
        .with(IFACE_ADAPTER)
        .filter_map(|(path, props)| {
            let name = path.rsplit('/').next()?.to_owned();
            let addr = props.str("Address").trim().to_ascii_uppercase();
            (!name.is_empty() && !addr.is_empty()).then_some((name, addr))
        })
        .collect()
}

/// Write the explicit airplane-mode record atomically (header `airplane=1`
/// plus one line per Bluetooth switch that was already soft-blocked).
fn write_airplane_record(path: &Path, off: &[BtIdentity]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut lines = Vec::with_capacity(off.len() + 1);
    lines.push("airplane=1".to_owned());
    for entry in off {
        if let Some(formatted) = entry.format() {
            lines.push(formatted);
        }
    }
    let body = format!("{}\n", lines.join("\n"));
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, path)
}

fn read_airplane_record(path: &Path) -> Option<Vec<BtIdentity>> {
    let text = std::fs::read_to_string(path).ok()?;
    Some(text.lines().filter_map(BtIdentity::parse).collect())
}

/// Process-wide lock shared by [`Network`] and [`crate::bluetooth::Bluetooth`]
/// when reading or mutating the airplane-mode record.
static AIRPLANE_LOCK: Mutex<()> = Mutex::new(());

/// Serialize airplane-mode transitions across threads and processes (e.g.
/// Settings and `aizome-shell`).
fn with_airplane_lock<T>(record_path: &Path, work: impl FnOnce() -> T) -> T {
    use std::os::fd::AsRawFd;
    let _guard = lock(&AIRPLANE_LOCK);
    let lock_path = record_path.with_extension("lock");
    let _file_lock = (|| -> Option<std::fs::File> {
        if let Some(dir) = lock_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let file = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(&lock_path).ok()?;
        // SAFETY: valid open fd for flock.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        (rc == 0).then_some(file)
    })();
    work()
}

/// Remove the explicit airplane-mode record when the user turns a radio back on
/// directly (breaking out of airplane mode), so a later manual Bluetooth Off
/// does not resurrect the stale entry record.
pub(crate) fn clear_airplane_record(record_path: &Path) {
    with_airplane_lock(record_path, || {
        let _ = std::fs::remove_file(record_path);
    });
}

/// If an explicit airplane-mode record is currently present (e.g. after an
/// external rfkill unblock), add `adapter` to the record's off-list when the
/// user switches that adapter off so exiting airplane mode keeps it off.
pub(crate) fn record_bluetooth_off_if_airplane(record_path: &Path, sysfs: &Path, adapter: &str, bus: Option<&Bus>) {
    with_airplane_lock(record_path, || {
        let Some(mut off) = read_airplane_record(record_path) else { return };
        let adapter_name = adapter.rsplit('/').next().unwrap_or_default();
        let switches = rfkill::read_sysfs_detailed(sysfs);
        let Some(sw) = switches.iter().find(|s| s.radio.kind == RadioKind::Bluetooth && s.name == adapter_name) else {
            return;
        };
        let addrs = bluez_addresses(bus);
        let id = BtIdentity::from_switch(sw, &addrs);
        if id.format().is_some() && !off.iter().any(|existing| existing.matches(&id)) {
            off.push(id);
            let _ = write_airplane_record(record_path, &off);
        }
    });
}

/// Whether airplane mode is on: explicitly entered through rfkill (while
/// radios remain blocked), through the no-rfkill fallback, or every radio is
/// blocked by a hardware switch. Independent soft-blocks of Wi-Fi and
/// Bluetooth do not manufacture airplane mode.
fn airplane(radios: &[Radio], fallback: &Path, record: &Path, wifi_enabled: bool) -> bool {
    if record.exists() {
        return radios.is_empty() || radios.iter().all(|r| r.soft_blocked || r.hard_blocked);
    }
    if !wifi_enabled && fallback.exists() {
        return true;
    }
    !radios.is_empty() && radios.iter().all(|r| r.hard_blocked)
}

/// NetworkManager: devices, Wi-Fi, VPNs.
pub struct Network {
    bus: Option<Bus>,
    model: Arc<Model<NetworkState>>,
    radios: RadioPaths,
    stop: Stop,
}

service_handle!(Network, NetworkState);

impl Network {
    /// Follow NetworkManager on the system bus.
    pub fn new(wake: Wake) -> Network {
        match Bus::system() {
            Ok(bus) => Network::with_bus(bus, wake, RadioPaths::default()),
            Err(error) => {
                log::info!("aizome-sys: no system bus for NetworkManager: {error}");
                Network {
                    bus: None,
                    model: Arc::new(Model::new(NetworkState::default(), wake)),
                    radios: RadioPaths::default(),
                    stop: Stop::default(),
                }
            }
        }
    }

    /// Follow NetworkManager on `bus`, with the radio switches at `radios`.
    pub fn with_bus(bus: Bus, wake: Wake, radios: RadioPaths) -> Network {
        let model = Arc::new(Model::new(NetworkState::default(), wake));
        let stop = Stop::default();
        let shared_radios = Arc::new(Mutex::new(rfkill::read_sysfs(&radios.sysfs)));

        // Radio switches change without NetworkManager saying so (the
        // Bluetooth one, for instance): follow /dev/rfkill too.
        {
            let shared = shared_radios.clone();
            let model = model.clone();
            let fallback = radios.fallback.clone();
            let bluetooth_off = radios.bluetooth_off.clone();
            rfkill::watch(radios.device.clone(), stop.clone(), move |now| {
                *lock(&shared) = now.clone();
                if model.get().available {
                    model.update(|state| {
                        state.airplane_mode = airplane(&now, &fallback, &bluetooth_off, state.wifi_enabled);
                        state.radios = now;
                    });
                }
            });
        }

        let mut follower = Follower {
            objects: Objects::default(),
            settings: HashMap::new(),
            radios: shared_radios,
            fallback: radios.fallback.clone(),
            bluetooth_off: radios.bluetooth_off.clone(),
            model: model.clone(),
            dirty: false,
            present: false,
        };
        bus::follow(bus.clone(), NM, vec![signals_from(NM)], false, stop.clone(), move |bus, event| {
            follower.handle(bus, event)
        });
        Network { bus: Some(bus), model, radios, stop }
    }

    /// Whether NetworkManager is running.
    pub fn available(&self) -> bool {
        self.model.get().available
    }

    fn task<T: Send + 'static>(&self, work: impl FnOnce(&Bus) -> Result<T> + Send + 'static) -> Task<T> {
        bus::spawn(&self.bus, "NetworkManager", self.model.wake(), work)
    }

    /// Turn Wi-Fi on or off.
    pub fn set_wifi_enabled(&self, on: bool) -> Task<()> {
        let record = self.radios.bluetooth_off.clone();
        self.task(move |bus| {
            bus.set(NM, NM_PATH, NM, "WirelessEnabled", on)?;
            if on {
                clear_airplane_record(&record);
            }
            Ok(())
        })
    }

    /// Turn mobile broadband on or off.
    pub fn set_wwan_enabled(&self, on: bool) -> Task<()> {
        let record = self.radios.bluetooth_off.clone();
        self.task(move |bus| {
            bus.set(NM, NM_PATH, NM, "WwanEnabled", on)?;
            if on {
                clear_airplane_record(&record);
            }
            Ok(())
        })
    }

    /// Turn networking as a whole on or off.
    pub fn set_networking_enabled(&self, on: bool) -> Task<()> {
        self.task(move |bus| bus.call_with(Opts::ACTION, NM, NM_PATH, NM, "Enable", &(on,)))
    }

    /// Airplane mode: block (or unblock) every radio through rfkill; where
    /// rfkill can't be written, switch NetworkManager's Wi-Fi and mobile
    /// radios and BlueZ's adapters off instead (and those back on after).
    ///
    /// Bluetooth that was off already when airplane mode went on stays off
    /// when it ends (only radios that should return are unblocked, so off
    /// Bluetooth adapters receive no transient unblock). Repeated `false`
    /// calls are idempotent no-ops.
    pub fn set_airplane_mode(&self, on: bool) -> Task<()> {
        let RadioPaths { device, sysfs, fallback, bluetooth_off } = self.radios.clone();
        let wake = self.model.wake();
        let bus = self.bus.clone();
        let model = self.model.clone();
        Task::spawn("airplane mode", &wake, move || {
            with_airplane_lock(&bluetooth_off, || {
                let sysfs_readable = std::fs::read_dir(&sysfs).is_ok();
                let switches = rfkill::read_sysfs_detailed(&sysfs);
                if on {
                    // Record off Bluetooth switches BEFORE mutating rfkill so a
                    // crash or concurrent exit cannot lose them. Preserve an
                    // existing record if already in airplane mode with all
                    // radios still blocked; refresh it if radios were unblocked
                    // externally.
                    let had_record = bluetooth_off.exists();
                    let any_unblocked = switches.iter().any(|s| !s.radio.soft_blocked && !s.radio.hard_blocked);
                    let (off, wrote_record) = if !had_record || any_unblocked {
                        let addrs = bluez_addresses(bus.as_ref());
                        let off: Vec<BtIdentity> = switches
                            .iter()
                            .filter(|s| s.radio.kind == RadioKind::Bluetooth && s.radio.soft_blocked)
                            .map(|s| BtIdentity::from_switch(s, &addrs))
                            .filter(|id| id.format().is_some())
                            .collect();
                        if let Err(e) = write_airplane_record(&bluetooth_off, &off) {
                            return Err(Error::Failed(format!("could not save airplane mode state: {e}")));
                        }
                        (off, !had_record)
                    } else {
                        (read_airplane_record(&bluetooth_off).unwrap_or_default(), false)
                    };
                    // When no Bluetooth controller needs to stay off, use
                    // OP_CHANGE_ALL(ALL, 1) (and OP_CHANGE_ALL(ALL, 0) on exit)
                    // so global kernel defaults stay symmetric. When a Bluetooth
                    // controller is already off, avoid poisoning the kernel's
                    // global Bluetooth default (`rfkill_global_states[BT]`) so
                    // newly attached USB Bluetooth radios are not stranded
                    // blocked after airplane mode exits.
                    let events: Vec<[u8; 8]> = if off.is_empty() {
                        vec![rfkill::block_all_event(true)]
                    } else {
                        let mut ev: Vec<[u8; 8]> =
                            rfkill::NON_BT_TYPES.iter().map(|&t| rfkill::block_type_event(t, true)).collect();
                        for s in switches.iter().filter(|s| s.radio.kind == RadioKind::Bluetooth) {
                            ev.push(rfkill::block_one_event(s.radio.index, rfkill::TYPE_BLUETOOTH, true));
                        }
                        ev
                    };
                    match rfkill::send(&device, &events) {
                        Ok(()) => {
                            model.update(|s| s.airplane_mode = true);
                            Ok(())
                        }
                        Err(error) if rfkill::is_permission(&error) => {
                            if wrote_record {
                                let _ = std::fs::remove_file(&bluetooth_off);
                            }
                            let bus = bus.ok_or_else(|| Error::Unavailable("NetworkManager".into()))?;
                            airplane_without_rfkill(&bus, &fallback, true)?;
                            model.update(|s| s.airplane_mode = true);
                            Ok(())
                        }
                        Err(error) => {
                            if wrote_record {
                                let _ = std::fs::remove_file(&bluetooth_off);
                            }
                            Err(error)
                        }
                    }
                } else {
                    let saved_off = read_airplane_record(&bluetooth_off);
                    let has_fallback = fallback.exists();
                    // Idempotent exit: if airplane mode was not explicitly
                    // entered, do nothing so independent radio blocks stay intact.
                    if saved_off.is_none() && !has_fallback {
                        return Ok(());
                    }
                    if let Some(off) = saved_off {
                        let events: Vec<[u8; 8]> = if off.is_empty() {
                            vec![rfkill::block_all_event(false)]
                        } else {
                            if !sysfs_readable {
                                return Err(Error::Failed(format!(
                                    "cannot read {} to preserve off Bluetooth radios on airplane-mode exit",
                                    sysfs.display()
                                )));
                            }
                            let addrs = bluez_addresses(bus.as_ref());
                            let mut ev: Vec<[u8; 8]> =
                                rfkill::NON_BT_TYPES.iter().map(|&t| rfkill::block_type_event(t, false)).collect();
                            for s in switches.iter().filter(|s| s.radio.kind == RadioKind::Bluetooth) {
                                let id = BtIdentity::from_switch(s, &addrs);
                                if !off.iter().any(|saved| saved.matches(&id)) {
                                    ev.push(rfkill::block_one_event(s.radio.index, rfkill::TYPE_BLUETOOTH, false));
                                }
                            }
                            ev
                        };
                        if !events.is_empty() {
                            match rfkill::send(&device, &events) {
                                Ok(()) => {}
                                Err(error) if rfkill::is_permission(&error) => {
                                    let bus = bus.ok_or_else(|| Error::Unavailable("NetworkManager".into()))?;
                                    airplane_without_rfkill(&bus, &fallback, false)?;
                                    let _ = std::fs::remove_file(&bluetooth_off);
                                    model.update(|s| {
                                        s.airplane_mode = airplane(&s.radios, &fallback, &bluetooth_off, s.wifi_enabled)
                                    });
                                    return Ok(());
                                }
                                Err(error) => return Err(error),
                            }
                        }
                        let _ = std::fs::remove_file(&bluetooth_off);
                    }
                    // Turned off through rfkill after the fallback: what the
                    // fallback switched off comes back too.
                    if has_fallback && let Some(bus) = &bus {
                        airplane_without_rfkill(bus, &fallback, false)?;
                    }
                    model.update(|s| s.airplane_mode = airplane(&s.radios, &fallback, &bluetooth_off, s.wifi_enabled));
                    Ok(())
                }
            })
        })
    }

    /// Ask every Wi-Fi device to scan; results arrive in later snapshots.
    /// NetworkManager refuses scans in quick succession, which is not an
    /// error here.
    pub fn scan(&self) -> Task<()> {
        let devices: Vec<String> = self
            .snapshot()
            .devices
            .iter()
            .filter(|d| d.kind == DeviceKind::Wifi && d.managed)
            .map(|d| d.path.clone())
            .collect();
        self.task(move |bus| {
            for device in devices {
                let options: HashMap<&str, Value> = HashMap::new();
                match bus.call_with::<_, ()>(Opts::ACTION, NM, &device, IFACE_WIRELESS, "RequestScan", &(options,)) {
                    Ok(()) => {}
                    Err(Error::DBus { name, .. }) if name.ends_with("NotAllowed") => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        })
    }

    /// Join a network in range: through its saved connection when it has
    /// one (with `password` replacing the saved one if given), otherwise
    /// with a new connection secured as the network advertises. Waits
    /// until the connection is up; a refused password ends in
    /// [`Error::Rejected`].
    pub fn connect(&self, network: &WifiNetwork, password: Option<&str>) -> Task<()> {
        let network = network.clone();
        let password = password.map(str::to_owned);
        let saved = network.connection.as_ref().and_then(|uuid| self.snapshot().connection(uuid).cloned());
        self.task(move |bus| match saved {
            Some(saved) => match password {
                None => activate_and_wait(bus, &saved.path, &network.device, &network.best_access_point),
                Some(password) => {
                    let (group, key) = secret_key(Security::from_key_mgmt(saved.key_mgmt.as_deref()));
                    rejoin(bus, &saved, group, key, &password, &network.device, &network.best_access_point)
                }
            },
            None => {
                if network.security.is_enterprise() {
                    return Err(Error::InvalidArgument("This network needs a username: use connect_enterprise".into()));
                }
                if network.security.needs_password() && password.as_deref().is_none_or(str::is_empty) {
                    return Err(Error::InvalidArgument("This network needs a password".into()));
                }
                let settings = wifi_settings(&network.ssid_bytes, network.security, password.as_deref(), None, false);
                add_and_wait(bus, settings, &network.device, &network.best_access_point)
            }
        })
    }

    /// Join an enterprise (802.1X) network with a username and password.
    /// A saved profile takes the new account in memory first and keeps it
    /// only once joining works (as a new password does, [`Self::connect`]):
    /// a refused account leaves the saved profile as it was.
    pub fn connect_enterprise(&self, network: &WifiNetwork, credentials: Enterprise) -> Task<()> {
        let network = network.clone();
        let saved = network.connection.as_ref().and_then(|uuid| self.snapshot().connection(uuid).cloned());
        self.task(move |bus| {
            let settings = wifi_settings(&network.ssid_bytes, Security::Enterprise, None, Some(&credentials), false);
            match &saved {
                Some(saved) => rejoin_with(
                    bus,
                    saved,
                    |current| enterprise_account(current, &settings),
                    &network.device,
                    &network.best_access_point,
                ),
                None => add_and_wait(bus, settings, &network.device, &network.best_access_point),
            }
        })
    }

    /// Join a hidden network by name.
    pub fn connect_hidden(&self, ssid: &str, security: Security, password: Option<&str>) -> Task<()> {
        let ssid = ssid.to_owned();
        let password = password.map(str::to_owned);
        let device = self.snapshot().wifi_device().map(|d| d.path.clone());
        self.task(move |bus| {
            if ssid.is_empty() || ssid.len() > 32 {
                return Err(Error::InvalidArgument("A network name has 1 to 32 bytes".into()));
            }
            if security.is_enterprise() {
                return Err(Error::InvalidArgument("Use connect_hidden_enterprise".into()));
            }
            let device = device.ok_or_else(|| Error::NotFound("No Wi-Fi device".into()))?;
            let settings = wifi_settings(ssid.as_bytes(), security, password.as_deref(), None, true);
            add_and_wait(bus, settings, &device, "/")
        })
    }

    /// Join a hidden enterprise network by name.
    pub fn connect_hidden_enterprise(&self, ssid: &str, credentials: Enterprise) -> Task<()> {
        let ssid = ssid.to_owned();
        let device = self.snapshot().wifi_device().map(|d| d.path.clone());
        self.task(move |bus| {
            let device = device.ok_or_else(|| Error::NotFound("No Wi-Fi device".into()))?;
            let settings = wifi_settings(ssid.as_bytes(), Security::Enterprise, None, Some(&credentials), true);
            add_and_wait(bus, settings, &device, "/")
        })
    }

    /// Bring up a saved connection (Wi-Fi, wired, VPN, WireGuard) and wait
    /// until it is up.
    pub fn activate(&self, uuid: &str) -> Task<()> {
        let uuid = uuid.to_owned();
        self.task(move |bus| {
            let path = connection_path(bus, &uuid)?;
            activate_and_wait(bus, &path, "/", "/")
        })
    }

    /// Take down an active connection.
    pub fn deactivate(&self, uuid: &str) -> Task<()> {
        let active = self.snapshot().active_connection(uuid).map(|a| a.path.clone());
        let uuid = uuid.to_owned();
        self.task(move |bus| {
            let active = active.ok_or_else(|| Error::NotFound(format!("{uuid} is not active")))?;
            let active = ObjectPath::try_from(active.as_str())?;
            bus.call_with(Opts::ACTION, NM, NM_PATH, NM, "DeactivateConnection", &(active,))
        })
    }

    /// Disconnect a device; it stays down until asked to connect again
    /// (no auto-connect), as a "Disconnect" button means.
    pub fn disconnect_device(&self, device_path: &str) -> Task<()> {
        let device = device_path.to_owned();
        self.task(move |bus| bus.call_with(Opts::ACTION, NM, &device, IFACE_DEVICE, "Disconnect", &()))
    }

    /// Delete a saved connection.
    pub fn forget(&self, uuid: &str) -> Task<()> {
        let uuid = uuid.to_owned();
        self.task(move |bus| {
            let path = connection_path(bus, &uuid)?;
            forget_paths(bus, &[path])
        })
    }

    /// Delete every saved connection for a Wi-Fi network.
    pub fn forget_network(&self, ssid: &str) -> Task<()> {
        let paths: Vec<String> =
            self.snapshot().saved_wifi().filter(|c| c.ssid.as_deref() == Some(ssid)).map(|c| c.path.clone()).collect();
        self.task(move |bus| forget_paths(bus, &paths))
    }

    /// Whether a saved connection joins by itself.
    pub fn set_autoconnect(&self, uuid: &str, on: bool) -> Task<()> {
        let uuid = uuid.to_owned();
        self.task(move |bus| update_setting(bus, &uuid, "connection", "autoconnect", Value::from(on)))
    }

    /// Mark a saved connection metered (or not, or automatic).
    pub fn set_metered(&self, uuid: &str, metered: Metered) -> Task<()> {
        let uuid = uuid.to_owned();
        self.task(move |bus| update_setting(bus, &uuid, "connection", "metered", Value::from(metered.setting())))
    }

    /// How a saved connection gets its IPv4 address: automatically (DHCP)
    /// or fixed ones; reconnect it for the change to take effect.
    pub fn set_ipv4(&self, uuid: &str, method: Ipv4Method) -> Task<()> {
        if let Ipv4Method::Manual { addresses, .. } = &method
            && (addresses.is_empty() || addresses.iter().any(|(_, prefix)| !(1..=32).contains(prefix)))
        {
            return Task::ready(Err(Error::InvalidArgument(
                "Give at least one address with a prefix of 1 to 32".into(),
            )));
        }
        let uuid = uuid.to_owned();
        self.task(move |bus| update_settings(bus, &uuid, |settings| apply_ipv4(settings, &method)))
    }

    /// A saved connection's DNS servers: `servers` instead of the
    /// network's (`automatic` false), or as well (`automatic` true; with no
    /// servers, the network's alone).
    pub fn set_dns(&self, uuid: &str, servers: &[std::net::IpAddr], automatic: bool) -> Task<()> {
        let uuid = uuid.to_owned();
        let servers = servers.to_vec();
        self.task(move |bus| update_settings(bus, &uuid, |settings| apply_dns(settings, &servers, automatic)))
    }

    /// Import a VPN configuration file: `.conf` (WireGuard) or `.ovpn`
    /// (OpenVPN; needs NetworkManager's OpenVPN plugin), or another type
    /// given by its plugin name (`vpnc`, `openconnect`…). Returns the new
    /// connection's UUID.
    pub fn import_vpn(&self, file: &Path, kind: Option<&str>) -> Task<String> {
        let file = file.to_owned();
        let kind = kind.map(str::to_owned);
        Task::spawn("VPN import", &self.model.wake(), move || import_vpn(&file, kind.as_deref()))
    }

    /// Share this machine's connection over Wi-Fi as a WPA2 hotspot.
    pub fn start_hotspot(&self, ssid: &str, password: &str, band: Option<Band>) -> Task<()> {
        let state = self.snapshot();
        let device = state.wifi_device().map(|d| d.path.clone());
        let old: Vec<String> =
            state.saved_wifi().filter(|c| c.wifi_mode.as_deref() == Some("ap")).map(|c| c.path.clone()).collect();
        let ssid = ssid.to_owned();
        let password = password.to_owned();
        self.task(move |bus| {
            if ssid.is_empty() || ssid.len() > 32 {
                return Err(Error::InvalidArgument("A network name has 1 to 32 bytes".into()));
            }
            if !(8..=63).contains(&password.len()) {
                return Err(Error::InvalidArgument("A hotspot password has 8 to 63 characters".into()));
            }
            let device = device.ok_or_else(|| Error::NotFound("No Wi-Fi device".into()))?;
            forget_paths(bus, &old)?;
            add_and_wait(bus, hotspot_settings(&ssid, &password, band), &device, "/")
        })
    }

    /// Stop the hotspot.
    pub fn stop_hotspot(&self) -> Task<()> {
        let active = self.snapshot().hotspot().map(|a| a.path.clone());
        self.task(move |bus| {
            let Some(active) = active else { return Ok(()) };
            let active = ObjectPath::try_from(active.as_str())?;
            bus.call_with(Opts::ACTION, NM, NM_PATH, NM, "DeactivateConnection", &(active,))
        })
    }

    /// A saved connection's full settings (without secrets), for a details
    /// page that shows more than [`SavedConnection`] does.
    pub fn connection_settings(&self, uuid: &str) -> Task<ConnectionSettings> {
        let uuid = uuid.to_owned();
        self.task(move |bus| {
            let path = connection_path(bus, &uuid)?;
            bus.call(NM, &path, IFACE_CONNECTION, "GetSettings", &())
        })
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        self.stop.stop();
    }
}

/// Keeps the model current from NetworkManager's signals.
struct Follower {
    objects: Objects,
    settings: HashMap<String, ConnectionSettings>,
    radios: Arc<Mutex<Vec<Radio>>>,
    /// Airplane mode turned on without rfkill ([`RadioPaths::fallback`]).
    fallback: PathBuf,
    /// Explicit airplane-mode record ([`RadioPaths::bluetooth_off`]).
    bluetooth_off: PathBuf,
    model: Arc<Model<NetworkState>>,
    dirty: bool,
    present: bool,
}

impl Follower {
    fn handle(&mut self, bus: &Bus, event: Event) {
        match event {
            Event::Appeared => {
                self.present = true;
                self.objects = Objects::load(bus, NM, "/org/freedesktop").unwrap_or_else(|error| {
                    log::warn!("aizome-sys: reading NetworkManager's objects: {error}");
                    Objects::default()
                });
                let paths: Vec<String> = self.objects.with(IFACE_CONNECTION).map(|(p, _)| p.to_owned()).collect();
                self.settings =
                    paths.into_iter().filter_map(|path| Some((path.clone(), get_settings(bus, &path)?))).collect();
                self.dirty = true;
            }
            Event::Vanished => {
                self.present = false;
                self.objects = Objects::default();
                self.settings.clear();
                let radios = lock(&self.radios).clone();
                self.model.set_if_changed(NetworkState { radios, ..NetworkState::default() });
            }
            Event::Signal(msg) => {
                let (iface, member) = bus::member(&msg);
                let path = bus::path(&msg);
                let applied = self.objects.apply(&msg);
                if !applied.invalidated.is_empty() {
                    self.objects.refetch(bus, NM, applied.invalidated);
                }
                self.dirty |= applied.changed;
                match (iface.as_str(), member.as_str()) {
                    ("org.freedesktop.DBus.ObjectManager", "InterfacesAdded") => {
                        let added = msg
                            .body()
                            .deserialize::<(OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>)>()
                            .ok();
                        if let Some((path, ifaces)) = added
                            && ifaces.contains_key(IFACE_CONNECTION)
                            && let Some(settings) = get_settings(bus, path.as_str())
                        {
                            self.settings.insert(path.to_string(), settings);
                        }
                    }
                    ("org.freedesktop.DBus.ObjectManager", "InterfacesRemoved") => {
                        if let Ok((path, _)) = msg.body().deserialize::<(OwnedObjectPath, Vec<String>)>()
                            && self.objects.get(path.as_str(), IFACE_CONNECTION).is_none()
                        {
                            self.settings.remove(path.as_str());
                        }
                    }
                    (IFACE_CONNECTION, "Updated") => {
                        if let Some(settings) = get_settings(bus, &path) {
                            self.settings.insert(path, settings);
                            self.dirty = true;
                        }
                    }
                    (IFACE_CONNECTION, "Removed") => {
                        self.settings.remove(&path);
                        self.dirty = true;
                    }
                    _ => {}
                }
            }
            Event::Idle => {
                if self.present && self.dirty {
                    let radios = lock(&self.radios).clone();
                    let mut state = build(&self.objects, &self.settings, &radios);
                    state.airplane_mode = airplane(&radios, &self.fallback, &self.bluetooth_off, state.wifi_enabled);
                    self.model.set_if_changed(state);
                    self.dirty = false;
                }
            }
        }
    }
}

fn get_settings(bus: &Bus, path: &str) -> Option<ConnectionSettings> {
    bus.call(NM, path, IFACE_CONNECTION, "GetSettings", &())
        .inspect_err(|error| log::debug!("aizome-sys: settings of {path}: {error}"))
        .ok()
}

fn connection_path(bus: &Bus, uuid: &str) -> Result<String> {
    let path: OwnedObjectPath = bus.call(NM, SETTINGS_PATH, IFACE_SETTINGS, "GetConnectionByUuid", &(uuid,))?;
    Ok(path.to_string())
}

fn object_path(path: &str) -> Result<ObjectPath<'_>> {
    let path = if path.is_empty() { "/" } else { path };
    ObjectPath::try_from(path).map_err(|e| Error::InvalidArgument(e.to_string()))
}

fn forget_paths(bus: &Bus, paths: &[String]) -> Result<()> {
    for path in paths {
        match bus.call_with::<_, ()>(Opts::ACTION, NM, path, IFACE_CONNECTION, "Delete", &()) {
            Ok(()) | Err(Error::NotFound(_)) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The setting and key holding a network's password.
fn secret_key(security: Security) -> (&'static str, &'static str) {
    match security {
        Security::Enterprise => ("802-1x", "password"),
        Security::Wep => ("802-11-wireless-security", "wep-key0"),
        _ => ("802-11-wireless-security", "psk"),
    }
}

// Update2 flags.
const UPDATE_TO_DISK: u32 = 0x1;
const UPDATE_IN_MEMORY: u32 = 0x2;

fn update_setting(bus: &Bus, uuid: &str, group: &str, key: &str, value: Value<'static>) -> Result<()> {
    update_settings(bus, uuid, |settings| {
        settings.entry(group.to_owned()).or_default().insert(key.to_owned(), value);
    })
}

/// Change a saved connection's settings with `edit`, save them to disk,
/// and have NetworkManager apply them where the connection is up.
fn update_settings(bus: &Bus, uuid: &str, edit: impl FnOnce(&mut EditableSettings)) -> Result<()> {
    let path = connection_path(bus, uuid)?;
    let settings: ConnectionSettings = bus.call(NM, &path, IFACE_CONNECTION, "GetSettings", &())?;
    let mut updated = editable(&settings);
    edit(&mut updated);
    let args: HashMap<&str, Value> = HashMap::new();
    bus.call_with::<_, HashMap<String, OwnedValue>>(
        Opts::ACTION,
        NM,
        &path,
        IFACE_CONNECTION,
        "Update2",
        &(updated, UPDATE_TO_DISK, args),
    )
    .map(drop)
}

/// Join a saved network with a new password: in memory first, saved to
/// disk only once joining works, reloaded from disk otherwise.
fn rejoin(
    bus: &Bus,
    saved: &SavedConnection,
    group: &str,
    key: &str,
    password: &str,
    device: &str,
    access_point: &str,
) -> Result<()> {
    rejoin_with(
        bus,
        saved,
        |settings| {
            let props = settings.entry(group.to_owned()).or_default();
            props.insert(key.to_owned(), Value::from(password.to_owned()));
            props.insert(format!("{key}-flags"), Value::from(0u32));
        },
        device,
        access_point,
    )
}

/// A saved profile's settings with a new enterprise account: the new
/// `802-1x` setting in place of the old one, and WPA-EAP.
fn enterprise_account(settings: &mut EditableSettings, new: &NewSettings<'_>) {
    let owned = |props: &HashMap<&'static str, Value<'_>>| -> HashMap<String, Value<'static>> {
        props.iter().filter_map(|(k, v)| Some(((*k).to_owned(), Value::from(v.try_to_owned().ok()?)))).collect()
    };
    if let Some(eap) = new.get("802-1x") {
        settings.insert("802-1x".to_owned(), owned(eap));
    }
    settings
        .entry("802-11-wireless-security".to_owned())
        .or_default()
        .insert("key-mgmt".to_owned(), Value::from("wpa-eap"));
}

/// Join a saved network with its settings changed by `edit` (a new
/// password, a new account): in memory first, saved to disk only once
/// joining works, reloaded from disk otherwise, so a refused change never
/// costs the profile that was saved.
fn rejoin_with(
    bus: &Bus,
    saved: &SavedConnection,
    edit: impl FnOnce(&mut EditableSettings),
    device: &str,
    access_point: &str,
) -> Result<()> {
    let settings: ConnectionSettings = bus.call(NM, &saved.path, IFACE_CONNECTION, "GetSettings", &())?;
    let mut updated = editable(&settings);
    edit(&mut updated);
    let args: HashMap<&str, Value> = HashMap::new();
    bus.call_with::<_, HashMap<String, OwnedValue>>(
        Opts::ACTION,
        NM,
        &saved.path,
        IFACE_CONNECTION,
        "Update2",
        &(updated, UPDATE_IN_MEMORY, args),
    )?;
    match activate_and_wait(bus, &saved.path, device, access_point) {
        Ok(()) => bus.call_with(Opts::ACTION, NM, &saved.path, IFACE_CONNECTION, "Save", &()),
        Err(error) => {
            if !saved.filename.is_empty() {
                let _ = bus.call_with::<_, (bool, Vec<String>)>(
                    Opts::ACTION,
                    NM,
                    SETTINGS_PATH,
                    IFACE_SETTINGS,
                    "LoadConnections",
                    &(vec![saved.filename.as_str()],),
                );
            }
            Err(error)
        }
    }
}

fn activate_and_wait(bus: &Bus, connection: &str, device: &str, specific: &str) -> Result<()> {
    let active: OwnedObjectPath = bus.call_with(
        Opts::ACTION,
        NM,
        NM_PATH,
        NM,
        "ActivateConnection",
        &(object_path(connection)?, object_path(device)?, object_path(specific)?),
    )?;
    wait_active(bus, active.as_str(), device, JOIN_TIMEOUT)
}

/// Add a connection and bring it up; remove it again if it doesn't come up.
fn add_and_wait(bus: &Bus, settings: NewSettings<'_>, device: &str, specific: &str) -> Result<()> {
    let options: HashMap<&str, Value> = HashMap::from([("persist", Value::from("disk"))]);
    let added: Result<(OwnedObjectPath, OwnedObjectPath, HashMap<String, OwnedValue>)> = bus.call_with(
        Opts::ACTION,
        NM,
        NM_PATH,
        NM,
        "AddAndActivateConnection2",
        &(&settings, object_path(device)?, object_path(specific)?, options),
    );
    let (connection, active) = match added {
        Ok((connection, active, _)) => (connection, active),
        // NetworkManager before 1.16.
        Err(Error::NotFound(_)) => bus.call_with::<_, (OwnedObjectPath, OwnedObjectPath)>(
            Opts::ACTION,
            NM,
            NM_PATH,
            NM,
            "AddAndActivateConnection",
            &(&settings, object_path(device)?, object_path(specific)?),
        )?,
        Err(error) => return Err(error),
    };
    wait_active(bus, active.as_str(), device, JOIN_TIMEOUT).inspect_err(|_| {
        let _ = forget_paths(bus, &[connection.to_string()]);
    })
}

/// Wait for an active connection to come up; when it goes away instead,
/// say why, from its device's state reason.
fn wait_active(bus: &Bus, active: &str, device: &str, timeout: Duration) -> Result<()> {
    let mut devices: Vec<OwnedObjectPath> = bus.get(NM, active, IFACE_ACTIVE, "Devices").unwrap_or_default();
    if devices.is_empty()
        && let Ok(device) = OwnedObjectPath::try_from(device.to_owned())
        && device.as_str() != "/"
    {
        devices.push(device);
    }
    let start = Instant::now();
    let failed = |bus: &Bus| -> Error {
        let reason = devices
            .first()
            .and_then(|device| bus.get::<(u32, u32)>(NM, device.as_str(), IFACE_DEVICE, "StateReason").ok())
            .map(|(_, reason)| reason)
            .unwrap_or(0);
        if reason_is_password(reason) {
            Error::Rejected(describe_reason(reason).into())
        } else {
            Error::Failed(describe_reason(reason).into())
        }
    };
    loop {
        match bus.get::<u32>(NM, active, IFACE_ACTIVE, "State").map(ActiveState::from_u32) {
            Ok(ActiveState::Activated) => return Ok(()),
            Ok(ActiveState::Deactivated) | Err(Error::NotFound(_)) => return Err(failed(bus)),
            Ok(_) => {}
            Err(error) => return Err(error),
        }
        if start.elapsed() > timeout {
            return Err(Error::Timeout);
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn import_vpn(file: &Path, kind: Option<&str>) -> Result<String> {
    let kind = match kind {
        Some(kind) => kind.to_owned(),
        None => match file.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
            Some("conf") => "wireguard".into(),
            Some("ovpn") => "openvpn".into(),
            _ => return Err(Error::InvalidArgument("Unknown VPN file type: choose .conf or .ovpn".into())),
        },
    };
    if !file.is_file() {
        return Err(Error::NotFound(file.display().to_string()));
    }
    let out = std::process::Command::new("nmcli")
        .args(["connection", "import", "type", &kind, "file"])
        .arg(file)
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| Error::Unavailable(format!("nmcli: {e}")))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(Error::Command {
            program: "nmcli".into(),
            message: stderr.trim().trim_start_matches("Error: ").to_owned(),
        });
    }
    imported_uuid(&stdout).ok_or_else(|| Error::Failed(format!("nmcli said: {}", stdout.trim())))
}

/// The UUID in nmcli's "Connection 'wg0' (UUID) successfully added."
fn imported_uuid(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let start = line.rfind('(')?;
        let end = line[start..].find(')')? + start;
        let uuid = &line[start + 1..end];
        (uuid.len() == 36 && uuid.chars().all(|c| c.is_ascii_hexdigit() || c == '-')).then(|| uuid.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nmcli_import_reports_the_uuid() {
        assert_eq!(
            imported_uuid("Connection 'wg0' (2a5f0c4e-6c1e-4d3a-9d43-0c1f2b3a4d5e) successfully added.\n").as_deref(),
            Some("2a5f0c4e-6c1e-4d3a-9d43-0c1f2b3a4d5e")
        );
        assert_eq!(imported_uuid("Connection 'x (y)' added"), None);
    }
}

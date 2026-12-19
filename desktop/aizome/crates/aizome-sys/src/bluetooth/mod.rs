//! Bluetooth, through BlueZ's D-Bus API.
//!
//! [`Bluetooth`] follows BlueZ's `ObjectManager`: adapters (power,
//! discoverable, name, scanning) and devices (name, kind, paired, trusted,
//! connected, battery from `Battery1`, signal strength), kept current from
//! BlueZ's signals.
//!
//! Actions pair, connect, disconnect and remove devices, and switch
//! adapters. Pairing needs an agent to show or ask for PINs and passkeys:
//! [`Bluetooth::register_agent`] serves `org.bluez.Agent1` and hands each
//! request to a callback as a [`PairingPrompt`], which the UI answers when
//! the person does (see [`agent`]).
//!
//! Needs BlueZ on the system bus (`hardware.bluetooth.enable`). With no
//! BlueZ, [`Bluetooth::available`] is false and the snapshot is empty.

pub mod agent;

pub use agent::{AgentCapability, PairingPrompt, PairingRequest, PairingResponse, Responder};

use crate::bus::{self, Bus, Event, Objects, Opts, Props, PropsExt, signals_from};
use crate::error::{Error, Result};
use crate::service::{Model, Stop, Task, Wake, service_handle};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use zbus::zvariant::ObjectPath;

pub(crate) const BLUEZ: &str = "org.bluez";
const IFACE_ADAPTER: &str = "org.bluez.Adapter1";
const IFACE_DEVICE: &str = "org.bluez.Device1";
const IFACE_BATTERY: &str = "org.bluez.Battery1";

/// Bluetooth Classic Human Interface Device profile UUID (`0x1124`).
pub const UUID_HID: &str = "00001124-0000-1000-8000-00805f9b34fb";
/// Bluetooth Low Energy HID-over-GATT profile UUID (`0x1812`).
pub const UUID_HOGP: &str = "00001812-0000-1000-8000-00805f9b34fb";

/// How long pairing may take: the person has to read and confirm a code.
const PAIR_TIMEOUT: Duration = Duration::from_secs(90);
/// Connecting to a device that is off takes BlueZ a while to give up.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Wait between retries of a transient profile/connection error right after pairing.
const CONNECT_RETRY_DELAYS: [Duration; 3] =
    [Duration::from_millis(400), Duration::from_millis(700), Duration::from_millis(1000)];
/// How long to wait for BlueZ to finish resolving SDP/GATT services after `Pair()`.
const SERVICES_WAIT_STEPS: usize = 10;
const SERVICES_WAIT_STEP: Duration = Duration::from_millis(150);

/// What BlueZ reports.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BluetoothState {
    /// BlueZ is running.
    pub available: bool,
    pub adapters: Vec<Adapter>,
    /// Known and discovered devices: connected first, then paired, then by
    /// name.
    pub devices: Vec<Device>,
}

impl BluetoothState {
    /// The adapter to show: the first powered one, else the first.
    pub fn default_adapter(&self) -> Option<&Adapter> {
        self.adapters.iter().find(|a| a.powered).or_else(|| self.adapters.first())
    }

    pub fn adapter(&self, path: &str) -> Option<&Adapter> {
        self.adapters.iter().find(|a| a.path == path)
    }

    pub fn device(&self, path: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.path == path)
    }

    pub fn device_by_address(&self, address: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.address.eq_ignore_ascii_case(address))
    }

    /// Paired devices.
    pub fn paired(&self) -> impl Iterator<Item = &Device> {
        self.devices.iter().filter(|d| d.paired)
    }

    /// Discovered devices that aren't paired, named ones only.
    pub fn nearby(&self) -> impl Iterator<Item = &Device> {
        self.devices.iter().filter(|d| !d.paired && d.has_name)
    }

    /// Any adapter is powered.
    pub fn powered(&self) -> bool {
        self.adapters.iter().any(|a| a.powered)
    }

    /// Any device is connected.
    pub fn connected(&self) -> bool {
        self.devices.iter().any(|d| d.connected)
    }
}

/// A Bluetooth adapter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Adapter {
    pub path: String,
    pub address: String,
    /// The system name.
    pub name: String,
    /// The name other devices see (settable).
    pub alias: String,
    pub powered: bool,
    /// BlueZ's `PowerState`: `on`, `off`, `off-enabling`, `on-disabling`,
    /// `off-blocked` (rfkill).
    pub power_state: String,
    pub discoverable: bool,
    /// Seconds; 0 means forever.
    pub discoverable_timeout: u32,
    pub pairable: bool,
    /// Scanning for devices.
    pub discovering: bool,
}

impl Adapter {
    /// A radio switch (rfkill) keeps it off.
    pub fn blocked(&self) -> bool {
        self.power_state == "off-blocked"
    }
}

/// A Bluetooth device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Device {
    pub path: String,
    pub adapter: String,
    pub address: String,
    /// The name to show: the alias (which defaults to the device's own
    /// name, else its address).
    pub name: String,
    /// The device sent a name (otherwise `name` is its address).
    pub has_name: bool,
    /// BlueZ's icon name (`audio-headset`, `input-mouse`…).
    pub icon: String,
    pub kind: DeviceKind,
    pub paired: bool,
    pub bonded: bool,
    pub trusted: bool,
    pub blocked: bool,
    pub connected: bool,
    /// Battery level, 0–100, for devices that report it.
    pub battery: Option<u8>,
    /// Signal strength in dBm, while discovering.
    pub rssi: Option<i16>,
    pub services_resolved: bool,
    pub legacy_pairing: bool,
    pub uuids: Vec<String>,
}

impl Device {
    /// Whether BlueZ reports a Bluetooth Classic HID or BLE HID-over-GATT UUID.
    pub fn is_hid(&self) -> bool {
        self.uuids.iter().any(|u| u.eq_ignore_ascii_case(UUID_HID) || u.eq_ignore_ascii_case(UUID_HOGP))
    }

    /// Whether this device is a game controller: by BlueZ's icon, LE
    /// appearance or Classic class, or by a known controller name (some 8BitDo
    /// and BLE gamepads omit gamepad class/appearance until connected or set
    /// the peripheral keyboard bit).
    pub fn is_controller(&self) -> bool {
        if self.kind == DeviceKind::Gamepad {
            return true;
        }
        if !matches!(self.kind, DeviceKind::Other | DeviceKind::Keyboard) {
            return false;
        }
        let name = self.name.to_ascii_lowercase();
        const NOT_CONTROLLER: &[&str] = &["keyboard", "mouse", "headset", "headphone", "earbud", "speaker", "audio"];
        if NOT_CONTROLLER.iter().any(|word| name.contains(word)) {
            return false;
        }
        const MARKERS: &[&str] = &[
            "8bitdo",
            "sn30",
            "sf30",
            "m30",
            "pro controller",
            "joy-con",
            "xbox",
            "dualsense",
            "dualshock",
            "wireless controller",
            "gamepad",
            "joystick",
            "stadia",
            "gamesir",
            "gulikit",
            "flydigi",
            "powera",
            "horipad",
            "retro-bit",
            "nimbus",
            "stratus",
        ];
        MARKERS.iter().any(|marker| name.contains(marker))
    }
}

/// What kind of device it is, from BlueZ's icon or the class of device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    Headset,
    Headphones,
    Speaker,
    Microphone,
    Keyboard,
    Mouse,
    Gamepad,
    Tablet,
    Phone,
    Computer,
    Watch,
    Printer,
    Camera,
    Tv,
    Network,
    #[default]
    Other,
}

impl DeviceKind {
    /// From BlueZ's `Icon`, LE `Appearance` or Classic `Class` of device.
    pub fn of(icon: &str, class: u32, appearance: u32) -> DeviceKind {
        match icon {
            "audio-headset" => return DeviceKind::Headset,
            "audio-headphones" => return DeviceKind::Headphones,
            "audio-card" | "audio-speakers" => return DeviceKind::Speaker,
            "audio-input-microphone" => return DeviceKind::Microphone,
            // BlueZ can choose an icon from the keyboard or pointing bits
            // even when the peripheral subtype identifies a controller.
            "input-keyboard" | "input-mouse" if Self::from_class(class) == Self::Gamepad => return Self::Gamepad,
            "input-keyboard" => return DeviceKind::Keyboard,
            "input-mouse" => return DeviceKind::Mouse,
            "input-gaming" | "input-joystick" => return DeviceKind::Gamepad,
            "input-tablet" => return DeviceKind::Tablet,
            "phone" => return DeviceKind::Phone,
            "computer" => return DeviceKind::Computer,
            "printer" => return DeviceKind::Printer,
            "camera-photo" | "camera-video" => return DeviceKind::Camera,
            "video-display" => return DeviceKind::Tv,
            "network-wireless" | "modem" => return DeviceKind::Network,
            _ => {}
        }
        // Low Energy appearance categories (bits 6–15).
        match appearance >> 6 {
            0x003 => return DeviceKind::Watch,
            0x00F => {
                return match appearance & 0x3F {
                    1 => DeviceKind::Keyboard,
                    2 => DeviceKind::Mouse,
                    3 | 4 => DeviceKind::Gamepad,
                    5 => DeviceKind::Tablet,
                    _ => DeviceKind::Other,
                };
            }
            0x025 => return DeviceKind::Headphones,
            _ => {}
        }
        Self::from_class(class)
    }

    fn from_class(class: u32) -> DeviceKind {
        // Classic class of device: major class in bits 8–12.
        match (class >> 8) & 0x1F {
            1 => DeviceKind::Computer,
            2 => DeviceKind::Phone,
            3 => DeviceKind::Network,
            4 => match (class >> 2) & 0x3F {
                1 | 2 => DeviceKind::Headset,
                4 => DeviceKind::Microphone,
                6 => DeviceKind::Headphones,
                5 | 7 | 8 | 10 => DeviceKind::Speaker,
                12 | 15 => DeviceKind::Tv,
                _ => DeviceKind::Speaker,
            },
            // Peripheral minor bits 2-5 (joystick/gamepad/tablet) are
            // independent of bits 6-7 (keyboard/pointing): a controller with a
            // touchpad or keyboard bit set is still a gamepad.
            5 => match (class >> 2) & 0xF {
                1 | 2 => DeviceKind::Gamepad,
                5 => DeviceKind::Tablet,
                _ => match (class >> 6) & 0x3 {
                    1 => DeviceKind::Keyboard,
                    2 => DeviceKind::Mouse,
                    _ => DeviceKind::Other,
                },
            },
            6 => DeviceKind::Printer,
            7 => DeviceKind::Watch,
            _ => DeviceKind::Other,
        }
    }

    /// A symbolic icon name for the kind.
    pub fn icon(self) -> &'static str {
        match self {
            DeviceKind::Headset => "audio-headset-symbolic",
            DeviceKind::Headphones => "audio-headphones-symbolic",
            DeviceKind::Speaker => "audio-speakers-symbolic",
            DeviceKind::Microphone => "audio-input-microphone-symbolic",
            DeviceKind::Keyboard => "input-keyboard-symbolic",
            DeviceKind::Mouse => "input-mouse-symbolic",
            DeviceKind::Gamepad => "input-gaming-symbolic",
            DeviceKind::Tablet => "input-tablet-symbolic",
            DeviceKind::Phone => "phone-symbolic",
            DeviceKind::Computer => "computer-symbolic",
            DeviceKind::Watch => "smartwatch-symbolic",
            DeviceKind::Printer => "printer-symbolic",
            DeviceKind::Camera => "camera-photo-symbolic",
            DeviceKind::Tv => "video-display-symbolic",
            DeviceKind::Network => "network-wireless-symbolic",
            DeviceKind::Other => "bluetooth-symbolic",
        }
    }
}

/// Build the state from BlueZ's objects.
pub(crate) fn build(objects: &Objects) -> BluetoothState {
    let adapters = objects
        .with(IFACE_ADAPTER)
        .map(|(path, p)| Adapter {
            path: path.to_owned(),
            address: p.str("Address"),
            name: p.str("Name"),
            alias: p.str("Alias"),
            powered: p.bool("Powered"),
            power_state: p
                .opt_str("PowerState")
                .unwrap_or_else(|| if p.bool("Powered") { "on".into() } else { "off".into() }),
            discoverable: p.bool("Discoverable"),
            discoverable_timeout: p.u32("DiscoverableTimeout"),
            pairable: p.bool("Pairable"),
            discovering: p.bool("Discovering"),
        })
        .collect();
    let mut devices: Vec<Device> =
        objects.with(IFACE_DEVICE).map(|(path, p)| device(path, p, objects.get(path, IFACE_BATTERY))).collect();
    devices.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.paired.cmp(&a.paired))
            .then(b.has_name.cmp(&a.has_name))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.address.cmp(&b.address))
    });
    BluetoothState { available: true, adapters, devices }
}

fn device(path: &str, p: &Props, battery: Option<&Props>) -> Device {
    let address = p.str("Address");
    let own_name = p.opt_str("Name").filter(|n| !n.trim().is_empty());
    let alias = p.opt_str("Alias").filter(|a| !a.trim().is_empty());
    // BlueZ makes the alias from the address when the device sent no name
    // (with dashes for colons).
    let alias_is_address = alias.as_deref().is_some_and(|a| a.replace('-', ":").eq_ignore_ascii_case(&address));
    let has_name = own_name.is_some() || (alias.is_some() && !alias_is_address);
    let icon = p.str("Icon");
    Device {
        path: path.to_owned(),
        adapter: p.path("Adapter").unwrap_or_default(),
        name: alias.or(own_name).unwrap_or_else(|| address.clone()),
        has_name,
        kind: DeviceKind::of(&icon, p.u32("Class"), p.u32("Appearance")),
        icon,
        paired: p.bool("Paired"),
        bonded: p.bool("Bonded"),
        trusted: p.bool("Trusted"),
        blocked: p.bool("Blocked"),
        connected: p.bool("Connected"),
        battery: battery.and_then(|b| b.opt_i64("Percentage")).and_then(|n| u8::try_from(n.clamp(0, 100)).ok()),
        rssi: p.opt_i64("RSSI").and_then(|n| i16::try_from(n).ok()),
        services_resolved: p.bool("ServicesResolved"),
        legacy_pairing: p.bool("LegacyPairing"),
        uuids: p.strings("UUIDs"),
        address,
    }
}

/// BlueZ: adapters and devices.
pub struct Bluetooth {
    bus: Option<Bus>,
    model: Arc<Model<BluetoothState>>,
    stop: Stop,
    agent: agent::Worker,
    rfkill: std::path::PathBuf,
}

service_handle!(Bluetooth, BluetoothState);

impl Bluetooth {
    /// Follow BlueZ on the system bus.
    pub fn new(wake: Wake) -> Bluetooth {
        Self::from_connection(Bus::system(), wake)
    }

    /// Follow BlueZ for one pairing screen. Its discovery session belongs to
    /// this connection, so leaving an earlier screen cannot stop a later one.
    pub fn for_pairing(wake: Wake) -> Bluetooth {
        Self::from_connection(Bus::private_system(), wake)
    }

    fn from_connection(bus: Result<Bus>, wake: Wake) -> Bluetooth {
        match bus {
            Ok(bus) => Bluetooth::with_bus(bus, wake),
            Err(error) => {
                log::info!("aizome-sys: no system bus for BlueZ: {error}");
                Bluetooth {
                    bus: None,
                    model: Arc::new(Model::new(BluetoothState::default(), wake)),
                    stop: Stop::default(),
                    agent: agent::Worker::default(),
                    rfkill: crate::network::rfkill::DEVICE.into(),
                }
            }
        }
    }

    /// Follow BlueZ on `bus`.
    pub fn with_bus(bus: Bus, wake: Wake) -> Bluetooth {
        let model = Arc::new(Model::new(BluetoothState::default(), wake));
        let stop = Stop::default();
        let mut objects = Objects::default();
        let mut present = false;
        let mut dirty = false;
        let follower_model = model.clone();
        bus::follow(
            bus.clone(),
            BLUEZ,
            vec![signals_from(BLUEZ)],
            false,
            stop.clone(),
            move |bus, event| match event {
                Event::Appeared => {
                    present = true;
                    objects = Objects::load(bus, BLUEZ, "/").unwrap_or_else(|error| {
                        log::warn!("aizome-sys: reading BlueZ's objects: {error}");
                        Objects::default()
                    });
                    dirty = true;
                }
                Event::Vanished => {
                    present = false;
                    objects = Objects::default();
                    follower_model.set_if_changed(BluetoothState::default());
                }
                Event::Signal(msg) => {
                    let applied = objects.apply(&msg);
                    if !applied.invalidated.is_empty() {
                        objects.refetch(bus, BLUEZ, applied.invalidated);
                    }
                    dirty |= applied.changed;
                }
                Event::Idle => {
                    if present && dirty {
                        follower_model.set_if_changed(build(&objects));
                        dirty = false;
                    }
                }
            },
        );
        Bluetooth {
            bus: Some(bus),
            model,
            stop,
            agent: agent::Worker::default(),
            rfkill: crate::network::rfkill::DEVICE.into(),
        }
    }

    /// Use `device` instead of `/dev/rfkill` to unblock Bluetooth (tests).
    pub fn with_rfkill_device(mut self, device: std::path::PathBuf) -> Bluetooth {
        self.rfkill = device;
        self
    }

    /// Whether BlueZ is running.
    pub fn available(&self) -> bool {
        self.model.get().available
    }

    fn task<T: Send + 'static>(&self, work: impl FnOnce(&Bus) -> Result<T> + Send + 'static) -> Task<T> {
        bus::spawn(&self.bus, "BlueZ", self.model.wake(), work)
    }

    fn set(
        &self,
        path: &str,
        iface: &'static str,
        name: &'static str,
        value: impl Into<zbus::zvariant::Value<'static>> + Send + 'static,
    ) -> Task<()> {
        let path = path.to_owned();
        self.task(move |bus| bus.set(BLUEZ, &path, iface, name, value))
    }

    /// Switch an adapter on or off. An adapter a radio switch keeps off
    /// (`PowerState` `off-blocked`) is unblocked through `/dev/rfkill`
    /// first, as a Bluetooth switch in the UI means.
    pub fn set_powered(&self, adapter: &str, on: bool) -> Task<()> {
        let blocked = on && self.snapshot().adapter(adapter).is_some_and(Adapter::blocked);
        let adapter = adapter.to_owned();
        let device = self.rfkill.clone();
        self.task(move |bus| {
            if blocked {
                crate::network::rfkill::block_type(&device, crate::network::rfkill::TYPE_BLUETOOTH, false)?;
                // BlueZ notices the unblock and the adapter comes back first.
                std::thread::sleep(Duration::from_millis(300));
            }
            bus.set(BLUEZ, &adapter, IFACE_ADAPTER, "Powered", on)
        })
    }

    /// Let other devices find this one (for `DiscoverableTimeout`
    /// seconds, as the adapter is set up).
    pub fn set_discoverable(&self, adapter: &str, on: bool) -> Task<()> {
        self.set(adapter, IFACE_ADAPTER, "Discoverable", on)
    }

    pub fn set_pairable(&self, adapter: &str, on: bool) -> Task<()> {
        self.set(adapter, IFACE_ADAPTER, "Pairable", on)
    }

    /// The name other devices see.
    pub fn set_adapter_name(&self, adapter: &str, name: &str) -> Task<()> {
        self.set(adapter, IFACE_ADAPTER, "Alias", name.to_owned())
    }

    /// Start scanning for devices; they appear in the snapshot as they're
    /// found. BlueZ stops when [`stop_discovery`](Bluetooth::stop_discovery)
    /// is called or this process leaves the bus.
    pub fn start_discovery(&self, adapter: &str) -> Task<()> {
        let adapter = adapter.to_owned();
        self.task(move |bus| {
            // Ask for dual-mode discovery (BR/EDR + LE) so Classic and BLE
            // controllers are both found; ignore unsupported/mock adapters.
            let filter = HashMap::from([("Transport", zbus::zvariant::Value::from("auto"))]);
            let _ =
                bus.call_with::<_, ()>(Opts::QUERY, BLUEZ, &adapter, IFACE_ADAPTER, "SetDiscoveryFilter", &(filter,));
            match bus.call_with::<_, ()>(Opts::ACTION, BLUEZ, &adapter, IFACE_ADAPTER, "StartDiscovery", &()) {
                Err(Error::DBus { name, .. }) if name == "org.bluez.Error.InProgress" => Ok(()),
                other => other,
            }
        })
    }

    pub fn stop_discovery(&self, adapter: &str) -> Task<()> {
        let adapter = adapter.to_owned();
        self.task(move |bus| stop_discovery_now(bus, &adapter))
    }

    /// Pair with a device, trust it (so it may reconnect by itself) and
    /// connect. Pauses active discovery on its adapter while pairing to avoid
    /// radio contention. The agent ([`register_agent`](Bluetooth::register_agent))
    /// is asked for codes as needed; a refused code ends in
    /// [`Error::Rejected`].
    pub fn pair(&self, device: &str) -> Task<()> {
        let state = self.snapshot();
        let pause = state
            .device(device)
            .and_then(|d| state.adapter(&d.adapter))
            .filter(|a| a.discovering)
            .map(|a| a.path.clone());
        let device = device.to_owned();
        self.task(move |bus| {
            if let Some(adapter) = &pause {
                let _ = stop_discovery_now(bus, adapter);
            }
            pair(bus, &device)?;
            bus.set(BLUEZ, &device, IFACE_DEVICE, "Trusted", true)?;
            // Settings lets the operation finish even after its pane closes.
            connect_with_retry(bus, &device, &Stop::default(), &CONNECT_RETRY_DELAYS)
        })
    }

    /// Pair a game controller reliably: ensure the adapter is pairable, pause
    /// discovery during the handshake, mark the device trusted ahead of pairing
    /// so Classic HID profile authorization does not reject incoming channels
    /// (rolling trust back if pairing fails), wait briefly for SDP/GATT
    /// services to resolve, then connect HID/HOGP with retries. If a brand-new
    /// pairing still fails to connect, remove the half-baked bond so the
    /// controller isn't stranded in a "Paired, not connected" state.
    /// Dropping the pairing screen's Bluetooth handle cancels subsequent
    /// steps. Use [`Self::cancel_pairing`] for a Pair already sent to BlueZ.
    pub fn pair_controller(&self, device: &str) -> Task<()> {
        let state = self.snapshot();
        let adapter = state.device(device).map(|d| d.adapter.clone()).filter(|a| !a.is_empty());
        let need_pairable = adapter.as_deref().and_then(|a| state.adapter(a)).is_some_and(|a| !a.pairable);
        let was_trusted = state.device(device).is_some_and(|d| d.trusted);
        let was_paired = state.device(device).is_some_and(|d| d.paired);
        let stop = self.stop.clone();
        let device = device.to_owned();
        self.task(move |bus| {
            struct PairableGuard<'a> {
                bus: &'a Bus,
                adapter: Option<&'a str>,
            }
            impl Drop for PairableGuard<'_> {
                fn drop(&mut self) {
                    if let Some(adapter) = self.adapter {
                        let _ = self.bus.set(BLUEZ, adapter, IFACE_ADAPTER, "Pairable", false);
                    }
                }
            }
            let mut pairable_guard = PairableGuard { bus, adapter: None };
            if let Some(adapter) = &adapter {
                if need_pairable {
                    check_active(&stop)?;
                    let _ = bus.set(BLUEZ, adapter, IFACE_ADAPTER, "PairableTimeout", 180u32);
                    if bus.set(BLUEZ, adapter, IFACE_ADAPTER, "Pairable", true).is_ok() {
                        pairable_guard.adapter = Some(adapter.as_str());
                    }
                }
                // StartDiscovery may have succeeded before the Discovering
                // signal arrives. Stop this client's scan either way.
                check_active(&stop)?;
                let _ = stop_discovery_now(bus, adapter);
            }
            if !was_trusted {
                check_active(&stop)?;
                let _ = bus.set(BLUEZ, &device, IFACE_DEVICE, "Trusted", true);
            }
            if let Err(error) = check_active(&stop).and_then(|()| pair(bus, &device)) {
                // Also undo provisional trust if the screen closed during
                // the Trusted write, before Pair could start.
                if !was_trusted && !bus.get::<bool>(BLUEZ, &device, IFACE_DEVICE, "Paired").unwrap_or(false) {
                    let _ = bus.set(BLUEZ, &device, IFACE_DEVICE, "Trusted", false);
                }
                return Err(error);
            }
            check_active(&stop)?;
            bus.set(BLUEZ, &device, IFACE_DEVICE, "Trusted", true)?;
            if let Err(error) = connect_with_retry(bus, &device, &stop, &CONNECT_RETRY_DELAYS) {
                check_active(&stop)?;
                if !was_paired
                    && !bus.get::<bool>(BLUEZ, &device, IFACE_DEVICE, "Connected").unwrap_or(false)
                    && let Some(adapter) = &adapter
                    && let Ok(path) = ObjectPath::try_from(device.as_str())
                {
                    // The device path can already belong to a new session
                    // by the time the Connected query returns.
                    check_active(&stop)?;
                    let _ =
                        bus.call_with::<_, ()>(Opts::ACTION, BLUEZ, adapter, IFACE_ADAPTER, "RemoveDevice", &(path,));
                }
                return Err(error);
            }
            Ok(())
        })
    }

    /// Pair without trusting or connecting. A caller can check that the
    /// pairing screen is still open before it authorizes those actions.
    pub fn pair_only(&self, device: &str) -> Task<()> {
        let device = device.to_owned();
        self.task(move |bus| pair(bus, &device))
    }

    /// Stop pairing in progress.
    pub fn cancel_pairing(&self, device: &str) -> Task<()> {
        let device = device.to_owned();
        self.task(move |bus| bus.call_with(Opts::ACTION, BLUEZ, &device, IFACE_DEVICE, "CancelPairing", &()))
    }

    /// Connect a paired device's profiles.
    pub fn connect(&self, device: &str) -> Task<()> {
        let device = device.to_owned();
        self.task(move |bus| connect(bus, &device))
    }

    /// Connect an already-paired controller reliably: pause active discovery,
    /// ensure the device is trusted, and retry once for transient profile
    /// settlement errors (without retrying full HCI page timeouts).
    /// Dropping the Bluetooth handle stops the retries.
    pub fn connect_controller(&self, device: &str) -> Task<()> {
        let state = self.snapshot();
        let adapter = state.device(device).map(|d| d.adapter.clone()).filter(|a| !a.is_empty());
        let device = device.to_owned();
        let stop = self.stop.clone();
        self.task(move |bus| {
            if let Some(adapter) = &adapter {
                check_active(&stop)?;
                let _ = stop_discovery_now(bus, adapter);
            }
            check_active(&stop)?;
            let _ = bus.set(BLUEZ, &device, IFACE_DEVICE, "Trusted", true);
            connect_with_retry(bus, &device, &stop, &[Duration::from_millis(600)])
        })
    }

    pub fn disconnect(&self, device: &str) -> Task<()> {
        let device = device.to_owned();
        self.task(move |bus| {
            bus.call_with(Opts::long(CONNECT_TIMEOUT), BLUEZ, &device, IFACE_DEVICE, "Disconnect", &())
        })
    }

    /// Whether the device may connect without asking.
    pub fn set_trusted(&self, device: &str, on: bool) -> Task<()> {
        self.set(device, IFACE_DEVICE, "Trusted", on)
    }

    /// Refuse the device's connections.
    pub fn set_blocked(&self, device: &str, on: bool) -> Task<()> {
        self.set(device, IFACE_DEVICE, "Blocked", on)
    }

    pub fn rename_device(&self, device: &str, name: &str) -> Task<()> {
        self.set(device, IFACE_DEVICE, "Alias", name.to_owned())
    }

    /// Forget a device: unpair and remove it.
    pub fn remove(&self, device: &str) -> Task<()> {
        let state = self.snapshot();
        let adapter = state.device(device).map(|d| d.adapter.clone());
        let device = device.to_owned();
        self.task(move |bus| {
            let adapter = adapter.ok_or_else(|| Error::NotFound(device.clone()))?;
            let path = ObjectPath::try_from(device.as_str())?;
            bus.call_with(Opts::ACTION, BLUEZ, &adapter, IFACE_ADAPTER, "RemoveDevice", &(path,))
        })
    }

    /// Serve the pairing agent and make it BlueZ's default (`KeyboardDisplay`):
    /// each request for a PIN, a passkey or a confirmation goes to `prompt`,
    /// which shows it and answers through the prompt's [`Responder`] when the
    /// person does. Replaces an agent registered before. Fails when BlueZ isn't
    /// running. It takes a few round trips to BlueZ, made on the agent's
    /// own thread: this returns at once.
    pub fn register_agent(&self, prompt: impl Fn(PairingPrompt) + Send + Sync + 'static) -> Task<()> {
        self.register_agent_with(AgentCapability::KeyboardDisplay, prompt)
    }

    /// Serve the pairing agent with an explicit BlueZ I/O capability (such as
    /// [`AgentCapability::NoInputNoOutput`] for a television pairing game
    /// controllers without codes).
    pub fn register_agent_with(
        &self,
        capability: AgentCapability,
        prompt: impl Fn(PairingPrompt) + Send + Sync + 'static,
    ) -> Task<()> {
        let Some(bus) = self.bus.as_ref() else { return Task::ready(Err(Error::Unavailable("BlueZ".into()))) };
        self.agent.register(bus, capability, Arc::new(prompt), self.model.wake())
    }

    /// Stop serving the agent (after any registration asked for before).
    pub fn unregister_agent(&self) -> Task<()> {
        self.agent.unregister(self.model.wake())
    }
}

impl Drop for Bluetooth {
    fn drop(&mut self) {
        self.stop.stop();
    }
}

fn stop_discovery_now(bus: &Bus, adapter: &str) -> Result<()> {
    match bus.call_with::<_, ()>(Opts::ACTION, BLUEZ, adapter, IFACE_ADAPTER, "StopDiscovery", &()) {
        Err(Error::DBus { name, .. }) if name == "org.bluez.Error.Failed" || name == "org.bluez.Error.NotReady" => {
            Ok(())
        }
        other => other,
    }
}

fn pair(bus: &Bus, device: &str) -> Result<()> {
    match bus.call_with(Opts::long(PAIR_TIMEOUT), BLUEZ, device, IFACE_DEVICE, "Pair", &()) {
        Err(Error::DBus { name, .. }) if name == "org.bluez.Error.AlreadyExists" => Ok(()),
        result => result,
    }
}

fn connect(bus: &Bus, device: &str) -> Result<()> {
    match bus.call_with::<_, ()>(Opts::long(CONNECT_TIMEOUT), BLUEZ, device, IFACE_DEVICE, "Connect", &()) {
        Err(Error::DBus { name, .. }) if name == "org.bluez.Error.AlreadyConnected" => Ok(()),
        other => other,
    }
}

/// A task owns a bus connection even after its pairing screen has gone.
/// Check the handle's lifetime between blocking calls and before mutations.
fn check_active(stop: &Stop) -> Result<()> {
    if stop.stopped() { Err(Error::Cancelled) } else { Ok(()) }
}

/// Wait briefly for BlueZ to finish resolving SDP/GATT services after `Pair()`.
/// Calling `Connect()` before `ServicesResolved` settles is a common cause of
/// transient HID `Function not implemented` / `Failed` errors on 8BitDo and
/// Xbox controllers.
fn wait_for_services_resolved(bus: &Bus, device: &str, stop: &Stop) -> Result<()> {
    for _ in 0..SERVICES_WAIT_STEPS {
        check_active(stop)?;
        if !matches!(bus.get::<bool>(BLUEZ, device, IFACE_DEVICE, "ServicesResolved"), Ok(false)) {
            break;
        }
        if stop.wait_timeout(SERVICES_WAIT_STEP) {
            return Err(Error::Cancelled);
        }
    }
    Ok(())
}

/// Whether a BlueZ `Connect()` D-Bus error is a brief settlement hiccup worth
/// retrying, as opposed to an unreachable/powered-off device (`page-timeout` /
/// `Host is down`) or an explicit cancellation.
fn is_transient_connect_error(name: &str, message: &str) -> bool {
    if matches!(name, "org.bluez.Error.InProgress" | "org.bluez.Error.NotReady") {
        return true;
    }
    if name != "org.bluez.Error.Failed" {
        return false;
    }
    let lower = message.to_ascii_lowercase();
    !lower.contains("page-timeout")
        && !lower.contains("host is down")
        && !lower.contains("canceled")
        && !lower.contains("aborted")
}

/// Connect a device's profiles, retrying transient BlueZ settlement errors.
///
/// Right after `Pair()`, BlueZ can report `Connected == true` for the temporary
/// ACL link before the HID/HOGP profile opens. Always call `Connect()` in that
/// case and treat `AlreadyConnected` as success.
fn connect_with_retry(bus: &Bus, device: &str, stop: &Stop, delays: &[Duration]) -> Result<()> {
    wait_for_services_resolved(bus, device, stop)?;
    let mut attempt = 0;
    loop {
        check_active(stop)?;
        match connect(bus, device) {
            Ok(()) => return Ok(()),
            Err(Error::DBus { ref name, ref message })
                if attempt < delays.len() && is_transient_connect_error(name, message) =>
            {
                if stop.wait_timeout(delays[attempt]) {
                    return Err(Error::Cancelled);
                }
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::owned;
    use zbus::zvariant::OwnedValue;

    fn props(entries: Vec<(&str, OwnedValue)>) -> Props {
        entries.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
    }

    #[test]
    fn devices_are_named_sorted_and_classified() {
        let mut objects = Objects::default();
        let mut add = |path: &str, iface: &str, p: Props| {
            objects.map.entry(path.to_owned()).or_default().insert(iface.to_owned(), p);
        };
        add("/org/bluez/hci0", IFACE_ADAPTER, props(vec![("Powered", owned(true)), ("Alias", owned("ganymede"))]));
        add(
            "/org/bluez/hci0/dev_A",
            IFACE_DEVICE,
            props(vec![
                ("Address", owned("AA:AA:AA:AA:AA:AA")),
                ("Alias", owned("AA-AA-AA-AA-AA-AA")),
                ("RSSI", owned(-60i16)),
            ]),
        );
        add(
            "/org/bluez/hci0/dev_B",
            IFACE_DEVICE,
            props(vec![
                ("Address", owned("BB:BB:BB:BB:BB:BB")),
                ("Name", owned("WH-1000XM4")),
                ("Alias", owned("WH-1000XM4")),
                ("Icon", owned("audio-headphones")),
                ("Paired", owned(true)),
                ("Connected", owned(true)),
            ]),
        );
        add("/org/bluez/hci0/dev_B", IFACE_BATTERY, props(vec![("Percentage", owned(80u8))]));
        add(
            "/org/bluez/hci0/dev_C",
            IFACE_DEVICE,
            props(vec![
                ("Address", owned("CC:CC:CC:CC:CC:CC")),
                ("Alias", owned("Keyboard K380")),
                ("Class", owned(0x2540u32)),
                ("Paired", owned(true)),
            ]),
        );
        let state = build(&objects);
        let names: Vec<&str> = state.devices.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["WH-1000XM4", "Keyboard K380", "AA-AA-AA-AA-AA-AA"]);
        assert_eq!(state.devices[0].kind, DeviceKind::Headphones);
        assert_eq!(state.devices[0].battery, Some(80));
        assert_eq!(state.devices[1].kind, DeviceKind::Keyboard);
        assert!(!state.devices[2].has_name);
        assert_eq!(state.devices[2].rssi, Some(-60));
        assert_eq!(state.nearby().count(), 0, "nameless devices aren't offered");
        assert!(state.powered() && state.connected());
        assert_eq!(state.default_adapter().unwrap().alias, "ganymede");
    }

    #[test]
    fn kinds_from_class_and_appearance() {
        assert_eq!(DeviceKind::of("", 0x5a020c, 0), DeviceKind::Phone);
        assert_eq!(DeviceKind::of("", 0x240404, 0), DeviceKind::Headset);
        assert_eq!(DeviceKind::of("", 0x002580, 0), DeviceKind::Mouse);
        assert_eq!(DeviceKind::of("", 0x002540, 0), DeviceKind::Keyboard);
        // Gamepad bits 2-5 win even when keyboard or pointing bits 6-7 are set
        // (DualSense touchpad, 8BitDo combo classes).
        assert_eq!(DeviceKind::of("", 0x002508, 0), DeviceKind::Gamepad);
        assert_eq!(DeviceKind::of("", 0x000508, 0), DeviceKind::Gamepad);
        assert_eq!(DeviceKind::of("", 0x002548, 0), DeviceKind::Gamepad);
        assert_eq!(DeviceKind::of("", 0x002588, 0), DeviceKind::Gamepad);
        assert_eq!(DeviceKind::of("input-joystick", 0, 0), DeviceKind::Gamepad);
        assert_eq!(DeviceKind::of("", 0, 0x03C1), DeviceKind::Keyboard);
        assert_eq!(DeviceKind::of("", 0, 0x03C4), DeviceKind::Gamepad);
        assert_eq!(DeviceKind::of("", 0, 0x00C0), DeviceKind::Watch);
        assert_eq!(DeviceKind::of("", 0, 0), DeviceKind::Other);
    }

    #[test]
    fn controller_class_takes_precedence_over_generic_input_icons() {
        for (icon, class) in [("input-mouse", 0x002588), ("input-keyboard", 0x002548), ("input-mouse", 0x002584)] {
            let kind = DeviceKind::of(icon, class, 0);
            assert_eq!(kind, DeviceKind::Gamepad, "{icon} {class:#x}");
            assert!(Device { kind, ..Device::default() }.is_controller());
        }
        assert_eq!(DeviceKind::of("input-mouse", 0x002580, 0), DeviceKind::Mouse);
        assert_eq!(DeviceKind::of("input-keyboard", 0x002540, 0), DeviceKind::Keyboard);
        // A matching minor class outside the peripheral category is unrelated.
        assert_eq!(DeviceKind::of("input-mouse", 0x000408, 0), DeviceKind::Mouse);
    }

    #[test]
    fn controllers_are_recognised_even_without_gamepad_class() {
        let dev = |name: &str, kind: DeviceKind| Device { name: name.into(), kind, ..Device::default() };
        assert!(dev("8BitDo SN30 Pro", DeviceKind::Other).is_controller());
        assert!(dev("8BitDo SN30 Pro", DeviceKind::Keyboard).is_controller());
        assert!(dev("Pro Controller", DeviceKind::Other).is_controller());
        assert!(dev("Xbox Wireless Controller", DeviceKind::Other).is_controller());
        assert!(dev("DualSense Wireless Controller", DeviceKind::Gamepad).is_controller());
        // Keyboards and headsets from controller brands are not controllers.
        assert!(!dev("8BitDo Retro Mechanical Keyboard", DeviceKind::Keyboard).is_controller());
        assert!(!dev("Xbox Wireless Headset", DeviceKind::Headset).is_controller());
        assert!(!dev("Xbox Wireless Headset", DeviceKind::Other).is_controller());
        assert!(!dev("WH-1000XM5", DeviceKind::Headphones).is_controller());
    }

    #[test]
    fn page_timeout_is_not_retried_as_transient_connect_error() {
        assert!(!is_transient_connect_error("org.bluez.Error.Failed", "br-connection-page-timeout"));
        assert!(!is_transient_connect_error("org.bluez.Error.Failed", "Host is down (112)"));
        assert!(!is_transient_connect_error("org.bluez.Error.Failed", "br-connection-canceled"));
        assert!(is_transient_connect_error("org.bluez.Error.Failed", "br-connection-profile-unavailable"));
        assert!(is_transient_connect_error("org.bluez.Error.Failed", "Function not implemented"));
        assert!(is_transient_connect_error("org.bluez.Error.InProgress", "Operation already in progress"));
        assert!(is_transient_connect_error("org.bluez.Error.NotReady", "Resource Not Ready"));
    }
}

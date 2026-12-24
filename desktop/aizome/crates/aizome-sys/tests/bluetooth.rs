//! Bluetooth against a fake BlueZ on a private bus, pairing agent included.

mod common;

use aizome_sys::bluetooth::{AgentCapability, Bluetooth, DeviceKind, PairingRequest, PairingResponse};
use aizome_sys::{Error, Wake};
use common::{eventually, path};
use std::sync::{Arc, Mutex};
use zbus::fdo;
use zbus::object_server::{ObjectServer, SignalEmitter};
use zbus::zvariant::OwnedObjectPath;

const ADAPTER: &str = "/org/bluez/hci0";
const SPEAKER: &str = "/org/bluez/hci0/dev_11_22_33_44_55_66";
const FOUND: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF";

#[derive(Default)]
struct Shared {
    /// The registered agent: its bus name, path and capability.
    agent: Option<(String, OwnedObjectPath, String)>,
    default_agent: bool,
    /// A busy bluetoothd: how long registering an agent takes.
    slow: std::time::Duration,
    /// Whether `Trusted` was already true when `Pair` was invoked.
    trusted_before_pair: bool,
    /// Whether the adapter was `Pairable` when `Pair` was invoked.
    pairable_during_pair: bool,
    /// Current `Pairable` state on the fake adapter.
    pairable: bool,
    /// Last `PairableTimeout` written to the fake adapter.
    pairable_timeout: u32,
    /// If true, `Pair` leaves `Connected = true` transiently (as Classic ACL does).
    acl_connected_after_pair: bool,
    /// Number of times `Connect` was invoked on the device.
    connect_calls: usize,
    /// If true, `Connect` fails with `org.bluez.Error.Failed`.
    fail_connect: bool,
    /// Hold a connection reply until the pairing screen has gone away.
    hold_connect: bool,
}

struct AgentManager {
    shared: Arc<Mutex<Shared>>,
}

#[zbus::interface(name = "org.bluez.AgentManager1")]
impl AgentManager {
    fn register_agent(
        &self,
        agent: OwnedObjectPath,
        capability: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        assert!(matches!(capability.as_str(), "KeyboardDisplay" | "NoInputNoOutput"), "capability {capability}");
        let slow = self.shared.lock().unwrap().slow;
        std::thread::sleep(slow);
        let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
        self.shared.lock().unwrap().agent = Some((sender, agent, capability));
        Ok(())
    }
    fn request_default_agent(&self, _agent: OwnedObjectPath) {
        self.shared.lock().unwrap().default_agent = true;
    }
    fn unregister_agent(&self, _agent: OwnedObjectPath) {
        self.shared.lock().unwrap().agent = None;
    }
}

struct Adapter {
    powered: bool,
    alias: String,
    discovering: bool,
    shared: Arc<Mutex<Shared>>,
}

#[zbus::interface(name = "org.bluez.Adapter1")]
impl Adapter {
    #[zbus(property)]
    fn address(&self) -> String {
        "00:00:00:00:00:01".into()
    }
    #[zbus(property)]
    fn powered(&self) -> bool {
        self.powered
    }
    #[zbus(property)]
    fn set_powered(&mut self, on: bool) {
        self.powered = on;
    }
    #[zbus(property)]
    fn power_state(&self) -> String {
        if self.powered {
            "on".into()
        } else if self.alias == "blocked" {
            "off-blocked".into()
        } else {
            "off".into()
        }
    }
    #[zbus(property)]
    fn alias(&self) -> String {
        self.alias.clone()
    }
    #[zbus(property)]
    fn set_alias(&mut self, alias: String) {
        self.alias = alias;
    }
    #[zbus(property)]
    fn discovering(&self) -> bool {
        self.discovering
    }
    #[zbus(property)]
    fn pairable(&self) -> bool {
        self.shared.lock().unwrap().pairable
    }
    #[zbus(property)]
    fn set_pairable(&mut self, on: bool) {
        self.shared.lock().unwrap().pairable = on;
    }
    #[zbus(property)]
    fn pairable_timeout(&self) -> u32 {
        self.shared.lock().unwrap().pairable_timeout
    }
    #[zbus(property)]
    fn set_pairable_timeout(&mut self, secs: u32) {
        self.shared.lock().unwrap().pairable_timeout = secs;
    }

    async fn start_discovery(
        &mut self,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        self.discovering = true;
        self.discovering_changed(&emitter).await?;
        server.at(FOUND, Device::new("AA:BB:CC:DD:EE:FF", "Phone", "phone", false)).await?;
        Ok(())
    }

    async fn stop_discovery(&mut self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> fdo::Result<()> {
        self.discovering = false;
        self.discovering_changed(&emitter).await?;
        Ok(())
    }

    async fn remove_device(
        &self,
        device: OwnedObjectPath,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> fdo::Result<()> {
        server.remove::<Battery, _>(device.as_str()).await.ok();
        server.remove::<Device, _>(device.as_str()).await?;
        Ok(())
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum BluezError {
    AuthenticationRejected(String),
    AuthenticationCanceled(String),
    Failed(String),
}

struct Device {
    address: String,
    alias: String,
    icon: String,
    paired: std::sync::atomic::AtomicBool,
    trusted: bool,
    connected: std::sync::atomic::AtomicBool,
    shared: Option<Arc<Mutex<Shared>>>,
}

impl Device {
    fn new(address: &str, alias: &str, icon: &str, paired: bool) -> Device {
        Device {
            address: address.into(),
            alias: alias.into(),
            icon: icon.into(),
            paired: paired.into(),
            trusted: false,
            connected: false.into(),
            shared: None,
        }
    }
}

#[zbus::interface(name = "org.bluez.Device1")]
impl Device {
    #[zbus(property)]
    fn address(&self) -> String {
        self.address.clone()
    }
    #[zbus(property)]
    fn alias(&self) -> String {
        self.alias.clone()
    }
    #[zbus(property)]
    fn name(&self) -> String {
        self.alias.clone()
    }
    #[zbus(property)]
    fn icon(&self) -> String {
        self.icon.clone()
    }
    #[zbus(property)]
    fn adapter(&self) -> OwnedObjectPath {
        path(ADAPTER)
    }
    #[zbus(property)]
    fn paired(&self) -> bool {
        self.paired.load(std::sync::atomic::Ordering::SeqCst)
    }
    #[zbus(property)]
    fn trusted(&self) -> bool {
        self.trusted
    }
    #[zbus(property)]
    fn set_trusted(&mut self, on: bool) {
        self.trusted = on;
    }
    #[zbus(property)]
    fn connected(&self) -> bool {
        self.connected.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Ask the registered agent to confirm 123456.
    async fn pair(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), BluezError> {
        let acl_connected = if let Some(shared) = &self.shared {
            let mut s = shared.lock().unwrap();
            s.trusted_before_pair = self.trusted;
            s.pairable_during_pair = s.pairable;
            s.acl_connected_after_pair
        } else {
            false
        };
        let agent = self.shared.as_ref().and_then(|s| s.lock().unwrap().agent.clone());
        let Some((sender, agent_path, _)) = agent else {
            return Err(BluezError::AuthenticationRejected("no agent".into()));
        };
        let me = header.path().map(|p| p.to_owned()).unwrap();
        let reply = conn
            .call_method(
                Some(sender.as_str()),
                agent_path.as_str(),
                Some("org.bluez.Agent1"),
                "RequestConfirmation",
                &(me, 123456u32),
            )
            .await;
        match reply {
            Ok(_) => {
                self.paired.store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = self.paired_changed(&emitter).await;
                if acl_connected {
                    self.connected.store(true, std::sync::atomic::Ordering::SeqCst);
                    let _ = self.connected_changed(&emitter).await;
                }
                Ok(())
            }
            Err(zbus::Error::MethodError(name, _, _)) if name.as_str() == "org.bluez.Error.Rejected" => {
                Err(BluezError::AuthenticationRejected("Rejected".into()))
            }
            Err(_) => Err(BluezError::AuthenticationCanceled("Canceled".into())),
        }
    }

    async fn connect(&mut self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> Result<(), BluezError> {
        let fail = if let Some(shared) = &self.shared {
            shared.lock().unwrap().connect_calls += 1;
            assert!(eventually(|| !shared.lock().unwrap().hold_connect));
            shared.lock().unwrap().fail_connect
        } else {
            false
        };
        if fail {
            self.connected.store(false, std::sync::atomic::Ordering::SeqCst);
            let _ = self.connected_changed(&emitter).await;
            return Err(BluezError::Failed("br-connection-create-socket".into()));
        }
        self.connected.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = self.connected_changed(&emitter).await;
        Ok(())
    }

    async fn disconnect(&mut self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> fdo::Result<()> {
        self.connected.store(false, std::sync::atomic::Ordering::SeqCst);
        self.connected_changed(&emitter).await?;
        Ok(())
    }
}

struct Battery;

#[zbus::interface(name = "org.bluez.Battery1")]
impl Battery {
    #[zbus(property)]
    fn percentage(&self) -> u8 {
        64
    }
}

fn serve(bus: &common::TestBus) -> (zbus::blocking::Connection, Arc<Mutex<Shared>>) {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let mut speaker = Device::new("11:22:33:44:55:66", "Speaker", "audio-card", false);
    speaker.shared = Some(shared.clone());
    let conn = bus
        .builder()
        .name("org.bluez")
        .unwrap()
        .serve_at("/", zbus::fdo::ObjectManager)
        .unwrap()
        .serve_at("/org/bluez", AgentManager { shared: shared.clone() })
        .unwrap()
        .serve_at(
            ADAPTER,
            Adapter { powered: true, alias: "ganymede".into(), discovering: false, shared: shared.clone() },
        )
        .unwrap()
        .serve_at(SPEAKER, speaker)
        .unwrap()
        .serve_at(SPEAKER, Battery)
        .unwrap()
        .build()
        .unwrap();
    (conn, shared)
}

#[test]
fn follows_adapters_and_devices() {
    let bus = test_bus!();
    let (_fake, _shared) = serve(&bus);
    let bt = Bluetooth::with_bus(bus.bus(), Wake::none());
    assert!(eventually(|| bt.snapshot().devices.len() == 1));
    let state = bt.snapshot();
    assert!(state.available && state.powered());
    let speaker = &state.devices[0];
    assert_eq!((speaker.name.as_str(), speaker.kind), ("Speaker", DeviceKind::Speaker));
    assert_eq!(speaker.battery, Some(64));

    bt.set_powered(ADAPTER, false).wait().unwrap();
    assert!(eventually(|| !bt.snapshot().powered()));
    bt.set_adapter_name(ADAPTER, "callisto").wait().unwrap();
    assert!(eventually(|| bt.snapshot().default_adapter().unwrap().alias == "callisto"));

    bt.start_discovery(ADAPTER).wait().unwrap();
    assert!(eventually(|| bt.snapshot().device(FOUND).is_some()));
    assert!(bt.snapshot().default_adapter().unwrap().discovering);
    assert_eq!(bt.snapshot().device(FOUND).unwrap().kind, DeviceKind::Phone);

    bt.remove(FOUND).wait().unwrap();
    assert!(eventually(|| bt.snapshot().device(FOUND).is_none()));
}

#[test]
fn pairing_only_leaves_trust_and_connection_to_the_caller() {
    let bus = test_bus!();
    let (_fake, _shared) = serve(&bus);
    let bt = Bluetooth::with_bus(bus.bus(), Wake::none());
    assert!(eventually(|| bt.available()));
    bt.register_agent(|prompt| prompt.responder.respond(PairingResponse::Accept)).wait().unwrap();
    bt.pair_only(SPEAKER).wait().unwrap();
    assert!(eventually(|| bt.snapshot().device(SPEAKER).is_some_and(|d| d.paired)));
    let state = bt.snapshot();
    let speaker = state.device(SPEAKER).unwrap();
    assert!(!speaker.trusted && !speaker.connected);
}

#[test]
fn pairing_asks_the_agent() {
    let bus = test_bus!();
    let (_fake, shared) = serve(&bus);
    let bt = Bluetooth::with_bus(bus.bus(), Wake::none());
    assert!(eventually(|| bt.available()));

    let prompts = Arc::new(Mutex::new(Vec::new()));
    let seen = prompts.clone();
    // The UI answers on its own thread, later.
    bt.register_agent(move |prompt| {
        seen.lock().unwrap().push((prompt.name.clone(), prompt.request.clone()));
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            match prompt.request {
                PairingRequest::Confirm(123456) => prompt.responder.respond(PairingResponse::Accept),
                _ => prompt.responder.reject(),
            }
        });
    })
    .wait()
    .unwrap();
    assert!(shared.lock().unwrap().default_agent);

    bt.pair(SPEAKER).wait().unwrap();
    assert_eq!(*prompts.lock().unwrap(), [("Speaker".to_owned(), PairingRequest::Confirm(123456))]);
    assert!(eventually(|| bt.snapshot().device(SPEAKER).is_some_and(|d| d.paired && d.trusted && d.connected)));

    bt.disconnect(SPEAKER).wait().unwrap();
    assert!(eventually(|| bt.snapshot().device(SPEAKER).is_some_and(|d| !d.connected)));

    bt.unregister_agent().wait().unwrap();
    assert!(shared.lock().unwrap().agent.is_none());
}

/// Settings registers the agent when its Bluetooth pane shows, from its UI
/// thread: a busy bluetoothd mustn't stop the window drawing or moving.
#[test]
fn registering_the_agent_never_waits_for_bluez() {
    let bus = test_bus!();
    let (_fake, shared) = serve(&bus);
    shared.lock().unwrap().slow = std::time::Duration::from_millis(800);
    let bt = Bluetooth::with_bus(bus.bus(), Wake::none());
    assert!(eventually(|| bt.available()));
    let asked = std::time::Instant::now();
    let first = bt.register_agent(|_| {});
    // The pane hidden and shown again at once: done in that order, so
    // the agent ends up registered.
    let _ = bt.unregister_agent();
    let again = bt.register_agent(|_| {});
    let took = asked.elapsed();
    assert!(took < std::time::Duration::from_millis(200), "the caller waited on BlueZ for {took:?}");
    first.wait().unwrap();
    again.wait().unwrap();
    assert!(shared.lock().unwrap().agent.is_some());
    assert!(shared.lock().unwrap().default_agent);
}

#[test]
fn a_rejected_code_fails_pairing() {
    let bus = test_bus!();
    let (_fake, _shared) = serve(&bus);
    let bt = Bluetooth::with_bus(bus.bus(), Wake::none());
    assert!(eventually(|| bt.available()));
    // Dropping the responder rejects.
    bt.register_agent(drop).wait().unwrap();
    let result = bt.pair(SPEAKER).wait();
    assert!(matches!(result, Err(Error::Rejected(_))), "{result:?}");
    assert!(!bt.snapshot().device(SPEAKER).unwrap().paired);
}

#[test]
fn without_bluez_nothing_is_there() {
    let bus = test_bus!();
    let bt = Bluetooth::with_bus(bus.bus(), Wake::none());
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(!bt.available());
    assert!(bt.snapshot().adapters.is_empty());
    assert!(bt.register_agent(|_| {}).wait().is_err());
}

#[test]
fn a_blocked_adapter_is_unblocked_before_powering_on() {
    let bus = test_bus!();
    let shared = Arc::new(Mutex::new(Shared::default()));
    let _fake = bus
        .builder()
        .name("org.bluez")
        .unwrap()
        .serve_at("/", zbus::fdo::ObjectManager)
        .unwrap()
        .serve_at("/org/bluez", AgentManager { shared: shared.clone() })
        .unwrap()
        .serve_at(ADAPTER, Adapter { powered: false, alias: "blocked".into(), discovering: false, shared })
        .unwrap()
        .build()
        .unwrap();
    let rfkill = std::env::temp_dir().join(format!("aizome-sys-bt-rfkill-{}", std::process::id()));
    std::fs::write(&rfkill, b"").unwrap();
    let bt = Bluetooth::with_bus(bus.bus(), Wake::none()).with_rfkill_device(rfkill.clone());
    assert!(eventually(|| bt.snapshot().default_adapter().is_some_and(|a| a.blocked())));
    bt.set_powered(ADAPTER, true).wait().unwrap();
    let written = std::fs::read(&rfkill).unwrap();
    std::fs::remove_file(&rfkill).unwrap();
    // struct rfkill_event { idx 0, type BLUETOOTH, op CHANGE_ALL, soft 0, hard 0 }
    assert_eq!(written, [0, 0, 0, 0, 2, 3, 0, 0]);
    assert!(eventually(|| bt.snapshot().powered()));
}

/// BlueZ's `Cancel` names no device: the agent says which one it was
/// about (the one it asked last), so the UI can close that question.
#[test]
fn a_cancel_from_bluez_names_the_device_it_was_about() {
    let bus = test_bus!();
    let (fake, shared) = serve(&bus);
    let bt = Bluetooth::with_bus(bus.bus(), Wake::none());
    assert!(eventually(|| bt.available()));
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let seen = prompts.clone();
    bt.register_agent(move |p| seen.lock().unwrap().push(p)).wait().unwrap();
    let pairing = bt.pair(SPEAKER);
    assert!(eventually(|| prompts.lock().unwrap().len() == 1));
    let (sender, agent, _) = shared.lock().unwrap().agent.clone().unwrap();
    fake.call_method(Some(sender.as_str()), agent.as_str(), Some("org.bluez.Agent1"), "Cancel", &()).unwrap();
    assert!(eventually(|| prompts.lock().unwrap().len() == 2));
    {
        let p = &prompts.lock().unwrap()[1];
        assert_eq!(p.request, PairingRequest::Cancelled);
        assert_eq!(p.device, SPEAKER);
    }
    // The question left unanswered is a no: pairing ends.
    let first = prompts.lock().unwrap().remove(0);
    first.responder.reject();
    assert!(pairing.wait().is_err());
}

#[test]
fn pair_controller_registers_no_input_agent_pauses_discovery_and_trusts_first() {
    let bus = test_bus!();
    let (_fake, shared) = serve(&bus);
    let bt = Bluetooth::with_bus(bus.bus(), Wake::none());
    assert!(eventually(|| bt.available()));

    bt.register_agent_with(AgentCapability::NoInputNoOutput, |p| p.responder.accept()).wait().unwrap();
    assert_eq!(shared.lock().unwrap().agent.as_ref().map(|a| a.2.as_str()), Some("NoInputNoOutput"));

    bt.start_discovery(ADAPTER).wait().unwrap();
    assert!(eventually(|| bt.snapshot().default_adapter().is_some_and(|a| a.discovering)));

    bt.pair_controller(SPEAKER).wait().unwrap();
    let s = shared.lock().unwrap();
    assert!(s.trusted_before_pair, "controller trusted before pairing");
    assert!(s.pairable_during_pair, "adapter is bondable while pairing");
    assert_eq!(s.pairable_timeout, 180, "bounded PairableTimeout set before enabling");
    assert!(!s.pairable, "adapter Pairable restored to false after pairing finishes");
    drop(s);
    assert!(eventually(|| bt.snapshot().default_adapter().is_some_and(|a| !a.discovering)));
    assert!(eventually(|| bt.snapshot().device(SPEAKER).is_some_and(|d| d.paired && d.trusted && d.connected)));
}

#[test]
fn pair_controller_rolls_back_trust_when_pairing_fails() {
    let bus = test_bus!();
    let (_fake, shared) = serve(&bus);
    let bt = Bluetooth::with_bus(bus.bus(), Wake::none());
    assert!(eventually(|| bt.available()));
    bt.register_agent_with(AgentCapability::NoInputNoOutput, drop).wait().unwrap();

    assert!(bt.pair_controller(SPEAKER).wait().is_err());
    assert!(!shared.lock().unwrap().pairable, "adapter Pairable restored to false on failure");
    assert!(eventually(|| bt.snapshot().device(SPEAKER).is_some_and(|d| !d.paired && !d.trusted)));
}

#[test]
fn pair_controller_still_connects_profiles_when_acl_is_temporarily_up() {
    let bus = test_bus!();
    let (_fake, shared) = serve(&bus);
    shared.lock().unwrap().acl_connected_after_pair = true;
    let bt = Bluetooth::with_bus(bus.bus(), Wake::none());
    assert!(eventually(|| bt.available()));
    bt.register_agent(|p| p.responder.accept()).wait().unwrap();

    bt.pair_controller(SPEAKER).wait().unwrap();
    assert_eq!(shared.lock().unwrap().connect_calls, 1, "Connect() must still run to bring up HID profiles");
}

#[test]
fn pair_controller_removes_half_paired_device_when_connect_fails() {
    let bus = test_bus!();
    let (_fake, shared) = serve(&bus);
    shared.lock().unwrap().fail_connect = true;
    let bt = Bluetooth::with_bus(bus.bus(), Wake::none());
    assert!(eventually(|| bt.available()));
    bt.register_agent(|p| p.responder.accept()).wait().unwrap();

    assert!(bt.pair_controller(SPEAKER).wait().is_err());
    assert!(eventually(|| bt.snapshot().device(SPEAKER).is_none()), "half-paired device should be removed");
}

#[test]
fn closing_the_controller_screen_stops_retries_and_preserves_the_bond() {
    let bus = test_bus!();
    let (_fake, shared) = serve(&bus);
    shared.lock().unwrap().fail_connect = true;

    // Leave with Connect in flight, first when pairing and then when
    // reconnecting the same controller from a new screen.
    for attempt in 1..=2 {
        let bt = Bluetooth::with_bus(bus.bus(), Wake::none());
        assert!(eventually(|| bt.available()));
        shared.lock().unwrap().hold_connect = true;
        let task = if attempt == 1 {
            bt.register_agent(|p| p.responder.accept()).wait().unwrap();
            bt.pair_controller(SPEAKER)
        } else {
            assert!(bt.snapshot().device(SPEAKER).is_some_and(|d| d.paired && d.trusted));
            bt.connect_controller(SPEAKER)
        };
        assert!(eventually(|| shared.lock().unwrap().connect_calls == attempt));
        drop(bt);
        shared.lock().unwrap().hold_connect = false;
        assert_eq!(task.wait(), Err(Error::Cancelled));
        assert_eq!(shared.lock().unwrap().connect_calls, attempt);
    }

    shared.lock().unwrap().fail_connect = false;
    let bt = Bluetooth::with_bus(bus.bus(), Wake::none());
    assert!(eventually(|| bt.snapshot().device(SPEAKER).is_some_and(|d| d.paired && d.trusted)));
    bt.connect_controller(SPEAKER).wait().unwrap();
}

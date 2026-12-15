//! Bluetooth: the switch and the name others see, the devices paired with
//! this computer (connect, disconnect, rename, connect automatically,
//! forget, battery), and devices nearby (pair, which connects). While the
//! pane shows, the computer is discoverable and looks for devices, as
//! macOS's Bluetooth settings do, and answers pairing: a code to compare,
//! one to type in, or one to show, in a sheet.
//!
//! And LE privacy (`aizome_sys::bluetooth::privacy`), which Xbox
//! controllers need: a switch, and Restart Bluetooth when what bluetoothd
//! runs with isn't what it would start with (the switch changed, or an
//! update changed its settings). Bluetooth restarts only from that button.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aizome_kit::prelude::*;
use aizome_kit::{TimerHandle, column, row};
use aizome_sys::bluetooth::privacy::{self, Choice, Restart, Running, Status, Why};
use aizome_sys::bluetooth::{
    Adapter, Bluetooth as Bluez, BluetoothState, Device, DeviceKind, PairingPrompt, PairingRequest, PairingResponse,
    Responder,
};
use aizome_sys::{Error, Task};

use crate::form::{self, Row};
use crate::pane::{Confirm, Group, Pane, PaneCx, SettingEntry, Tile, ViewCx};
use crate::panes::hw::{signal, spinner};
use crate::system::Cell;
use crate::widgets::{PressStyle, press, tile};

/// What a pairing of ours that fails is said as (and how its end is told).
const PAIRING: &str = "Couldn't pair";

/// Whether a question only shows a code (no answer but Cancel).
fn is_display(r: &PairingRequest) -> bool {
    matches!(r, PairingRequest::DisplayPasskey { .. } | PairingRequest::DisplayPinCode(_))
}

/// BlueZ, live or the sample.
pub enum Bt {
    None,
    Live(Bluez),
    Sample(Cell<BluetoothState>),
}

impl Bt {
    pub fn snapshot(&self) -> Arc<BluetoothState> {
        match self {
            Bt::None => Arc::new(BluetoothState::default()),
            Bt::Live(b) => b.snapshot(),
            Bt::Sample(c) => c.get(),
        }
    }

    fn sample_device(&self, path: &str, f: impl FnOnce(&mut Device)) -> Task<()> {
        match self {
            Bt::Sample(c) => {
                let path = path.to_owned();
                c.update(move |s| {
                    if let Some(d) = s.devices.iter_mut().find(|d| d.path == path) {
                        f(d);
                    }
                })
            }
            _ => Task::ready(Err(Error::Unavailable("BlueZ".into()))),
        }
    }

    fn set_powered(&self, adapter: &str, on: bool) -> Task<()> {
        match self {
            Bt::Live(b) => b.set_powered(adapter, on),
            Bt::Sample(c) => c.update(move |s| {
                for a in &mut s.adapters {
                    a.powered = on;
                    a.power_state = if on { "on".into() } else { "off".into() };
                    a.discovering = on;
                }
                if !on {
                    for d in &mut s.devices {
                        d.connected = false;
                    }
                }
            }),
            Bt::None => Task::ready(Err(Error::Unavailable("BlueZ".into()))),
        }
    }

    fn set_name(&self, adapter: &str, name: &str) -> Task<()> {
        match self {
            Bt::Live(b) => b.set_adapter_name(adapter, name),
            Bt::Sample(c) => {
                let name = name.to_owned();
                c.update(move |s| {
                    for a in &mut s.adapters {
                        a.alias = name.clone();
                    }
                })
            }
            Bt::None => Task::ready(Err(Error::Unavailable("BlueZ".into()))),
        }
    }

    fn connect(&self, device: &str) -> Task<()> {
        match self {
            Bt::Live(b) => b.connect(device),
            _ => self.sample_device(device, |d| d.connected = true),
        }
    }

    fn disconnect(&self, device: &str) -> Task<()> {
        match self {
            Bt::Live(b) => b.disconnect(device),
            _ => self.sample_device(device, |d| d.connected = false),
        }
    }

    fn set_trusted(&self, device: &str, on: bool) -> Task<()> {
        match self {
            Bt::Live(b) => b.set_trusted(device, on),
            _ => self.sample_device(device, move |d| d.trusted = on),
        }
    }

    fn rename(&self, device: &str, name: &str) -> Task<()> {
        match self {
            Bt::Live(b) => b.rename_device(device, name),
            _ => {
                let name = name.to_owned();
                self.sample_device(device, move |d| d.name = name)
            }
        }
    }

    /// Stop a pairing that only shows a code (its sheet's Cancel).
    fn cancel_pairing(&self, device: &str) -> Task<()> {
        match self {
            Bt::Live(b) => b.cancel_pairing(device),
            _ => Task::ready(Ok(())),
        }
    }

    fn remove(&self, device: &str) -> Task<()> {
        match self {
            Bt::Live(b) => b.remove(device),
            Bt::Sample(c) => {
                let device = device.to_owned();
                c.update(move |s| s.devices.retain(|d| d.path != device))
            }
            Bt::None => Task::ready(Err(Error::Unavailable("BlueZ".into()))),
        }
    }
}

/// The glyph for a kind of device.
pub fn glyph(kind: DeviceKind) -> Icon {
    match kind {
        DeviceKind::Headset => Icon::Headset,
        DeviceKind::Headphones => Icon::Headphones,
        DeviceKind::Speaker => Icon::Speaker,
        DeviceKind::Microphone => Icon::Mic,
        DeviceKind::Keyboard => Icon::Keyboard,
        DeviceKind::Mouse => Icon::Mouse,
        DeviceKind::Gamepad => Icon::Gamepad2,
        DeviceKind::Tablet => Icon::Tablet,
        DeviceKind::Phone => Icon::Smartphone,
        DeviceKind::Computer => Icon::Laptop,
        DeviceKind::Watch => Icon::Watch,
        DeviceKind::Printer => Icon::Printer,
        DeviceKind::Camera => Icon::Camera,
        DeviceKind::Tv => Icon::Tv,
        DeviceKind::Network => Icon::Router,
        DeviceKind::Other => Icon::Bluetooth,
    }
}

/// "Headphones", "Mouse".
pub fn kind_words(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Headset => "Headset",
        DeviceKind::Headphones => "Headphones",
        DeviceKind::Speaker => "Speaker",
        DeviceKind::Microphone => "Microphone",
        DeviceKind::Keyboard => "Keyboard",
        DeviceKind::Mouse => "Mouse",
        DeviceKind::Gamepad => "Game controller",
        DeviceKind::Tablet => "Tablet",
        DeviceKind::Phone => "Phone",
        DeviceKind::Computer => "Computer",
        DeviceKind::Watch => "Watch",
        DeviceKind::Printer => "Printer",
        DeviceKind::Camera => "Camera",
        DeviceKind::Tv => "Display",
        DeviceKind::Network => "Network access point",
        DeviceKind::Other => "Device",
    }
}

/// Signal strength from RSSI, in four steps.
pub fn rssi_bars(rssi: i16) -> u8 {
    match rssi {
        -60.. => 4,
        -70..=-61 => 3,
        -80..=-71 => 2,
        _ => 1,
    }
}

fn battery_icon(level: u8) -> Icon {
    match level {
        70.. => Icon::BatteryFull,
        35..=69 => Icon::BatteryMedium,
        _ => Icon::BatteryLow,
    }
}

/// What BlueZ asks, as the pane keeps it (the answer goes back through the
/// responder kept beside it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub id: u64,
    pub generation: u64,
    pub device: String,
    pub name: String,
    pub request: PairingRequest,
    /// What's typed for a PIN or passkey.
    pub typed: String,
}

#[derive(Clone, Debug)]
pub enum Msg {
    Power(bool),
    Powered(bool, Result<(), Error>),
    NameText(String),
    Rename,
    Connect(String),
    Disconnect(String),
    Pair(String),
    Expand(Option<String>),
    Trusted(String, bool),
    DeviceName(String),
    RenameDevice(String),
    Forget(String),
    ForgetNow(String),
    Forgot(u64, Option<String>, Result<(), Error>),
    /// BlueZ asks something while pairing.
    Prompted(Prompt),
    PromptTyped(String),
    Answer(bool),
    Done(String, String, Result<(), Error>),
    /// The pairing agent was registered, or not.
    Agent(Result<(), Error>),
    /// The privacy switch.
    Privacy(bool),
    /// Undo a pending turn-on choice (restoring the previous choice, including Automatic).
    PrivacyCancel,
    /// The choice kept, or not.
    PrivacySet(Choice, Result<(), Error>),
    /// Restart Bluetooth (its button).
    Restart,
    Restarted(Result<(), Error>),
    /// Look again at what bluetoothd runs with (an update may change it
    /// while the pane shows).
    PrivacyCheck,
    /// A request to be discoverable or to look for devices ended (tagged with
    /// the pane visit / adapter round that issued it).
    Looked(u64, Result<(), Error>),
    /// Ask again after one failed.
    LookAgain,
}

pub struct Bluetooth {
    bt: Bt,
    /// The adapter's name, as being typed.
    name: Option<String>,
    /// The device whose options are open.
    expanded: Option<String>,
    device_name: String,
    /// Devices being paired, connected or disconnected.
    busy: HashSet<String>,
    prompt: Option<Prompt>,
    responders: Arc<Mutex<HashMap<u64, (u64, Responder)>>>,
    prompt_counter: Arc<std::sync::atomic::AtomicU64>,
    next_prompt: u64,
    /// Adapters where this pane started discovery (released on switch or hide).
    discovering_adapters: HashSet<String>,
    /// Adapters this pane made discoverable (released on switch or hide).
    discoverable_adapters: HashSet<String>,
    /// The BlueZ bus-owner generation for which the pairing agent is registered.
    agent_generation: Option<u64>,
    /// Last observed BlueZ bus-owner generation while `available`.
    seen_generation: u64,
    /// The pane shows.
    showing: bool,
    /// Monotonic token incremented on hide, adapter switch, and BlueZ restart
    /// so stale discovery completions cannot mutate current backoff state.
    look_visit: u64,
    /// Requests to be discoverable and to look for devices still out.
    look_pending: usize,
    /// Whether any request in the current discovery round failed.
    look_round_failed: bool,
    /// Rounds of them that failed in a row (BlueZ starting, say): the next
    /// waits longer.
    look_failures: u32,
    /// Earliest time to retry discovery after a failure.
    look_retry_after: Option<Instant>,
    look_retry_timer: Option<TimerHandle>,
    /// The adapter last turned on or off here: it stays the one shown, or
    /// another, still on, would take its place (the default is the first
    /// powered one) and the switch would spring back on.
    pinned: Option<String>,
    /// LE privacy; none where Aizome doesn't choose it. The sample's
    /// changes only here.
    privacy: Option<Status>,
    /// The adapter power switch is changing (mutually gated with `restarting`).
    power_busy: bool,
    /// The switch's change is being kept.
    privacy_busy: bool,
    /// Bluetooth is restarting from here.
    restarting: bool,
    /// Captured at `Msg::Restart` so `PrivacyCheck` rewriting `state.toml`
    /// mid-restart does not swap the warning subtitle back to "Devices reconnect".
    restarting_turns_on: bool,
    /// The pane caught up with BlueZ's return since the restart from here
    /// began: the restart's end doesn't do it again.
    caught_up: bool,
    /// Uppercase device addresses that have connected with privacy on or been
    /// forgotten during `working_generation`, suppressing the startup
    /// "Pair again to use with privacy on" hint.
    working_addrs: HashSet<String>,
    working_generation: u64,
    privacy_timer: Option<TimerHandle>,
    /// The kernel has Bluetooth (an adapter): BlueZ not running is then a
    /// fault to restart from, and without it, no adapter to use. Read with
    /// the privacy.
    kernel_bluetooth: bool,
}

impl Default for Bluetooth {
    fn default() -> Bluetooth {
        Bluetooth {
            bt: Bt::None,
            name: None,
            expanded: None,
            device_name: String::new(),
            busy: HashSet::new(),
            prompt: None,
            responders: Arc::new(Mutex::new(HashMap::new())),
            prompt_counter: Arc::new(std::sync::atomic::AtomicU64::new(1_000)),
            next_prompt: 1,
            discovering_adapters: HashSet::new(),
            discoverable_adapters: HashSet::new(),
            pinned: None,
            power_busy: false,
            agent_generation: None,
            seen_generation: 0,
            showing: false,
            look_visit: 0,
            look_pending: 0,
            look_round_failed: false,
            look_failures: 0,
            look_retry_after: None,
            look_retry_timer: None,
            privacy: None,
            privacy_busy: false,
            restarting: false,
            restarting_turns_on: false,
            caught_up: false,
            working_addrs: HashSet::new(),
            working_generation: 0,
            privacy_timer: None,
            kernel_bluetooth: false,
        }
    }
}

impl Bluetooth {
    fn adapter(&self) -> Option<Adapter> {
        shown_adapter(&self.bt.snapshot(), self.pinned.as_deref())
    }

    fn act(&mut self, cx: &mut PaneCx<Msg>, what: &str, device: &str, task: Task<()>) {
        let (what, device) = (what.to_owned(), device.to_owned());
        cx.wait(task, move |r| Msg::Done(what, device, r));
    }

    fn clear_look_retry(&mut self, cx: &mut PaneCx<Msg>) {
        if let Some(t) = self.look_retry_timer.take() {
            cx.cancel(t);
        }
        self.look_retry_after = None;
        self.look_failures = 0;
    }

    /// Stop discovery and undo discoverability on any tracked adapter other
    /// than `keep` (or all tracked adapters when `keep` is `None`).
    fn release_adapters(&mut self, cx: &mut PaneCx<Msg>, keep: Option<&str>) {
        let Bt::Live(b) = &self.bt else { return };
        let to_hide: Vec<String> =
            self.discoverable_adapters.iter().filter(|p| keep != Some(p.as_str())).cloned().collect();
        let to_stop: Vec<String> =
            self.discovering_adapters.iter().filter(|p| keep != Some(p.as_str())).cloned().collect();
        for path in &to_hide {
            self.discoverable_adapters.remove(path);
        }
        for path in &to_stop {
            self.discovering_adapters.remove(path);
        }
        if !b.snapshot().available {
            return;
        }
        // Clear Discoverable before StopDiscovery: if AdapterQueue::DRAIN cuts
        // off a slow StopDiscovery on exit, Discoverable=false has already run
        // so the host isn't left discoverable while BlueZ still drops our
        // discovery session on disconnect.
        for path in to_hide {
            let t = b.set_discoverable(&path, false);
            cx.wait(t, |_| Msg::Done(String::new(), String::new(), Ok(())));
        }
        for path in to_stop {
            let t = b.stop_discovery(&path);
            cx.wait(t, |_| Msg::Done(String::new(), String::new(), Ok(())));
        }
    }

    /// Discoverable and looking for devices while the pane shows, asked
    /// for whenever BlueZ says it isn't: it forgets both when it restarts
    /// and when the adapter goes off. One round of requests at a time; the
    /// next waits for BlueZ to say what changed, or, if one failed (BlueZ
    /// still starting up the adapter), a moment, longer each time.
    fn look(&mut self, cx: &mut PaneCx<Msg>) {
        let snapshot = match &self.bt {
            Bt::Live(b) => b.snapshot(),
            _ => return,
        };
        if !self.showing || !snapshot.available {
            return;
        }
        let active = shown_adapter(&snapshot, self.pinned.as_deref());
        let active_path = active.as_ref().map(|a| a.path.as_str());
        let switched = self.discovering_adapters.iter().any(|p| active_path != Some(p.as_str()))
            || self.discoverable_adapters.iter().any(|p| active_path != Some(p.as_str()));
        if switched {
            self.release_adapters(cx, active_path);
            self.look_visit = self.look_visit.wrapping_add(1);
            self.look_pending = 0;
            self.look_round_failed = false;
            self.clear_look_retry(cx);
        }
        let Some(a) = active else { return };
        if !a.powered {
            self.release_adapters(cx, None);
            return;
        }
        if self.look_pending > 0 || self.look_retry_after.is_some_and(|until| Instant::now() < until) {
            return;
        }
        let Bt::Live(b) = &self.bt else { return };
        let mut asked = Vec::new();
        if !a.discoverable {
            self.discoverable_adapters.insert(a.path.clone());
            asked.push(b.set_discoverable(&a.path, true));
        }
        if !a.discovering {
            self.discovering_adapters.insert(a.path.clone());
            asked.push(b.start_discovery(&a.path));
        }
        if asked.is_empty() {
            return;
        }
        let visit = self.look_visit;
        self.look_pending = asked.len();
        self.look_round_failed = false;
        for t in asked {
            cx.wait(t, move |r| Msg::Looked(visit, r));
        }
    }

    /// Answer pairing while the pane shows: register the agent once per BlueZ
    /// bus-owner generation.
    fn register_agent(&mut self, cx: &mut PaneCx<Msg>, generation: u64) {
        let Bt::Live(b) = &self.bt else { return };
        if generation == 0 || self.agent_generation == Some(generation) {
            return;
        }
        let tx = cx.stream();
        let responders = self.responders.clone();
        let counter = self.prompt_counter.clone();
        // On the agent's own thread: BlueZ can take seconds to answer,
        // and the window must keep moving and drawing meanwhile.
        let registered = b.register_agent(move |p: PairingPrompt| {
            let id = counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            responders.lock().unwrap_or_else(|e| e.into_inner()).insert(id, (generation, p.responder));
            tx.send(Msg::Prompted(Prompt {
                id,
                generation,
                device: p.device,
                name: p.name,
                request: p.request,
                typed: String::new(),
            }));
        });
        self.agent_generation = Some(generation);
        cx.wait(registered, Msg::Agent);
    }

    /// Note paired devices currently connected with privacy on in this BlueZ
    /// generation so we stop telling the user they need to be re-paired once
    /// they work. Clears automatically whenever BlueZ restarts (including while
    /// the Bluetooth pane was hidden).
    fn record_working(&mut self, state: &BluetoothState) {
        if !state.available {
            return;
        }
        if state.generation != self.working_generation {
            self.working_addrs.clear();
            self.working_generation = state.generation;
        }
        if !self.privacy.as_ref().and_then(|s| s.running.as_ref()).is_some_and(|r| r.privacy) {
            return;
        }
        for d in state.paired() {
            if d.connected {
                self.working_addrs.insert(d.address.to_ascii_uppercase());
            }
        }
    }

    /// LE privacy as the system has it now (the sample's stays as changed).
    fn read_privacy(&mut self) {
        if let Bt::Live(b) = &self.bt {
            self.kernel_bluetooth = aizome_sys::bluetooth::kernel_has_bluetooth();
            let state = b.snapshot();
            let status = Status::read().map(|s| {
                if state.available {
                    let adapters: Vec<&str> = state.adapters.iter().map(|a| a.address.as_str()).collect();
                    let paired: Vec<&str> = state.paired().map(|d| d.address.as_str()).collect();
                    s.with_live_state(&adapters, &paired)
                } else {
                    s
                }
            });
            self.privacy = status;
        }
    }

    /// BlueZ started again (from here, or elsewhere): invalidate any stale
    /// pairing prompt from the prior daemon, re-register the agent for the new
    /// generation, and resume looking for devices.
    fn bluez_back(&mut self, cx: &mut PaneCx<Msg>, generation: u64) {
        self.seen_generation = generation;
        self.caught_up = true;
        self.working_addrs.clear();
        self.working_generation = generation;
        self.close_prompt(None, cx);
        self.responders.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.look_visit = self.look_visit.wrapping_add(1);
        self.look_pending = 0;
        self.look_round_failed = false;
        self.clear_look_retry(cx);
        self.read_privacy();
        if !self.showing {
            return;
        }
        self.agent_generation = None;
        self.register_agent(cx, generation);
        self.look(cx);
    }

    /// Close the question showing, if it's about `device` (any device for
    /// none); its responder goes (a question left unanswered is a no).
    fn close_prompt(&mut self, device: Option<&str>, cx: &mut PaneCx<Msg>) -> bool {
        let Some(p) = self.prompt.as_ref() else { return false };
        if device.is_some_and(|d| !d.is_empty() && d != p.device) {
            return false;
        }
        let id = p.id;
        self.prompt = None;
        self.responders.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        cx.close_sheet();
        true
    }

    fn answer(&mut self, accept: bool, cx: &mut PaneCx<Msg>) {
        let Some(p) = self.prompt.take() else { return };
        cx.close_sheet();
        let responder = self
            .responders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&p.id)
            .filter(|(generation, _)| *generation == p.generation)
            .map(|(_, r)| r);
        // A code only shown, cancelled: BlueZ is told to stop pairing.
        if !accept && is_display(&p.request) {
            let t = self.bt.cancel_pairing(&p.device);
            cx.wait(t, |_| Msg::Done(String::new(), String::new(), Ok(())));
        }
        let response = if !accept {
            PairingResponse::Reject
        } else {
            match &p.request {
                PairingRequest::PinCode => PairingResponse::PinCode(p.typed.trim().to_owned()),
                PairingRequest::Passkey => PairingResponse::Passkey(p.typed.trim().parse().unwrap_or(0)),
                _ => PairingResponse::Accept,
            }
        };
        match responder {
            Some(r) => r.respond(response),
            None if matches!(self.bt, Bt::Sample(_)) => {
                // The sample pairs when the code is accepted.
                if accept {
                    let t = self.bt.sample_device(&p.device, |d| {
                        d.paired = true;
                        d.trusted = true;
                        d.connected = true;
                    });
                    self.act(cx, PAIRING, &p.device, t);
                } else {
                    self.busy.remove(&p.device);
                }
            }
            None => {}
        }
        if !accept {
            self.busy.remove(&p.device);
        }
    }
}

impl Pane for Bluetooth {
    type Msg = Msg;

    fn id(&self) -> &'static str {
        "bluetooth"
    }

    fn title(&self) -> &'static str {
        "Bluetooth"
    }

    fn icon(&self) -> Icon {
        Icon::Bluetooth
    }

    fn tile(&self) -> Tile {
        Tile::Ai
    }

    fn group(&self) -> Group {
        Group::Connections
    }

    fn keywords(&self) -> &'static [&'static str] {
        &["pair", "headphones", "mouse", "keyboard", "wireless", "devices", "bluez"]
    }

    fn entries(&self) -> Vec<SettingEntry> {
        vec![
            SettingEntry::new("bluetooth", "Bluetooth").keywords(&["turn off", "radio"]),
            SettingEntry::new("name", "Name").keywords(&["discoverable", "rename", "visible as"]),
            SettingEntry::new("devices", "My Devices").keywords(&[
                "paired",
                "connect",
                "disconnect",
                "forget",
                "battery",
            ]),
            SettingEntry::new("nearby", "Nearby Devices").keywords(&["pair", "add", "discover", "scan"]),
            SettingEntry::new("privacy", "Privacy").keywords(&[
                "xbox",
                "controller",
                "gamepad",
                "address",
                "identity",
                "restart bluetooth",
            ]),
        ]
    }

    fn shown(&mut self, cx: &mut PaneCx<Msg>) {
        self.showing = true;
        if matches!(self.bt, Bt::None) {
            let wake = cx.wake();
            self.bt = if cx.sample() {
                Bt::Sample(Cell::new(
                    crate::panes::hw::live_snapshot(
                        || Bluez::new(aizome_sys::Wake::none()),
                        |b| b.available(),
                        |b| b.snapshot(),
                    )
                    .unwrap_or_else(sample),
                    wake,
                ))
            } else {
                Bt::Live(Bluez::new(wake))
            };
            if let Bt::Sample(_) = self.bt {
                self.privacy = Some(sample_privacy());
            }
        }
        let state = self.bt.snapshot();
        if state.available {
            self.seen_generation = state.generation;
        }
        self.read_privacy();
        self.record_working(&state);
        if matches!(self.bt, Bt::Live(_)) && self.privacy_timer.is_none() {
            self.privacy_timer = Some(cx.every(Duration::from_secs(2), Msg::PrivacyCheck));
        }
        if state.available {
            self.register_agent(cx, state.generation);
        }
        self.look(cx);
    }

    fn system_changed(&mut self, cx: &mut PaneCx<Msg>) {
        let state = self.bt.snapshot();
        if !state.available {
            self.discoverable_adapters.clear();
            self.discovering_adapters.clear();
        }
        if state.available && state.generation != self.seen_generation {
            self.bluez_back(cx, state.generation);
        } else if state.available && self.showing && self.agent_generation != Some(state.generation) {
            self.register_agent(cx, state.generation);
        } else if state.available && self.privacy.is_some() {
            self.read_privacy();
        }
        self.record_working(&state);
        // BlueZ's adapter may only be known a moment after the pane shows,
        // be turned on, or have forgotten (a restart).
        self.look(cx);
        // A code shown to a device that paired by itself (it started it):
        // done once it's paired.
        if let Some(p) = &self.prompt
            && is_display(&p.request)
            && state.device(&p.device).is_some_and(|d| d.paired)
        {
            let device = p.device.clone();
            self.close_prompt(Some(&device), cx);
        }
    }

    fn hidden(&mut self, cx: &mut PaneCx<Msg>) {
        self.showing = false;
        self.look_visit = self.look_visit.wrapping_add(1);
        self.look_pending = 0;
        self.look_round_failed = false;
        if let Some(t) = self.privacy_timer.take() {
            cx.cancel(t);
        }
        self.clear_look_retry(cx);
        self.release_adapters(cx, None);
        if let Bt::Live(b) = &self.bt {
            // Done after the registration, on the agent's thread.
            let _ = b.unregister_agent();
            self.agent_generation = None;
        }
    }

    fn update(&mut self, msg: Msg, cx: &mut PaneCx<Msg>) {
        match msg {
            Msg::Power(on) => {
                if self.power_busy || self.restarting {
                    return;
                }
                let Some(a) = self.adapter() else { return };
                self.pinned = Some(a.path.clone());
                self.power_busy = true;
                let t = self.bt.set_powered(&a.path, on);
                cx.wait(t, move |r| Msg::Powered(on, r));
            }
            Msg::Powered(on, result) => {
                self.power_busy = false;
                match result {
                    // On now: look for devices, and be found.
                    Ok(()) if on => self.look(cx),
                    Ok(()) => {}
                    Err(e) => cx.failed(
                        if on { "Couldn't turn Bluetooth on" } else { "Couldn't turn Bluetooth off" },
                        reason(&e),
                    ),
                }
            }
            Msg::NameText(t) => self.name = Some(t),
            Msg::Rename => {
                let (Some(a), Some(name)) = (self.adapter(), self.name.take()) else { return };
                let name = name.trim().to_owned();
                if name.is_empty() || name == a.alias {
                    return;
                }
                let t = self.bt.set_name(&a.path, &name);
                self.act(cx, "Couldn't rename this computer", "", t);
            }
            Msg::Connect(d) => {
                self.busy.insert(d.clone());
                let t = self.bt.connect(&d);
                self.act(cx, "Couldn't connect", &d, t);
            }
            Msg::Disconnect(d) => {
                self.busy.insert(d.clone());
                let t = self.bt.disconnect(&d);
                self.act(cx, "Couldn't disconnect", &d, t);
            }
            Msg::Pair(d) => {
                self.busy.insert(d.clone());
                match &self.bt {
                    Bt::Live(b) => {
                        let t = b.pair(&d);
                        self.act(cx, PAIRING, &d, t);
                    }
                    Bt::Sample(c) => {
                        // The sample asks to compare a code, as most devices do.
                        let name = c.get().device(&d).map(|x| x.name.clone()).unwrap_or_default();
                        let id = self.next_prompt;
                        self.next_prompt += 1;
                        cx.send(Msg::Prompted(Prompt {
                            id,
                            generation: 1,
                            device: d,
                            name,
                            request: PairingRequest::Confirm(482_913),
                            typed: String::new(),
                        }));
                    }
                    Bt::None => {}
                }
            }
            Msg::Expand(d) => {
                self.device_name =
                    d.as_deref().and_then(|p| self.bt.snapshot().device(p).map(|x| x.name.clone())).unwrap_or_default();
                self.expanded = if self.expanded == d { None } else { d };
            }
            Msg::Trusted(d, on) => {
                let t = self.bt.set_trusted(&d, on);
                self.act(cx, "Couldn't change it", "", t);
            }
            Msg::DeviceName(n) => self.device_name = n,
            Msg::RenameDevice(d) => {
                let name = self.device_name.trim().to_owned();
                if !name.is_empty() {
                    let t = self.bt.rename(&d, &name);
                    self.act(cx, "Couldn't rename it", "", t);
                }
            }
            Msg::Forget(d) => {
                let name = self.bt.snapshot().device(&d).map(|x| x.name.clone()).unwrap_or_default();
                cx.confirm(
                    Confirm::new(
                        format!("Forget “{name}”?"),
                        "It's unpaired from this computer. To use it again, pair it again.",
                        "Forget Device",
                        Msg::ForgetNow(d),
                    )
                    .destructive(),
                );
            }
            Msg::ForgetNow(d) => {
                let snap = self.bt.snapshot();
                let generation = snap.generation;
                let addr = snap.device(&d).map(|dev| dev.address.to_ascii_uppercase());
                self.expanded = None;
                let t = self.bt.remove(&d);
                cx.wait(t, move |r| Msg::Forgot(generation, addr, r));
            }
            Msg::Forgot(generation, addr, result) => match result {
                Ok(()) => {
                    if let Some(addr) = addr
                        && generation == self.working_generation
                        && self.privacy.as_ref().and_then(|s| s.running.as_ref()).is_some_and(|r| r.privacy)
                    {
                        self.working_addrs.insert(addr);
                    }
                }
                Err(e) => cx.failed("Couldn't forget it", reason(&e)),
            },
            Msg::Prompted(p) => {
                if matches!(self.bt, Bt::Live(_)) && p.generation != self.seen_generation {
                    self.responders.lock().unwrap_or_else(|e| e.into_inner()).remove(&p.id);
                    return;
                }
                if p.request == PairingRequest::Cancelled {
                    // BlueZ gave up (the agent names the device it asked
                    // about; none closes whatever shows). A pairing of ours
                    // ends with its task, which says why.
                    self.close_prompt(Some(&p.device), cx);
                    return;
                }
                // A question has no spinner of its own: a device spins
                // while a pairing of ours runs (it ends with its task), and
                // one that asked by itself (Authorize) doesn't.
                let typing = matches!(p.request, PairingRequest::PinCode | PairingRequest::Passkey);
                // Another question in its place: the one before is a no
                // (a display-only update, keys typed so far, keeps the sheet).
                if let Some(old) = self.prompt.take()
                    && old.id != p.id
                {
                    self.responders.lock().unwrap_or_else(|e| e.into_inner()).remove(&old.id);
                }
                self.prompt = Some(p);
                cx.open_sheet();
                if typing {
                    cx.focus("bluetooth-code");
                }
            }
            Msg::PromptTyped(t) => {
                if let Some(p) = &mut self.prompt {
                    p.typed = t;
                }
            }
            Msg::Answer(accept) => self.answer(accept, cx),
            Msg::Agent(result) => {
                if let Err(e) = result {
                    log::info!("no Bluetooth pairing agent: {e}");
                    self.agent_generation = None;
                }
            }
            Msg::Privacy(on) => {
                if self.privacy_busy || self.restarting {
                    return;
                }
                let choice = if on { Choice::On } else { Choice::Off };
                self.privacy_busy = true;
                let t = match &self.bt {
                    Bt::Live(_) => privacy::change(&cx.wake(), privacy::Change::Set(choice)),
                    _ => Task::ready(Ok(())),
                };
                cx.wait(t, move |r| Msg::PrivacySet(choice, r));
            }
            Msg::PrivacyCancel => {
                if self.privacy_busy || self.restarting {
                    return;
                }
                // Only return to Automatic when at least one startup unkeyed LE
                // device is still visibly paired right now (guaranteeing
                // Automatic will still keep privacy off); otherwise write
                // explicit Off so "Keep Off" never leaves privacy scheduled to
                // turn on (even if the user forgot the unkeyed LE device and
                // paired a Classic-only device, or BlueZ isn't running).
                let state = self.bt.snapshot();
                let restore_automatic = state.available
                    && self.privacy.as_ref().is_some_and(|s| {
                        s.running.as_ref().is_some_and(|r| {
                            !r.privacy
                                && r.choice == Choice::Automatic
                                && r.why == Why::EarlierPairings
                                && r.unkeyed_devices.as_deref().is_some_and(|unkeyed| {
                                    unkeyed.iter().any(|u| state.paired().any(|d| d.address.eq_ignore_ascii_case(u)))
                                })
                        })
                    });
                let choice = if restore_automatic { Choice::Automatic } else { Choice::Off };
                self.privacy_busy = true;
                let t = match &self.bt {
                    Bt::Live(_) => privacy::change(&cx.wake(), privacy::Change::Set(choice)),
                    _ => Task::ready(Ok(())),
                };
                cx.wait(t, move |r| Msg::PrivacySet(choice, r));
            }
            Msg::PrivacySet(choice, result) => {
                self.privacy_busy = false;
                match result {
                    Ok(()) if matches!(self.bt, Bt::Live(_)) => self.read_privacy(),
                    Ok(()) => {
                        if let Some(s) = self.privacy.take() {
                            self.privacy = Some(Status::new(s.running, choice, s.system, None));
                        }
                    }
                    // The password asked for, dismissed.
                    Err(Error::Cancelled) => {}
                    Err(e) => cx.failed("Couldn't change Bluetooth privacy", e),
                }
            }
            Msg::Restart => {
                if self.privacy_busy || self.restarting || self.power_busy {
                    return;
                }
                self.restarting_turns_on = self.privacy.as_ref().is_some_and(Status::restart_turns_on);
                self.restarting = true;
                self.caught_up = false;
                let t = match &self.bt {
                    Bt::Live(_) => privacy::change(&cx.wake(), privacy::Change::Restart),
                    _ => Task::ready(Ok(())),
                };
                cx.wait(t, Msg::Restarted);
            }
            Msg::Restarted(result) => {
                self.restarting = false;
                self.restarting_turns_on = false;
                match result {
                    // Unless BlueZ's return was seen already (it may not be:
                    // gone and back between two looks).
                    Ok(()) if matches!(self.bt, Bt::Live(_)) => {
                        if self.caught_up {
                            self.read_privacy();
                        } else {
                            let generation = self.bt.snapshot().generation;
                            self.bluez_back(cx, generation);
                        }
                    }
                    Ok(()) => {
                        // The sample starts with what's chosen.
                        if let Some(s) = self.privacy.take() {
                            let next = s.next().unwrap_or(true);
                            let why = if s.choice == Choice::Automatic { Why::NoPairings } else { Why::Chosen };
                            let running = Running {
                                privacy: next,
                                why,
                                choice: s.choice,
                                main_conf: String::new(),
                                main_conf_hash: None,
                                invocation_id: None,
                                unkeyed_devices: Some(Vec::new()),
                                unkeyed_adapters: Some(Vec::new()),
                                known_devices: Some(Vec::new()),
                            };
                            self.privacy = Some(Status::new(Some(running), s.choice, s.system, None));
                        }
                    }
                    Err(Error::Cancelled) => {}
                    Err(e) => cx.failed("Couldn't restart Bluetooth", e),
                }
            }
            Msg::PrivacyCheck => self.read_privacy(),
            // What changed comes from BlueZ. One that failed is asked
            // again later: no signal may come to say BlueZ is ready.
            Msg::Looked(visit, result) => {
                if visit != self.look_visit || !self.showing {
                    return;
                }
                self.look_pending = self.look_pending.saturating_sub(1);
                if let Err(e) = result {
                    log::info!("Bluetooth discovery: {e}");
                    self.look_round_failed = true;
                }
                if self.look_pending == 0 {
                    if self.look_round_failed {
                        self.look_round_failed = false;
                        if self.look_retry_timer.is_none() {
                            let wait = Duration::from_secs(1 << self.look_failures.min(3));
                            self.look_failures += 1;
                            self.look_retry_after = Some(Instant::now() + wait);
                            self.look_retry_timer = Some(cx.after(wait, Msg::LookAgain));
                        }
                    } else {
                        self.clear_look_retry(cx);
                    }
                }
            }
            Msg::LookAgain => {
                self.look_retry_timer = None;
                self.look_retry_after = None;
                self.look(cx);
            }
            Msg::Done(what, device, result) => {
                if !device.is_empty() {
                    self.busy.remove(&device);
                    // Pairing ended, joined or not: its question is moot (a
                    // code only shown has nothing else to close it).
                    if what == PAIRING {
                        self.close_prompt(Some(&device), cx);
                    }
                }
                if let Err(e) = result
                    && !what.is_empty()
                {
                    let name = self.bt.snapshot().device(&device).map(|d| d.name.clone());
                    let what = match name {
                        Some(n) => format!("{what} {n}"),
                        None => what,
                    };
                    cx.failed(&what, reason(&e));
                }
            }
        }
    }

    fn view(&self, vcx: &ViewCx) -> Element<Msg> {
        let state = self.bt.snapshot();
        if matches!(self.bt, Bt::Live(_)) && !state.available && self.restarting {
            let subtitle = if self.restarting_turns_on {
                "Devices paired while privacy was off may need to be paired again."
            } else {
                "Devices reconnect in a moment."
            };
            return form::page(vec![form::heading("Restarting Bluetooth…", subtitle)]);
        }
        if matches!(self.bt, Bt::Live(_)) && !state.available {
            // Not looked for on the bus yet: nothing to say for that moment.
            if !state.looked_up {
                return form::page(Vec::new());
            }
            if let Some(s) = &self.privacy
                && self.kernel_bluetooth
            {
                let mut items =
                    vec![form::heading("Bluetooth isn't running", "Restart Bluetooth to reconnect your devices.")];
                if s.running.is_some() && s.restart_turns_on() {
                    items.push(vcx.section("", vec![restart_card(self, &state, s)]));
                } else {
                    items.push(vcx.section(
                        "",
                        vec![form::row(
                            "Bluetooth service",
                            button("Restart Bluetooth")
                                .primary()
                                .on_press(Msg::Restart)
                                .enabled(!self.privacy_busy && !self.restarting && !self.power_busy),
                        )],
                    ));
                }
                items.push(vcx.section("", vec![privacy_row(self, s)]));
                return form::page(items);
            }
            // Turned on, and no adapter: bluetooth.service starts only once
            // the kernel has one, so a restart would do nothing.
            if self.privacy.is_some() {
                return form::page(vec![form::heading("Bluetooth isn't available", "No Bluetooth adapter was found.")]);
            }
            return form::page(vec![
                form::heading("Bluetooth isn't available", "BlueZ, the Bluetooth service, isn't running."),
                form::note("On NixOS it's turned on with hardware.bluetooth.enable = true."),
            ]);
        }
        let Some(adapter) = shown_adapter(&state, self.pinned.as_deref()) else {
            return form::page(vec![form::heading(
                "No Bluetooth",
                "This computer has no Bluetooth adapter, or it's switched off in the firmware.",
            )]);
        };
        let on = adapter.powered;
        let hard_blocked = adapter.hard_blocked
            || matches!(&self.bt, Bt::Live(b) if adapter.blocked() && b.is_hard_blocked(&adapter.path));
        let mut sections: Vec<Element<Msg>> = Vec::new();
        // Plain "Off" covers Aizome's own soft rfkill block (which the switch
        // lifts itself); preserve a clear explanation when a physical hardware
        // switch (`hard=1`) keeps the radio off.
        let detail = if !on && hard_blocked {
            "Off: a hardware radio switch keeps it off".to_owned()
        } else if !on {
            "Off".to_owned()
        } else if adapter.discoverable {
            format!("Discoverable as “{}” while this pane is open", adapter.alias)
        } else {
            format!("On, as “{}”", adapter.alias)
        };
        let name = self.name.clone().unwrap_or_else(|| adapter.alias.clone());
        if let Some(s) = self.privacy.as_ref().filter(|s| s.restart.is_some()) {
            sections.push(vcx.section("", vec![restart_card(self, &state, s)]));
        }
        let mut rows = vec![
            form::row(
                "Bluetooth",
                toggle(on).on_toggle(Msg::Power).enabled(!hard_blocked && !self.power_busy && !self.restarting),
            )
            .leading(tile(Icon::Bluetooth, Tile::Ai, 24.0))
            .detail(detail)
            .entry("bluetooth"),
            form::row(
                "Name",
                text_field(&name)
                    .on_change(Msg::NameText)
                    .on_submit(Msg::Rename)
                    .on_blur(Msg::Rename)
                    .width(200.0)
                    .id("bluetooth-name"),
            )
            .help("What other devices see when they look for this computer")
            .entry("name"),
        ];
        if let Some(s) = &self.privacy {
            rows.push(privacy_row(self, s));
        }
        sections.push(vcx.section("", rows));
        if !on {
            return form::page(sections);
        }
        let paired: Vec<&Device> = state.paired().collect();
        if paired.is_empty() {
            sections.push(vcx.section(
                "My Devices",
                vec![form::row("No devices yet", space(0.0)).help("Devices you pair show here.").entry("devices")],
            ));
        } else {
            let mut rows: Vec<Row<Msg>> = Vec::new();
            for (i, d) in paired.iter().enumerate() {
                let mut r = device_row(self, d);
                if i == 0 {
                    r = r.entry("devices");
                }
                rows.push(r);
                if self.expanded.as_deref() == Some(d.path.as_str()) {
                    rows.extend(device_options(self, d));
                }
            }
            sections.push(vcx.section("My Devices", rows));
        }
        let nearby: Vec<&Device> = state.nearby().collect();
        let mut rows: Vec<Row<Msg>> = nearby.iter().map(|d| nearby_row(self, d)).collect();
        if rows.is_empty() {
            rows.push(form::whole(
                container(
                    row![
                        spinner(14.0),
                        text("Looking for devices… Make sure the device is in pairing mode.").role(Role::Text3).wrap()
                    ]
                    .spacing(10.0),
                )
                .padding([10.0, 12.0])
                .width(Fill),
            ));
        }
        if !rows.is_empty() {
            let first = rows.remove(0);
            rows.insert(0, first.entry("nearby"));
        }
        let tail: Element<Msg> = if adapter.discovering { spinner(14.0) } else { space(0.0) };
        sections.push(
            column![
                row![form::caption("Nearby Devices"), spacer(), tail].align(Align::Center).width(Fill).height(16.0),
                vcx.section("", rows)
            ]
            .spacing(6.0)
            .width(Fill)
            .into(),
        );
        form::page(sections)
    }

    fn sheet(&self, _vcx: &ViewCx) -> Option<Element<Msg>> {
        self.prompt.as_ref().map(prompt_sheet)
    }

    fn back(&mut self, cx: &mut PaneCx<Msg>) -> bool {
        if self.prompt.is_some() {
            self.answer(false, cx);
            return true;
        }
        if self.expanded.take().is_some() {
            return true;
        }
        false
    }
}

fn reason(e: &Error) -> String {
    match e {
        Error::Rejected(_) => "the device refused, or the codes didn't match".into(),
        Error::Timeout => "the device didn't answer; is it on and nearby?".into(),
        Error::Unavailable(_) => "Bluetooth isn't running".into(),
        Error::DBus { name, message }
            if name.ends_with("AuthenticationFailed") || name.ends_with("AuthenticationRejected") =>
        {
            if message.is_empty() { "pairing was refused".into() } else { message.clone() }
        }
        Error::DBus { name, .. } if name.ends_with("AuthenticationCanceled") => "pairing was cancelled".into(),
        Error::DBus { name, .. } if name.ends_with("ConnectionAttemptFailed") || name.ends_with("Failed") => {
            "the device didn't accept the connection".into()
        }
        other => other.to_string(),
    }
}

/// What the privacy switch does, briefly.
const PRIVACY: &str = "A changing address, and a key for devices to recognize it by when they pair. Xbox \
                       controllers need it. Devices paired while it was off may need to be paired again.";

fn privacy_row(p: &Bluetooth, s: &Status) -> Row<Msg> {
    if let Some(on) = s.system {
        return form::managed(
            "Privacy",
            if on { "On" } else { "Off" },
            "Change hardware.bluetooth.settings.General.Privacy in the system configuration.",
        )
        .entry("privacy");
    }
    if s.unprepared() {
        // Which went wrong when Bluetooth started: main.conf, or a write
        // (a full disk, say), which a restart wouldn't mend by itself.
        let why = if s.running.as_ref().is_some_and(Running::main_conf_unread) {
            "Aizome couldn't read /etc/bluetooth/main.conf, so Bluetooth reads it as it is."
        } else {
            "Aizome couldn't save Bluetooth's settings when it started, so Bluetooth reads /etc/bluetooth/main.conf \
             as it is."
        };
        return form::managed("Privacy", "As main.conf says", why).entry("privacy");
    }
    let on = s.next().or(s.running.as_ref().map(|r| r.privacy)).unwrap_or(false);
    let mut r = form::row("Privacy", toggle(on).on_toggle(Msg::Privacy).enabled(!p.privacy_busy && !p.restarting))
        .help(PRIVACY)
        .entry("privacy");
    // Off by itself: why, since a controller won't pair (only while it would
    // still stay off; once the unkeyed pairings are gone, the restart card
    // explains that privacy is ready to turn on).
    if !s.automatic_ready
        && s.choice == Choice::Automatic
        && s.running.as_ref().is_some_and(|r| r.why == Why::EarlierPairings)
    {
        r = r.detail("Off, so that devices paired before keep connecting");
    }
    r
}

/// Restart Bluetooth, for what it would start with: as Yukimi offers a
/// restart, to do now or leave for later.
/// When privacy turns on, a device paired while it was off may stop
/// connecting, a Bluetooth keyboard or mouse included: the card says so
/// before the restart, while there's still a way to type and point.
fn restart_card(p: &Bluetooth, state: &BluetoothState, s: &Status) -> Row<Msg> {
    let turns_on = s.restart_turns_on();
    let (title, body) = restart_words(state, s);
    let can_act = !p.privacy_busy && !p.restarting && !p.power_busy;
    let action: Element<Msg> = if p.restarting {
        spinner(14.0)
    } else if turns_on {
        let mut buttons = row![].spacing(8.0).align(Align::Center);
        if (s.choice == Choice::On || s.automatic_ready) && s.system.is_none() && !s.system_unknown {
            buttons = buttons.push(button("Keep Off").on_press(Msg::PrivacyCancel).enabled(can_act));
        }
        buttons = buttons.push(button("Restart Bluetooth").primary().on_press(Msg::Restart).enabled(can_act));
        buttons.into()
    } else {
        button("Restart Bluetooth")
            .primary()
            .on_press(Msg::Restart)
            .enabled(can_act)
            .tooltip("You can also leave this until the computer restarts.")
            .into()
    };
    let glyph = if turns_on { Icon::TriangleAlert } else { Icon::RotateCw };
    form::whole(
        container(
            row![
                icon(glyph).size(20.0).role(Role::Warning),
                column![text(title).weight(650.0), text(body).wrap().size(12.0).role(Role::Text2)]
                    .spacing(3.0)
                    .width(Fill),
                action,
            ]
            .spacing(12.0)
            .align(Align::Center)
            .width(Fill),
        )
        .padding([10.0, 12.0])
        .width(Fill),
    )
}

/// Format a short human list of device names ("A", "A and B", "A, B and C").
fn join_names(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [a] => (*a).to_owned(),
        [a, b] => format!("{a} and {b}"),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
    }
}

/// The restart card's title and words: the warning for whatever turns
/// privacy on, the switch or an update.
fn restart_words(state: &BluetoothState, s: &Status) -> (&'static str, String) {
    const GENERIC_WARNING: &str = "Devices paired while it was off may stop connecting until they're forgotten and \
                                   paired again. If that includes your keyboard or mouse, keep another one at hand. \
                                   Restarting the computer turns privacy on too.";
    match s.restart {
        _ if s.restart_turns_on() => {
            let body = if state.available
                && let Some(r) = s.running.as_ref().filter(|r| r.why != Why::Unprepared && !s.system_unknown)
                && let (Some(unkeyed), Some(known)) = (&r.unkeyed_devices, &r.known_devices)
            {
                let affected: Vec<&Device> = state
                    .paired()
                    .filter(|d| {
                        let in_unkeyed = unkeyed.iter().any(|a| a.eq_ignore_ascii_case(&d.address));
                        let newly_paired = !r.privacy && !known.iter().any(|a| a.eq_ignore_ascii_case(&d.address));
                        in_unkeyed || newly_paired
                    })
                    .collect();
                if affected.is_empty() {
                    if state.paired().next().is_none() && unkeyed.is_empty() && known.is_empty() {
                        "No devices are paired, so turning privacy on won't affect any existing pairings. \
                         Restarting the computer turns privacy on too."
                            .into()
                    } else {
                        // Settings cannot inspect root-only LTK files to verify
                        // whether an existing device was re-paired at the same
                        // address while privacy was off, nor whether an unkeyed
                        // device lives on an unplugged adapter: stay conservative.
                        GENERIC_WARNING.into()
                    }
                } else {
                    let names: Vec<&str> = affected.iter().map(|d| d.name.as_str()).collect();
                    let list = join_names(&names);
                    let verb = if affected.len() == 1 { "was" } else { "were" };
                    let has_input = affected
                        .iter()
                        .any(|d| matches!(d.kind, DeviceKind::Keyboard | DeviceKind::Mouse | DeviceKind::Other));
                    let extra = if has_input { " Keep another keyboard or mouse at hand." } else { "" };
                    format!(
                        "{list} {verb} paired while privacy was off and may need to be forgotten and paired \
                         again.{extra} Restarting the computer turns privacy on too."
                    )
                }
            } else {
                GENERIC_WARNING.into()
            };
            ("Restart Bluetooth to turn privacy on", body)
        }
        Some(Restart::Choice) => (
            "Restart Bluetooth to change its privacy",
            "Privacy changes when Bluetooth restarts. Connected devices disconnect for a moment, then reconnect."
                .into(),
        ),
        _ => (
            "Restart Bluetooth to finish updating",
            "Bluetooth's settings changed with an update, and apply when it restarts. Connected devices disconnect \
             for a moment, then reconnect."
                .into(),
        ),
    }
}

fn status(d: &Device, needs_repair: bool) -> String {
    let mut s = if d.connected { "Connected".to_owned() } else { "Not connected".to_owned() };
    if let Some(b) = d.battery {
        s.push_str(&format!(" · {b}%"));
    }
    if needs_repair {
        s.push_str(" · Pair again to use with privacy on");
    }
    s
}

fn device_row(p: &Bluetooth, d: &Device) -> Row<Msg> {
    let busy = p.busy.contains(&d.path);
    let needs_repair = !d.connected
        && !p.working_addrs.contains(&d.address.to_ascii_uppercase())
        && p.privacy.as_ref().and_then(|s| s.running.as_ref()).is_some_and(|r| {
            r.privacy
                && r.unkeyed_devices
                    .as_deref()
                    .is_some_and(|u| u.iter().any(|addr| addr.eq_ignore_ascii_case(&d.address)))
        });
    let mut line = row![
        tile(glyph(d.kind), if d.connected { Tile::Ai } else { Tile::Slate }, 28.0),
        column![
            text(d.name.clone()).weight(if d.connected { 600.0 } else { 400.0 }),
            text(status(d, needs_repair)).size(11.0).role(Role::Text3)
        ]
        .spacing(2.0)
        .width(Fill),
    ]
    .spacing(10.0)
    .align(Align::Center)
    .width(Fill);
    if let Some(b) = d.battery {
        line = line.push(
            icon(battery_icon(b))
                .size(16.0)
                .role(if b < 20 { Role::Danger } else { Role::Text3 })
                .tooltip(format!("Battery {b}%")),
        );
    }
    if busy {
        line = line.push(spinner(14.0));
    } else if d.connected {
        line = line.push(button("Disconnect").compact().on_press(Msg::Disconnect(d.path.clone())));
    } else {
        line = line.push(button("Connect").compact().on_press(Msg::Connect(d.path.clone())));
    }
    let open = p.expanded.as_deref() == Some(d.path.as_str());
    line = line.push(
        icon_button(if open { Icon::ChevronUp } else { Icon::Info })
            .plain()
            .compact()
            .on_press(Msg::Expand(Some(d.path.clone())))
            .tooltip("Options")
            .label(format!("Options for {}", d.name)),
    );
    form::whole(press(line).style(PressStyle::Plain).padding([8.0, 12.0]).named(d.name.clone()).width(Fill))
}

fn device_options(p: &Bluetooth, d: &Device) -> Vec<Row<Msg>> {
    let path = d.path.clone();
    let path2 = d.path.clone();
    vec![
        form::value_mono("Address", d.address.clone()).detail(kind_words(d.kind)),
        form::row(
            "Name",
            text_field(&p.device_name)
                .on_change(Msg::DeviceName)
                .on_submit(Msg::RenameDevice(path.clone()))
                .width(200.0),
        ),
        form::row("Connect automatically", toggle(d.trusted).on_toggle(move |on| Msg::Trusted(path2.clone(), on)))
            .help("It connects by itself when it's on and nearby"),
        form::row(
            "Unpair it from this computer",
            button("Forget This Device…").destructive().on_press(Msg::Forget(path)),
        ),
    ]
}

fn nearby_row(p: &Bluetooth, d: &Device) -> Row<Msg> {
    let busy = p.busy.contains(&d.path);
    let mut line = row![
        tile(glyph(d.kind), Tile::Slate, 28.0),
        column![text(d.name.clone()), text(kind_words(d.kind)).size(11.0).role(Role::Text3)].spacing(2.0).width(Fill),
    ]
    .spacing(10.0)
    .align(Align::Center)
    .width(Fill);
    if let Some(r) = d.rssi {
        line = line.push(signal(rssi_bars(r), 16.0, false).tooltip(format!("{r} dBm")));
    }
    line = line.push(if busy {
        spinner(14.0)
    } else {
        button("Connect").compact().on_press(Msg::Pair(d.path.clone())).into()
    });
    form::whole(press(line).style(PressStyle::Plain).padding([8.0, 12.0]).named(d.name.clone()).width(Fill))
}

fn code(s: String) -> Element<Msg> {
    container(text(s).mono().size(28.0).weight(600.0).letter_spacing(2.0).tabular())
        .padding([8.0, 16.0])
        .fill(Tone::Sunk)
        .border(Edge::Line)
        .center()
        .width(Fill)
        .into()
}

fn six(n: u32) -> String {
    let s = format!("{n:06}");
    format!("{} {}", &s[..3], &s[3..])
}

fn prompt_sheet(p: &Prompt) -> Element<Msg> {
    let name = &p.name;
    let (title, body, middle, ok, cancel): (String, String, Option<Element<Msg>>, Option<&str>, &str) = match &p.request
    {
        PairingRequest::Confirm(n) => (
            format!("Pair with “{name}”?"),
            format!("Check that “{name}” shows this code, then pair."),
            Some(code(six(*n))),
            Some("Pair"),
            "Cancel",
        ),
        PairingRequest::Passkey => (
            format!("Pair with “{name}”"),
            format!("Type the 6-digit code “{name}” shows."),
            Some(
                text_field(&p.typed)
                    .mono()
                    .placeholder("000000")
                    .on_change(Msg::PromptTyped)
                    .on_submit(Msg::Answer(true))
                    .id("bluetooth-code")
                    .width(Fill)
                    .into(),
            ),
            Some("Pair"),
            "Cancel",
        ),
        PairingRequest::PinCode => (
            format!("Pair with “{name}”"),
            format!("Type the PIN for “{name}” (often 0000 or 1234 for older devices)."),
            Some(
                text_field(&p.typed)
                    .mono()
                    .placeholder("PIN")
                    .on_change(Msg::PromptTyped)
                    .on_submit(Msg::Answer(true))
                    .id("bluetooth-code")
                    .width(Fill)
                    .into(),
            ),
            Some("Pair"),
            "Cancel",
        ),
        PairingRequest::DisplayPasskey { passkey, entered } => (
            format!("Pair with “{name}”"),
            format!(
                "Type this code on “{name}”, then press Return on it.{}",
                if *entered > 0 { format!(" {entered} typed so far.") } else { String::new() }
            ),
            Some(code(six(*passkey))),
            None,
            "Cancel",
        ),
        PairingRequest::DisplayPinCode(pin) => (
            format!("Pair with “{name}”"),
            format!("Type this PIN on “{name}”, then press Return on it."),
            Some(code(pin.clone())),
            None,
            "Cancel",
        ),
        PairingRequest::Authorize => (
            format!("Allow “{name}” to pair?"),
            "It asked to pair with this computer.".into(),
            None,
            Some("Allow"),
            "Don't Allow",
        ),
        PairingRequest::AuthorizeService(uuid) => (
            format!("Allow “{name}” to connect?"),
            format!("It asks to use a service of this computer ({uuid})."),
            None,
            Some("Allow"),
            "Don't Allow",
        ),
        PairingRequest::Cancelled => (String::new(), String::new(), None, None, "Close"),
    };
    let typed_ok = match &p.request {
        PairingRequest::Passkey => p.typed.trim().len() == 6 && p.typed.trim().chars().all(|c| c.is_ascii_digit()),
        PairingRequest::PinCode => !p.typed.trim().is_empty() && p.typed.trim().len() <= 16,
        _ => true,
    };
    let mut col = column![
        row![icon(Icon::Bluetooth).size(24.0).role(Role::Accent), text(title).size(15.0).weight(650.0)].spacing(10.0),
        text(body).role(Role::Text2).wrap(),
    ]
    .spacing(12.0)
    .width(Fill);
    if let Some(m) = middle {
        col = col.push(m);
    }
    let mut buttons = row![spacer(), button(cancel).cancel().on_press(Msg::Answer(false))].spacing(8.0).width(Fill);
    if let Some(ok) = ok {
        buttons = buttons.push(button(ok).primary().default().on_press(Msg::Answer(true)).enabled(typed_ok));
    }
    col = col.push(buttons);
    container(col).padding([20.0, 20.0, 16.0, 20.0]).width(400.0).into()
}

/// The sample: this computer's adapter, two devices connected, two paired
/// and asleep, and three nearby.
pub fn sample() -> BluetoothState {
    let adapter = Adapter {
        path: "/org/bluez/hci0".into(),
        address: "A8:7E:EA:4C:19:D1".into(),
        name: "kohaku".into(),
        alias: "kohaku".into(),
        powered: true,
        power_state: "on".into(),
        hard_blocked: false,
        discoverable: true,
        discoverable_timeout: 0,
        pairable: true,
        discovering: true,
    };
    let dev =
        |n: u8, name: &str, kind: DeviceKind, paired: bool, connected: bool, battery: Option<u8>, rssi: Option<i16>| {
            Device {
                path: format!("/org/bluez/hci0/dev_{n:02X}"),
                adapter: adapter.path.clone(),
                address: format!("F4:4E:FD:2A:{n:02X}:{:02X}", n.wrapping_mul(37)),
                name: name.into(),
                has_name: true,
                icon: String::new(),
                kind,
                paired,
                bonded: paired,
                trusted: paired,
                blocked: false,
                connected,
                battery,
                rssi,
                services_resolved: connected,
                legacy_pairing: false,
                uuids: Vec::new(),
            }
        };
    BluetoothState {
        available: true,
        looked_up: true,
        generation: 1,
        adapters: vec![adapter.clone()],
        devices: vec![
            dev(1, "WH-1000XM5", DeviceKind::Headphones, true, true, Some(80), Some(-48)),
            dev(2, "MX Master 3S", DeviceKind::Mouse, true, true, Some(14), Some(-52)),
            dev(3, "Keychron K3", DeviceKind::Keyboard, true, false, None, None),
            dev(4, "Aiko's Phone", DeviceKind::Phone, true, false, None, None),
            dev(5, "JBL Flip 6", DeviceKind::Speaker, false, false, None, Some(-58)),
            dev(6, "Pixel Watch 2", DeviceKind::Watch, false, false, None, Some(-74)),
            dev(7, "Xbox Wireless Controller", DeviceKind::Gamepad, false, false, None, Some(-83)),
        ],
    }
}

/// The sample's privacy: chosen for it, on, as bluetoothd started.
fn sample_privacy() -> Status {
    let running = Running {
        privacy: true,
        why: Why::NoPairings,
        choice: Choice::Automatic,
        main_conf: String::new(),
        main_conf_hash: None,
        invocation_id: None,
        unkeyed_devices: Some(Vec::new()),
        unkeyed_adapters: Some(Vec::new()),
        known_devices: Some(Vec::new()),
    };
    Status::new(Some(running), Choice::Automatic, None, None)
}

/// The adapter the pane shows: the one pinned (last switched here) while
/// it's there, else BlueZ's default.
fn shown_adapter(state: &aizome_sys::bluetooth::BluetoothState, pinned: Option<&str>) -> Option<Adapter> {
    pinned.and_then(|p| state.adapter(p)).or_else(|| state.default_adapter()).cloned()
}

#[cfg(test)]
mod tests {
    use aizome_sys::bluetooth::{Adapter, BluetoothState};

    use super::shown_adapter;

    #[test]
    fn the_adapter_turned_off_stays_shown_while_another_is_on() {
        let adapter = |path: &str, powered: bool| Adapter { path: path.into(), powered, ..Adapter::default() };
        let state = BluetoothState {
            available: true,
            adapters: vec![adapter("/org/bluez/hci0", false), adapter("/org/bluez/hci1", true)],
            ..BluetoothState::default()
        };
        // Nothing switched here yet: the one that's on.
        assert_eq!(shown_adapter(&state, None).unwrap().path, "/org/bluez/hci1");
        // hci0 just turned off here: still hci0, so the switch shows off.
        assert_eq!(shown_adapter(&state, Some("/org/bluez/hci0")).unwrap().path, "/org/bluez/hci0");
        // Gone: the default again.
        assert_eq!(shown_adapter(&state, Some("/org/bluez/hci9")).unwrap().path, "/org/bluez/hci1");
    }

    #[test]
    fn the_restart_card_warns_whatever_turns_privacy_on() {
        use aizome_sys::bluetooth::privacy::{Choice, Running, Status, Why};
        const WARN: &str = "Restart Bluetooth to turn privacy on";
        let state = super::sample();
        let all_paired: Vec<String> = state.paired().map(|d| d.address.clone()).collect();
        let title = |s: Status| super::restart_words(&state, &s).0;
        let off = Running {
            privacy: false,
            why: Why::EarlierPairings,
            choice: Choice::Automatic,
            main_conf: "/nix/store/old-main.conf".into(),
            main_conf_hash: None,
            invocation_id: None,
            unkeyed_devices: Some(vec![state.devices[2].address.clone()]),
            unkeyed_adapters: Some(vec![state.adapters[0].address.clone()]),
            known_devices: Some(all_paired.clone()),
        };
        let on = Running {
            privacy: true,
            why: Why::NoPairings,
            unkeyed_devices: Some(Vec::new()),
            unkeyed_adapters: Some(Vec::new()),
            known_devices: Some(all_paired),
            ..off.clone()
        };
        let new = || Some("/nix/store/new-main.conf".to_owned());
        // The switch, or an update that sets Privacy=device.
        let turn_on = Status::new(Some(off.clone()), Choice::On, None, None);
        let (t, body) = super::restart_words(&state, &turn_on);
        assert_eq!(t, WARN);
        assert!(
            body.contains("Keychron K3")
                && body.contains("keyboard or mouse")
                && body.contains("Restarting the computer turns privacy on too."),
            "{body}"
        );
        // A device paired after startup (absent from known_devices) is also
        // flagged rather than reassuring the user.
        let newly_paired = Running {
            unkeyed_devices: Some(Vec::new()),
            unkeyed_adapters: Some(Vec::new()),
            known_devices: Some(vec![state.devices[0].address.clone(), state.devices[1].address.clone()]),
            ..off.clone()
        };
        let (_, new_body) = super::restart_words(&state, &Status::new(Some(newly_paired), Choice::On, None, None));
        assert!(new_body.contains("Keychron K3") && new_body.contains("keyboard or mouse"), "{new_body}");
        // Even with empty startup unkeyed_devices, paired devices still get the
        // conservative warning (Settings cannot verify whether one was re-paired
        // at the same address while privacy was off); only zero paired devices
        // both live and at startup gets the no-impact copy.
        let none_unkeyed =
            Running { unkeyed_devices: Some(Vec::new()), unkeyed_adapters: Some(Vec::new()), ..off.clone() };
        let (_, paired_body) =
            super::restart_words(&state, &Status::new(Some(none_unkeyed.clone()), Choice::On, None, None));
        assert!(paired_body.contains("Devices paired while it was off"), "{paired_body}");
        let mut empty_state = state.clone();
        empty_state.devices.clear();
        // Known devices at startup that are now absent from live BlueZ may live
        // on an unplugged adapter: stay conservative.
        let (_, missing_known_body) =
            super::restart_words(&empty_state, &Status::new(Some(none_unkeyed.clone()), Choice::On, None, None));
        assert!(missing_known_body.contains("Devices paired while it was off"), "{missing_known_body}");
        let none_at_all = Running { known_devices: Some(Vec::new()), ..none_unkeyed };
        let (_, empty_body) =
            super::restart_words(&empty_state, &Status::new(Some(none_at_all), Choice::On, None, None));
        assert!(empty_body.contains("No devices are paired"), "{empty_body}");
        // Unplugged adapter holding an unkeyed device (empty live list, non-empty
        // startup unkeyed_devices) must stay conservative rather than claiming no impact.
        let (_, unplugged_body) = super::restart_words(&empty_state, &turn_on);
        assert!(unplugged_body.contains("Devices paired while it was off"), "{unplugged_body}");
        // Incomplete scan (`None`) or stopped daemon falls back to generic warning.
        let incomplete = Running { unkeyed_devices: None, unkeyed_adapters: None, known_devices: None, ..off.clone() };
        let (_, inc_body) = super::restart_words(&state, &Status::new(Some(incomplete), Choice::On, None, None));
        assert!(inc_body.contains("Devices paired while it was off"), "{inc_body}");
        let mut stopped = state.clone();
        stopped.available = false;
        let (_, stop_body) = super::restart_words(&stopped, &turn_on);
        assert!(stop_body.contains("Devices paired while it was off"), "{stop_body}");

        assert_eq!(title(Status::new(Some(off.clone()), Choice::Automatic, Some(true), new())), WARN);
        // On already, or staying off: no warning.
        assert_eq!(
            title(Status::new(Some(on.clone()), Choice::Off, None, None)),
            "Restart Bluetooth to change its privacy"
        );
        assert_eq!(
            title(Status::new(Some(on), Choice::Automatic, Some(true), new())),
            "Restart Bluetooth to finish updating"
        );
        assert_eq!(
            title(Status::new(Some(off), Choice::Automatic, None, new())),
            "Restart Bluetooth to finish updating"
        );
    }

    #[test]
    fn needs_repair_hint_clears_once_device_connects_in_same_generation() {
        use aizome_sys::bluetooth::privacy::{Choice, Running, Status, Why};
        let mut state = super::sample();
        let kb = state.devices[2].clone();
        assert!(!kb.connected);
        let mut pane = super::Bluetooth {
            privacy: Some(Status::new(
                Some(Running {
                    privacy: true,
                    why: Why::Chosen,
                    choice: Choice::On,
                    main_conf: String::new(),
                    main_conf_hash: None,
                    invocation_id: None,
                    unkeyed_devices: Some(vec![kb.address.clone()]),
                    unkeyed_adapters: Some(vec![state.adapters[0].address.clone()]),
                    known_devices: Some(vec![kb.address.clone()]),
                }),
                Choice::On,
                None,
                None,
            )),
            ..super::Bluetooth::default()
        };
        assert!(!pane.working_addrs.contains(&kb.address.to_ascii_uppercase()));
        // Device connects (e.g., after re-pairing or working fine): hint clears.
        state.devices[2].connected = true;
        pane.record_working(&state);
        assert!(pane.working_addrs.contains(&kb.address.to_ascii_uppercase()));
        // Even after it sleeps and disconnects again, working_addrs keeps the hint suppressed.
        state.devices[2].connected = false;
        pane.record_working(&state);
        assert!(pane.working_addrs.contains(&kb.address.to_ascii_uppercase()));
        // A BlueZ restart (new generation, even while the pane was hidden) clears
        // working_addrs so the hint returns if the device still cannot reconnect.
        state.generation = 2;
        pane.record_working(&state);
        assert!(!pane.working_addrs.contains(&kb.address.to_ascii_uppercase()));
    }
}

#[cfg(test)]
mod sheets {
    use std::sync::Arc;

    use aizome_kit::testing::Harness;
    use aizome_sys::bluetooth::PairingRequest;

    use super::{Msg, PAIRING, Prompt};
    use crate::app::{AppMsg, Settei, Start};

    const JBL: &str = "/org/bluez/hci0/dev_05";

    fn open(name: &str) -> Harness<Settei> {
        let dir = std::env::temp_dir().join(format!("settei-bt-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut h = Harness::new(Settei::sample(dir.join("settings.toml"), Start::parse("bluetooth")));
        for _ in 0..400 {
            if has(&h, "JBL Flip 6") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            h.send(AppMsg::Nothing);
        }
        h
    }

    fn has(h: &Harness<Settei>, s: &str) -> bool {
        h.texts(h.window()).iter().any(|t| t == s)
    }

    fn send(h: &mut Harness<Settei>, m: Msg) {
        h.send(AppMsg::Pane("bluetooth", Arc::new(m)));
    }

    fn ask(h: &mut Harness<Settei>, id: u64, device: &str, request: PairingRequest) {
        let name = if device.is_empty() { String::new() } else { "JBL Flip 6".to_owned() };
        send(
            h,
            Msg::Prompted(Prompt { id, generation: 1, device: device.into(), name, request, typed: String::new() }),
        );
    }

    /// Whether the speaker's row has a spinner (the pane has others: the
    /// search for devices).
    fn spinning(h: &Harness<Settei>) -> bool {
        let w = h.window();
        let Some(row) = h.find(w, "JBL Flip 6") else { return false };
        h.semantics(w)
            .iter()
            .any(|(s, r)| s.label.as_deref() == Some("Busy") && (r.center().y - row.center().y).abs() < 16.0)
    }

    #[test]
    fn a_code_only_shown_closes_when_pairing_ends() {
        let mut h = open("display");
        ask(&mut h, 1, JBL, PairingRequest::DisplayPasskey { passkey: 123_456, entered: 0 });
        assert!(has(&h, "123 456"), "{:?}", h.texts(h.window()));
        // Keys typed on the device: the same sheet, updated.
        ask(&mut h, 2, JBL, PairingRequest::DisplayPasskey { passkey: 123_456, entered: 3 });
        assert!(has(&h, "123 456"));
        send(&mut h, Msg::Done(PAIRING.into(), JBL.into(), Ok(())));
        assert!(!has(&h, "123 456"), "the code still shows after pairing: {:?}", h.texts(h.window()));
        assert!(!has(&h, "Pair with “JBL Flip 6”"));
    }

    #[test]
    fn a_cancel_from_bluez_closes_its_question() {
        let mut h = open("cancel");
        ask(&mut h, 1, JBL, PairingRequest::Confirm(111_222));
        assert!(has(&h, "Pair with “JBL Flip 6”?"));
        // About another device: it stays.
        ask(&mut h, 2, "/org/bluez/hci0/dev_06", PairingRequest::Cancelled);
        assert!(has(&h, "Pair with “JBL Flip 6”?"));
        ask(&mut h, 3, JBL, PairingRequest::Cancelled);
        assert!(!has(&h, "Pair with “JBL Flip 6”?"), "{:?}", h.texts(h.window()));
        // A cancel naming no device closes what shows.
        ask(&mut h, 4, JBL, PairingRequest::Confirm(333_444));
        assert!(has(&h, "Pair with “JBL Flip 6”?"));
        ask(&mut h, 5, "", PairingRequest::Cancelled);
        assert!(!has(&h, "Pair with “JBL Flip 6”?"));
    }

    /// Until `check` holds, as the window's tasks finish.
    fn until(h: &mut Harness<Settei>, check: impl Fn(&Harness<Settei>) -> bool) -> bool {
        for _ in 0..200 {
            if check(h) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            h.send(AppMsg::Nothing);
        }
        check(h)
    }

    #[test]
    fn privacy_changes_with_a_restart_asked_for() {
        const CARD: &str = "Restart Bluetooth to change its privacy";
        let mut h = open("privacy");
        assert!(has(&h, "Privacy") && !has(&h, CARD), "{:?}", h.texts(h.window()));
        send(&mut h, Msg::Privacy(false));
        assert!(until(&mut h, |h| has(h, CARD)), "no restart offered: {:?}", h.texts(h.window()));
        // On again before restarting: nothing to restart for.
        send(&mut h, Msg::Privacy(true));
        assert!(until(&mut h, |h| !has(h, CARD)));
        send(&mut h, Msg::Privacy(false));
        assert!(until(&mut h, |h| has(h, CARD)));
        // Only the button restarts it; then there's nothing left to do.
        send(&mut h, Msg::Restart);
        assert!(until(&mut h, |h| !has(h, CARD)), "{:?}", h.texts(h.window()));
        // Turning it on again warns before the restart and offers Keep Off to cancel.
        send(&mut h, Msg::Privacy(true));
        assert!(
            until(&mut h, |h| has(h, "Restart Bluetooth to turn privacy on") && has(h, "Keep Off")),
            "no warning or back-out button: {:?}",
            h.texts(h.window())
        );
        send(&mut h, Msg::PrivacyCancel);
        assert!(
            until(&mut h, |h| !has(h, "Restart Bluetooth to turn privacy on")),
            "Keep Off did not dismiss warning: {:?}",
            h.texts(h.window())
        );
    }

    #[test]
    fn allowing_a_device_that_asked_leaves_no_spinner() {
        let mut h = open("authorize");
        assert!(!spinning(&h));
        ask(&mut h, 1, JBL, PairingRequest::Authorize);
        assert!(has(&h, "Allow “JBL Flip 6” to pair?"), "{:?}", h.texts(h.window()));
        send(&mut h, Msg::Answer(true));
        assert!(!has(&h, "Allow “JBL Flip 6” to pair?"));
        assert!(!spinning(&h), "a spinner left after allowing it");
    }
}

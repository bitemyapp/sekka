//! What the systray's widgets say in their tooltips: the state their
//! glyphs only hint at (the network's name, the battery's time left), a
//! fact a line.

use aizome_sys::bluetooth::BluetoothState;
use aizome_sys::network::NetworkState;
use aizome_sys::power::{BatteryState, PowerDevice};

/// The parts of the tooltips a widget's glyph doesn't come with; empty
/// until its service says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tips {
    pub network: String,
    /// The output's name.
    pub output: String,
    pub bluetooth: String,
    pub battery: String,
}

/// The most of a name from outside that shows (an SSID, a device's alias,
/// an app's own title).
const NAME: usize = 48;

/// A name from outside on one line, and not too long for it.
pub fn name(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= NAME {
        return s;
    }
    let mut cut: String = s.chars().take(NAME - 1).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    cut
}

/// The network in use: the VPN's name, the Wi-Fi network's and its
/// signal, the wired connection's; else why there's none.
pub fn network(s: &NetworkState) -> String {
    if s.airplane_mode {
        return "Airplane mode is on".into();
    }
    let mut lines = Vec::new();
    let primary = s.primary();
    if let Some(p) = primary.filter(|p| p.vpn) {
        lines.push(format!("VPN: {}", name(&p.id)));
    }
    if let Some(p) = primary.filter(|p| !p.vpn && !p.kind.contains("wireless") && !p.kind.contains("wifi")) {
        let id = name(&p.id);
        lines.push(if p.kind.contains("ethernet") { format!("Wired: {id}") } else { id });
    }
    if let Some(w) = s.current_wifi() {
        lines.push(format!("Wi-Fi: {}", name(&w.ssid)));
        lines.push(format!("Signal {}%", w.strength));
    } else if let Some(p) = primary.filter(|_| lines.is_empty()) {
        // On a network out of the list: hidden, or not scanned yet.
        lines.push(format!("Wi-Fi: {}", name(&p.id)));
    }
    if lines.is_empty() {
        let off = !s.wifi_enabled && s.wired_devices().next().is_none();
        lines.push(if off { "Wi-Fi is off" } else { "Not connected" }.into());
    }
    lines.join("\n")
}

/// Whether Bluetooth's on, and what's connected.
pub fn bluetooth(s: &BluetoothState) -> String {
    if !s.powered() {
        return "Bluetooth is off".into();
    }
    let devices: Vec<String> = s
        .devices
        .iter()
        .filter(|d| d.connected)
        .map(|d| match d.battery {
            Some(b) => format!("{}, battery {b}%", name(&d.name)),
            None => name(&d.name),
        })
        .collect();
    if devices.is_empty() {
        "Bluetooth: nothing connected".into()
    } else {
        format!("Bluetooth\n{}", devices.join("\n"))
    }
}

/// What a battery is doing, and how long until it's done.
pub fn battery_state(d: &PowerDevice) -> (&'static str, Option<String>) {
    use BatteryState as B;
    let state = match d.state {
        B::Charging => "Charging",
        B::Discharging => "On battery",
        B::FullyCharged => "Charged",
        B::PendingCharge => "Not charging",
        B::Empty => "Empty",
        _ => "",
    };
    let left = match d.state {
        B::Charging => d.time_to_full.map(|t| (t, "until full")),
        B::Discharging => d.time_to_empty.map(|t| (t, "left")),
        _ => None,
    };
    let time = left.map(|(t, what)| {
        let m = t.as_secs() / 60;
        format!("{}:{:02} {what}", m / 60, m % 60)
    });
    (state, time)
}

/// The battery's charge, what it's doing, and how long until it's done.
pub fn battery(d: &PowerDevice) -> String {
    let (state, time) = battery_state(d);
    let mut tip = format!("Battery {:.0}%", d.percentage);
    if !state.is_empty() {
        tip.push('\n');
        tip.push_str(state);
        if let Some(t) = time {
            tip.push_str(", ");
            tip.push_str(&t);
        }
    }
    tip
}

/// The output's volume, and which output it is.
pub fn sound(volume: f32, muted: bool, output: &str) -> String {
    let mut tip = format!("Volume {:.0}%", volume * 100.0);
    if muted {
        tip.push_str(", muted");
    }
    if !output.trim().is_empty() {
        tip.push('\n');
        tip.push_str(&name(output));
    }
    tip
}

#[cfg(test)]
mod tests {
    use super::*;
    use aizome_sys::bluetooth::{Adapter, Device};
    use aizome_sys::network::{ActiveConnection, WifiNetwork};
    use std::time::Duration;

    fn active(id: &str, kind: &str, vpn: bool) -> ActiveConnection {
        ActiveConnection { path: id.into(), id: id.into(), kind: kind.into(), vpn, ..ActiveConnection::default() }
    }

    fn wifi(ssid: &str) -> WifiNetwork {
        WifiNetwork { ssid: ssid.into(), strength: 82, connected: true, ..WifiNetwork::default() }
    }

    fn on(primary: ActiveConnection, networks: Vec<WifiNetwork>) -> NetworkState {
        NetworkState {
            wifi_enabled: true,
            primary_connection: Some(primary.path.clone()),
            active: vec![primary],
            networks,
            ..NetworkState::default()
        }
    }

    #[test]
    fn the_network_says_what_it_is_or_why_there_is_none() {
        let home = on(active("Home", "802-11-wireless", false), vec![wifi("Home")]);
        assert_eq!(network(&home), "Wi-Fi: Home\nSignal 82%");
        let hidden = on(active("Hidden", "802-11-wireless", false), Vec::new());
        assert_eq!(network(&hidden), "Wi-Fi: Hidden");
        let vpn = on(active("Work", "wireguard", true), vec![wifi("Home")]);
        assert_eq!(network(&vpn), "VPN: Work\nWi-Fi: Home\nSignal 82%");
        let wired = on(active("Wired connection 1", "802-3-ethernet", false), Vec::new());
        assert_eq!(network(&wired), "Wired: Wired connection 1");
        assert_eq!(network(&on(active("Phone", "gsm", false), Vec::new())), "Phone");
        assert_eq!(network(&NetworkState { wifi_enabled: true, ..NetworkState::default() }), "Not connected");
        assert_eq!(network(&NetworkState::default()), "Wi-Fi is off");
        assert_eq!(network(&NetworkState { airplane_mode: true, ..home }), "Airplane mode is on");
    }

    #[test]
    fn bluetooth_lists_what_is_connected() {
        let mut s = BluetoothState::default();
        assert_eq!(bluetooth(&s), "Bluetooth is off");
        s.adapters = vec![Adapter { powered: true, ..Adapter::default() }];
        assert_eq!(bluetooth(&s), "Bluetooth: nothing connected");
        let device =
            |name: &str, connected, battery| Device { name: name.into(), connected, battery, ..Device::default() };
        s.devices = vec![device("Headset", true, Some(80)), device("Mouse", true, None), device("Old", false, None)];
        assert_eq!(bluetooth(&s), "Bluetooth\nHeadset, battery 80%\nMouse");
    }

    #[test]
    fn the_battery_says_what_it_is_doing() {
        let mut d = PowerDevice {
            percentage: 83.6,
            state: BatteryState::Discharging,
            time_to_empty: Some(Duration::from_secs(11_530)),
            ..PowerDevice::default()
        };
        assert_eq!(battery(&d), "Battery 84%\nOn battery, 3:12 left");
        d.state = BatteryState::FullyCharged;
        assert_eq!(battery(&d), "Battery 84%\nCharged");
        d.state = BatteryState::Unknown;
        assert_eq!(battery(&d), "Battery 84%");
    }

    #[test]
    fn names_from_outside_stay_on_one_short_line() {
        assert_eq!(name(" Cafe\n\tGuest "), "Cafe Guest");
        let long = name(&"é".repeat(300));
        assert_eq!(long.chars().count(), NAME);
        assert!(long.ends_with('…'));
        assert_eq!(sound(0.6, true, ""), "Volume 60%, muted");
    }
}

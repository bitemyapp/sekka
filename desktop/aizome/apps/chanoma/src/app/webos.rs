//! LG webOS LAN control inside Chanoma: EDID HDMI port detection, logind
//! suspend/resume wake triggers, SSDP discovery, pairing, and the
//! controller-navigable IP address prompt.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aizome_kit::MsgSender;
use aizome_kit::prelude::*;

use super::grownups::Sub;
use super::{Chanoma, Input, Msg, Screen};
use crate::devtools::Field;
use crate::pad::Family;
use crate::rules::LgTvSettings;
use crate::ui::keyboard::{Key, Keyboard, Typed};
use crate::ui::signin::SignIn;
use crate::webos::{Controller, DiscoveredTv, EdidLgTv, PairResult, SavedTv, SwitchOutcome, Target, WebOsError};

/// Live LG webOS LAN state held by [`Chanoma`].
#[derive(Default)]
pub struct LgTvState {
    pub controller: Controller,
    pub edid: Option<EdidLgTv>,
    pub scanning: bool,
    pub scanned: bool,
    pub discovered: Vec<DiscoveredTv>,
    pub pairing: Option<PairingTv>,
    pub pair_session: u64,
    pub testing: bool,
    pub last_error: Option<String>,
    pub expired_notified: bool,
}

/// An in-progress LG webOS pairing attempt.
pub struct PairingTv {
    pub ip: String,
    pub name: String,
    pub mac: Option<String>,
    /// The TV has acknowledged the register request and is showing the Accept prompt.
    pub prompted: bool,
    pub cancel: Arc<AtomicBool>,
}

/// Entering an LG TV's IP address manually with Chanoma's on-screen keyboard.
#[derive(Clone, Debug, PartialEq)]
pub struct TvIpPrompt {
    pub text: String,
    pub keys: Keyboard,
    pub error: Option<String>,
}

impl Chanoma {
    /// Start LG webOS helpers when `config.webos` is enabled: read DRM EDID,
    /// subscribe to logind resume events (without holding a sleep delay
    /// inhibitor), and wake/switch on `--tv` launch.
    pub fn init_webos(&mut self, tx: MsgSender<Msg>, cx: &mut Cx<Msg>) {
        if !self.config.webos {
            return;
        }
        self.lgtv.edid = crate::webos::detect_edid();
        if let Some(edid) = &self.lgtv.edid {
            log::info!(
                "chanoma: EDID detected LG display {:?} (CEC {:?}, HDMI {:?})",
                edid.name,
                edid.physical_address_str(),
                edid.hdmi_input
            );
            if !self.settings.lg_tv.is_paired()
                && let Some(port) = edid.hdmi_input
            {
                self.settings.lg_tv.hdmi_input = port;
            }
        }
        // Subscribe to logind without taking a sleep delay inhibitor.
        let t = tx.clone();
        self.logind = Some(aizome_sys::power::Logind::new(aizome_sys::Wake::new(move || {
            t.send(Msg::Power);
        })));
        if self.settings.lg_tv.is_paired() {
            self.sync_greeter_tv();
        }
        if self.config.tv {
            self.maybe_wake_tv(false, cx);
        }
    }

    /// Publish the paired LG webOS TV state to `aizome-greeter`'s socket-activated
    /// helper so the login screen can wake and switch the TV before sign-in.
    pub fn sync_greeter_tv(&self) {
        if !self.config.webos {
            return;
        }
        let lg = &self.settings.lg_tv;
        let saved = SavedTv {
            enabled: lg.enabled,
            ip: lg.ip.clone(),
            mac: lg.mac.clone(),
            name: lg.name.clone(),
            client_key: lg.client_key.clone(),
            hdmi_input: lg.clamped_hdmi(),
        };
        let _ = std::thread::Builder::new().name("chanoma-greeter-tv".into()).spawn(move || {
            if let Err(e) = crate::webos::publish_greeter_tv(&saved) {
                log::debug!("chanoma: greeter LG TV sync skipped: {e}");
            }
        });
    }

    /// Handle systemd-logind session events (waking the TV on system resume).
    pub fn power_changed(&mut self, cx: &mut Cx<Msg>) {
        let events = self.logind.as_ref().map_or_else(Vec::new, aizome_sys::power::Logind::take_events);
        let mut resumed = false;
        for event in events {
            if event == aizome_sys::power::SessionEvent::Resumed {
                resumed = true;
            }
            self.on_power_event(event);
        }
        if resumed {
            log::info!("chanoma: system resumed from suspend");
            self.maybe_wake_tv(false, cx);
        }
    }

    /// Wake the paired LG TV and switch it to Chanoma's HDMI input.
    ///
    /// Automatic calls (`manual == false`) obey `lg_tv.enabled` and cooldown;
    /// manual calls ("Test wake & switch") bypass cooldown and always report
    /// status in a toast.
    pub fn maybe_wake_tv(&mut self, manual: bool, cx: &mut Cx<Msg>) {
        if !self.config.webos {
            if manual {
                self.toast_note(crate::ui::Note::Tv, "LG TV network control is disabled", cx);
            }
            return;
        }
        if !self.settings.lg_tv.is_paired() {
            return;
        }
        if !manual && !self.settings.lg_tv.enabled {
            return;
        }
        let Some(tx) = self.sender.clone() else { return };
        let lg = &self.settings.lg_tv;
        let target = Target {
            ip: lg.ip.clone(),
            mac: (!lg.mac.trim().is_empty()).then(|| lg.mac.clone()),
            client_key: lg.client_key.clone(),
            hdmi_input: lg.clamped_hdmi(),
        };
        let started = self.lgtv.controller.trigger(target, manual, move |res| {
            tx.send(Msg::WebOsWake(manual, res));
        });
        if manual {
            if started {
                self.lgtv.testing = true;
                self.toast_note(crate::ui::Note::Tv, "Waking LG TV…", cx);
            } else {
                self.toast_note(crate::ui::Note::Tv, "Already waking LG TV…", cx);
            }
        }
    }

    pub fn webos_wake_done(&mut self, manual: bool, res: Result<SwitchOutcome, WebOsError>, cx: &mut Cx<Msg>) {
        if manual {
            self.lgtv.testing = false;
        }
        match res {
            Ok(SwitchOutcome::AlreadyOnInput(n)) => {
                self.lgtv.expired_notified = false;
                log::info!("chanoma: LG TV already on HDMI {n}");
                if manual {
                    self.toast_note(crate::ui::Note::Tv, format!("LG TV is already on HDMI {n}"), cx);
                }
            }
            Ok(SwitchOutcome::Switched(n)) => {
                self.lgtv.expired_notified = false;
                log::info!("chanoma: switched LG TV to HDMI {n}");
                if manual {
                    self.toast_note(crate::ui::Note::Tv, format!("Switched LG TV to HDMI {n}"), cx);
                }
            }
            Err(WebOsError::PairingExpired) => {
                log::warn!("chanoma: LG TV pairing key expired; re-pairing needed");
                if manual || !self.lgtv.expired_notified {
                    self.lgtv.expired_notified = true;
                    self.toast_note(crate::ui::Note::Tv, "LG TV pairing expired — pair it again in Settings", cx);
                }
            }
            Err(e) => {
                log::warn!("chanoma: LG TV wake/switch failed: {e}");
                if manual {
                    self.toast_note(crate::ui::Note::Tv, format!("Couldn't wake LG TV: {e}"), cx);
                }
            }
        }
    }

    /// Scan the LAN via SSDP for LG webOS TVs.
    pub fn start_lgtv_scan(&mut self, cx: &mut Cx<Msg>) {
        if self.lgtv.scanning {
            return;
        }
        self.lgtv.last_error = None;
        if !self.config.webos {
            self.lgtv.scanned = true;
            self.lgtv.scanning = false;
            return;
        }
        self.lgtv.scanning = true;
        cx.spawn(|| Msg::WebOsFound(crate::webos::discover_tvs(Duration::from_millis(2500))));
    }

    pub fn lgtv_found(&mut self, res: Result<Vec<DiscoveredTv>, String>, cx: &mut Cx<Msg>) {
        self.lgtv.scanning = false;
        self.lgtv.scanned = true;
        match res {
            Ok(tvs) => {
                log::info!("chanoma: SSDP found {} LG TV(s)", tvs.len());
                self.lgtv.discovered = tvs;
            }
            Err(e) => {
                log::warn!("chanoma: LG TV SSDP discovery failed: {e}");
                self.lgtv.last_error = Some(e);
            }
        }
        self.clamp_lgtv_focus();
        let _ = cx;
    }

    /// Begin SSAP prompt pairing with an LG TV at `ip`.
    pub fn start_lgtv_pair(&mut self, ip: String, name: String, mac: Option<String>, cx: &mut Cx<Msg>) {
        self.cancel_lgtv_pair();
        self.lgtv.last_error = None;
        if !self.config.webos {
            self.lgtv.last_error = Some("LG TV network control is disabled".into());
            return;
        }
        let Some(tx) = self.sender.clone() else { return };
        self.lgtv.pair_session += 1;
        let session = self.lgtv.pair_session;
        let cancel = Arc::new(AtomicBool::new(false));
        self.lgtv.pairing = Some(PairingTv { ip: ip.clone(), name, mac, prompted: false, cancel: cancel.clone() });
        self.clamp_lgtv_focus();
        let tx_prompt = tx.clone();
        let _ = std::thread::Builder::new().name("chanoma-webos-pair".into()).spawn(move || {
            let res = crate::webos::pair(&ip, &cancel, || {
                tx_prompt.send(Msg::WebOsPrompt(session));
            });
            tx.send(Msg::WebOsPaired(session, res));
        });
        let _ = cx;
    }

    pub fn lgtv_prompted(&mut self, session: u64, cx: &mut Cx<Msg>) {
        if session != self.lgtv.pair_session {
            return;
        }
        if let Some(p) = &mut self.lgtv.pairing {
            p.prompted = true;
            self.toast_note(crate::ui::Note::Tv, "Accept “Chanoma” on your LG TV screen", cx);
        }
    }

    pub fn lgtv_paired(&mut self, session: u64, res: Result<PairResult, WebOsError>, cx: &mut Cx<Msg>) {
        if session != self.lgtv.pair_session {
            return;
        }
        let Some(p) = self.lgtv.pairing.take() else { return };
        match res {
            Ok(done) => {
                let hdmi_input = self
                    .lgtv
                    .edid
                    .as_ref()
                    .and_then(|e| e.hdmi_input)
                    .unwrap_or_else(|| self.settings.lg_tv.clamped_hdmi());
                let name = if p.name.trim().is_empty() {
                    self.lgtv.edid.as_ref().and_then(|e| e.name.clone()).unwrap_or_default()
                } else {
                    p.name
                };
                self.settings.lg_tv = LgTvSettings {
                    enabled: true,
                    ip: done.ip,
                    mac: done.mac.or(p.mac).unwrap_or_default(),
                    name,
                    client_key: done.client_key,
                    hdmi_input,
                };
                self.lgtv.expired_notified = false;
                self.lgtv.discovered.clear();
                self.save_settings();
                self.sync_greeter_tv();
                let label = self.settings.lg_tv.display_name().to_owned();
                log::info!("chanoma: paired LG TV {label} ({})", self.settings.lg_tv.ip);
                self.toast_note(crate::ui::Note::Tv, format!("Paired {label}"), cx);
                if self.grownups.sub == Some(Sub::LgTv) {
                    self.grownups.row = self.grownups_page().first_row();
                    self.grownups.first = 0;
                    self.focus = self.grownups.focus();
                }
            }
            Err(WebOsError::Cancelled) => {
                self.clamp_lgtv_focus();
            }
            Err(e) => {
                log::warn!("chanoma: LG TV pairing failed: {e}");
                let msg = e.to_string();
                self.lgtv.last_error = Some(msg.clone());
                self.toast_note(crate::ui::Note::Tv, msg, cx);
                self.clamp_lgtv_focus();
            }
        }
    }

    pub fn cancel_lgtv_pair(&mut self) {
        if let Some(p) = self.lgtv.pairing.take() {
            p.cancel.store(true, Ordering::Relaxed);
        }
        self.lgtv.pair_session += 1;
    }

    pub fn forget_lgtv(&mut self, cx: &mut Cx<Msg>) {
        self.cancel_lgtv_pair();
        let default_hdmi = self.lgtv.edid.as_ref().and_then(|e| e.hdmi_input).unwrap_or(1);
        self.settings.lg_tv.forget(default_hdmi);
        self.lgtv.expired_notified = false;
        self.lgtv.last_error = None;
        self.save_settings();
        self.sync_greeter_tv();
        self.toast_note(crate::ui::Note::Tv, "LG TV forgotten", cx);
        if self.grownups.sub == Some(Sub::LgTv) {
            self.grownups.row = self.grownups_page().first_row();
            self.grownups.first = 0;
            self.focus = self.grownups.focus();
        }
    }

    fn clamp_lgtv_focus(&mut self) {
        if self.grownups.sub == Some(Sub::LgTv) {
            let page = self.grownups_page();
            self.grownups.row = self.grownups.row.min(page.rows.len().saturating_sub(1));
            if page.rows.get(self.grownups.row).is_none_or(|r| r.heading) {
                self.grownups.row = page.first_row();
            }
            self.grownups.first = page.first;
            if self.screen == Screen::GrownUps && self.modal.is_none() {
                self.focus = self.grownups.focus();
            }
        }
    }

    // Manual IP address prompt (controller-, keyboard-, and mouse-navigable).

    pub fn open_tv_ip(&mut self, cx: &mut Cx<Msg>) {
        // Start focus on row 0 (digits 1..0) so typing an IP with a controller is quick.
        let mut keys = Keyboard::new(None);
        keys.at = (0, 0);
        self.tv_ip = Some(TvIpPrompt { text: self.settings.lg_tv.ip.clone(), keys, error: None });
        self.go(Screen::TvIp, cx);
    }

    pub fn tv_ip_view(&self) -> SignIn {
        let err = self.tv_ip.as_ref().and_then(|p| p.error.clone());
        SignIn {
            icon: Icon::Tv,
            role: Role::Accent,
            title: "Enter LG TV IP address".into(),
            lines: vec![
                "Find the TV's IP address in its Network settings (for example, 192.168.1.50).".into(),
                "Turn on Mobile TV On / LG Connect Apps, then press Enter to pair.".into(),
            ],
            error: err,
            checking: false,
        }
    }

    pub fn tv_ip_keyboard(&self) -> Option<Keyboard> {
        let p = self.tv_ip.as_ref()?;
        let family = match self.family {
            Family::Keyboard => self.controllers.first().map_or(Family::Generic, |c| c.family),
            f => f,
        };
        let n = p.text.chars().count();
        Some(Keyboard {
            family,
            ok: self.ok_button(family),
            back: self.back_button(family),
            fixed_caret: true,
            field: Some(Field {
                label: "LG TV IP address".into(),
                text: p.text.clone(),
                length: n,
                caret: n,
                secret: false,
            }),
            ..p.keys.clone()
        })
    }

    pub fn tv_ip_input(&mut self, i: Input, cx: &mut Cx<Msg>) {
        let keyboard = self.family == Family::Keyboard;
        let Some(p) = &mut self.tv_ip else { return };
        match i {
            Input::Dir(d) => p.keys.step(d),
            Input::Ok if keyboard => self.tv_ip_submit(cx),
            Input::Ok => {
                let key = p.keys.key();
                self.tv_ip_key(key, cx);
            }
            Input::Digit(d) => self.tv_ip_append(&d.to_string()),
            Input::Typed(c) if c.is_ascii_digit() || c == '.' => self.tv_ip_append(&c.to_string()),
            Input::Erase => {
                p.text.pop();
                p.error = None;
            }
            Input::Menu => self.tv_ip_submit(cx),
            Input::Back => self.leave_tv_ip(cx),
            _ => {}
        }
    }

    pub fn tv_ip_click_key(&mut self, n: usize, cx: &mut Cx<Msg>) {
        let Some(p) = &mut self.tv_ip else { return };
        p.keys.go_to(n);
        let key = p.keys.key();
        self.tv_ip_key(key, cx);
    }

    fn tv_ip_key(&mut self, key: Key, cx: &mut Cx<Msg>) {
        let Some(p) = &mut self.tv_ip else { return };
        match p.keys.press(key) {
            Some(Typed::Text(t)) => {
                let filtered: String = t.chars().filter(|c| c.is_ascii_digit() || *c == '.').collect();
                if !filtered.is_empty() {
                    self.tv_ip_append(&filtered);
                }
            }
            Some(Typed::Edit(crate::devtools::Key::Backspace)) => {
                p.text.pop();
                p.error = None;
            }
            Some(Typed::Edit(crate::devtools::Key::Enter)) => self.tv_ip_submit(cx),
            _ => {}
        }
    }

    fn tv_ip_append(&mut self, s: &str) {
        if let Some(p) = &mut self.tv_ip
            && p.text.len() + s.len() <= 15
        {
            p.text.push_str(s);
            p.error = None;
        }
    }

    fn tv_ip_submit(&mut self, cx: &mut Cx<Msg>) {
        let Some(p) = &mut self.tv_ip else { return };
        let trimmed = p.text.trim().to_owned();
        let Ok(addr) = trimmed.parse::<Ipv4Addr>() else {
            p.error = Some("Enter an IPv4 address, like 192.168.1.50".into());
            return;
        };
        if addr.is_unspecified() || addr.is_broadcast() {
            p.error = Some("Enter the TV's local IP address".into());
            return;
        }
        self.tv_ip = None;
        self.go(Screen::GrownUps, cx);
        self.focus = self.grownups.focus();
        self.start_lgtv_pair(addr.to_string(), String::new(), None, cx);
    }

    pub fn leave_tv_ip(&mut self, cx: &mut Cx<Msg>) {
        self.tv_ip = None;
        self.go(Screen::GrownUps, cx);
        self.focus = self.grownups.focus();
    }
}

//! Linux HDMI-CEC (`/dev/cec*`): waking the television with One Touch Play,
//! answering standard CEC bus queries as a Playback device, and reading the
//! television's remote control.
//!
//! Spoken directly to the kernel's CEC character devices (`<linux/cec.h>`) on
//! a background thread, in the same style as `aizome-gamepad`'s evdev thread:
//!
//! - **Hot-plug through inotify**: `/dev` is watched (`IN_CREATE`, `IN_ATTRIB`,
//!   `IN_DELETE`, `IN_MOVED_TO`) so USB/DP-AUX CEC adapters plugged in later,
//!   or whose `uaccess` ACL arrives after creation, are opened automatically.
//! - **Playback device**: once an adapter has a valid physical address
//!   (`!= 0xFFFF`, including across `CEC_EVENT_STATE_CHANGE` updates), Chanoma
//!   claims a `Playback` logical address with OSD name `"Chanoma"` (respecting
//!   `CEC_CAP_LOG_ADDRS` and `CEC_CAP_TRANSMIT`, without enabling `rc-core`
//!   passthrough so remote presses aren't duplicated as keyboard events).
//! - **One Touch Play**: [`Cec::wake_tv`] sends `<Image View On>` to the TV
//!   and broadcasts `<Active Source>`, debounced by [`WAKE_COOLDOWN`].
//! - **Passive responder & remote**: answers `<Request Active Source>` (while
//!   active), `<Give Device Power Status>`, `<Give Physical Address>`,
//!   `<Give OSD Name>`, and `<Menu Request>`, and turns `<User Control
//!   Pressed>` remote codes into Chanoma [`Input`] events.

use std::collections::HashSet;
use std::ffi::{CStr, CString, OsStr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::app::Input;
use crate::pad::Dir;

/// OSD name advertised on the CEC bus (at most 14 ASCII bytes).
pub const OSD_NAME: &str = "Chanoma";
/// Minimum interval between automatic One Touch Play wake transmissions.
pub const WAKE_COOLDOWN: Duration = Duration::from_secs(5);
/// How long a wake requested while HDMI/CEC is re-acquiring a physical
/// address (for instance, right after system resume) stays armed.
const PENDING_WAKE_TTL: Duration = Duration::from_secs(10);
/// How often `/dev/cec*` nodes that couldn't be opened yet are retried.
const RETRY_EVERY: Duration = Duration::from_secs(2);

// --- <linux/cec.h> constants ---

pub const CEC_MAX_MSG_SIZE: usize = 16;
pub const CEC_MAX_LOG_ADDRS: usize = 4;

pub const CEC_LOG_ADDR_INVALID: u8 = 0xff;
pub const CEC_PHYS_ADDR_INVALID: u16 = 0xffff;
pub const CEC_VENDOR_ID_NONE: u32 = 0xffff_ffff;

pub const CEC_LOG_ADDR_TV: u8 = 0;
pub const CEC_LOG_ADDR_PLAYBACK_1: u8 = 4;
pub const CEC_LOG_ADDR_PLAYBACK_2: u8 = 8;
pub const CEC_LOG_ADDR_PLAYBACK_3: u8 = 11;
pub const CEC_LOG_ADDR_UNREGISTERED: u8 = 15;
pub const CEC_LOG_ADDR_BROADCAST: u8 = 15;

pub const CEC_LOG_ADDR_TYPE_PLAYBACK: u8 = 3;

pub const CEC_MODE_NO_INITIATOR: u32 = 0x0;
pub const CEC_MODE_INITIATOR: u32 = 0x1;
pub const CEC_MODE_NO_FOLLOWER: u32 = 0x0 << 4;
pub const CEC_MODE_FOLLOWER: u32 = 0x1 << 4;

pub const CEC_CAP_PHYS_ADDR: u32 = 1 << 0;
pub const CEC_CAP_LOG_ADDRS: u32 = 1 << 1;
pub const CEC_CAP_TRANSMIT: u32 = 1 << 2;
pub const CEC_CAP_PASSTHROUGH: u32 = 1 << 3;
pub const CEC_CAP_RC: u32 = 1 << 4;

pub const CEC_LOG_ADDRS_FL_ALLOW_UNREG_FALLBACK: u32 = 1 << 0;
pub const CEC_LOG_ADDRS_FL_ALLOW_RC_PASSTHRU: u32 = 1 << 1;
pub const CEC_LOG_ADDRS_FL_CONFIG_FAILED: u32 = 1 << 3;

pub const CEC_TX_STATUS_OK: u8 = 1 << 0;
pub const CEC_RX_STATUS_OK: u8 = 1 << 0;

pub const CEC_EVENT_STATE_CHANGE: u32 = 1;
pub const CEC_EVENT_LOST_MSGS: u32 = 2;

pub const CEC_OP_CEC_VERSION_1_4: u8 = 5;
pub const CEC_OP_CEC_VERSION_2_0: u8 = 6;

pub const CEC_OP_PRIM_DEVTYPE_PLAYBACK: u8 = 4;
pub const CEC_OP_ALL_DEVTYPE_PLAYBACK: u8 = 0x10;
pub const CEC_OP_FEAT_RC_SRC_HAS_DEV_ROOT_MENU: u8 = 0x50;
pub const CEC_OP_FEAT_RC_SRC_HAS_CONTENTS_MENU: u8 = 0x44;

// Opcodes.
pub const CEC_MSG_IMAGE_VIEW_ON: u8 = 0x04;
pub const CEC_MSG_STANDBY: u8 = 0x36;
pub const CEC_MSG_USER_CONTROL_PRESSED: u8 = 0x44;
pub const CEC_MSG_USER_CONTROL_RELEASED: u8 = 0x45;
pub const CEC_MSG_GIVE_OSD_NAME: u8 = 0x46;
pub const CEC_MSG_SET_OSD_NAME: u8 = 0x47;
pub const CEC_MSG_ROUTING_CHANGE: u8 = 0x80;
pub const CEC_MSG_ROUTING_INFORMATION: u8 = 0x81;
pub const CEC_MSG_ACTIVE_SOURCE: u8 = 0x82;
pub const CEC_MSG_GIVE_PHYSICAL_ADDR: u8 = 0x83;
pub const CEC_MSG_REPORT_PHYSICAL_ADDR: u8 = 0x84;
pub const CEC_MSG_REQUEST_ACTIVE_SOURCE: u8 = 0x85;
pub const CEC_MSG_SET_STREAM_PATH: u8 = 0x86;
pub const CEC_MSG_MENU_REQUEST: u8 = 0x8d;
pub const CEC_MSG_MENU_STATUS: u8 = 0x8e;
pub const CEC_MSG_GIVE_DEVICE_POWER_STATUS: u8 = 0x8f;
pub const CEC_MSG_REPORT_POWER_STATUS: u8 = 0x90;

pub const CEC_OP_POWER_STATUS_ON: u8 = 0x00;

pub const CEC_OP_MENU_REQUEST_ACTIVATE: u8 = 0x00;
pub const CEC_OP_MENU_REQUEST_DEACTIVATE: u8 = 0x01;
pub const CEC_OP_MENU_REQUEST_QUERY: u8 = 0x02;
pub const CEC_OP_MENU_STATE_ACTIVATED: u8 = 0x00;
pub const CEC_OP_MENU_STATE_DEACTIVATED: u8 = 0x01;

// User Control Pressed UI commands.
pub const CEC_OP_UI_CMD_SELECT: u8 = 0x00;
pub const CEC_OP_UI_CMD_UP: u8 = 0x01;
pub const CEC_OP_UI_CMD_DOWN: u8 = 0x02;
pub const CEC_OP_UI_CMD_LEFT: u8 = 0x03;
pub const CEC_OP_UI_CMD_RIGHT: u8 = 0x04;
pub const CEC_OP_UI_CMD_DEVICE_ROOT_MENU: u8 = 0x09;
pub const CEC_OP_UI_CMD_CONTENTS_MENU: u8 = 0x0b;
pub const CEC_OP_UI_CMD_BACK: u8 = 0x0d;
pub const CEC_OP_UI_CMD_MEDIA_TOP_MENU: u8 = 0x10;
pub const CEC_OP_UI_CMD_NUMBER_0_OR_NUMBER_10: u8 = 0x20;
pub const CEC_OP_UI_CMD_NUMBER_1: u8 = 0x21;
pub const CEC_OP_UI_CMD_NUMBER_2: u8 = 0x22;
pub const CEC_OP_UI_CMD_NUMBER_3: u8 = 0x23;
pub const CEC_OP_UI_CMD_NUMBER_4: u8 = 0x24;
pub const CEC_OP_UI_CMD_NUMBER_5: u8 = 0x25;
pub const CEC_OP_UI_CMD_NUMBER_6: u8 = 0x26;
pub const CEC_OP_UI_CMD_NUMBER_7: u8 = 0x27;
pub const CEC_OP_UI_CMD_NUMBER_8: u8 = 0x28;
pub const CEC_OP_UI_CMD_NUMBER_9: u8 = 0x29;
pub const CEC_OP_UI_CMD_ENTER: u8 = 0x2b;
pub const CEC_OP_UI_CMD_CLEAR: u8 = 0x2c;
pub const CEC_OP_UI_CMD_PAGE_UP: u8 = 0x37;
pub const CEC_OP_UI_CMD_PAGE_DOWN: u8 = 0x38;
pub const CEC_OP_UI_CMD_PLAY: u8 = 0x44;
pub const CEC_OP_UI_CMD_STOP: u8 = 0x45;
pub const CEC_OP_UI_CMD_PAUSE: u8 = 0x46;
pub const CEC_OP_UI_CMD_PLAY_FUNCTION: u8 = 0x60;
pub const CEC_OP_UI_CMD_PAUSE_PLAY_FUNCTION: u8 = 0x61;

// --- <linux/cec.h> ABI structs ---

/// `struct cec_caps` (76 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CecCaps {
    pub driver: [u8; 32],
    pub name: [u8; 32],
    pub available_log_addrs: u32,
    pub capabilities: u32,
    pub version: u32,
}

/// `struct cec_log_addrs` (92 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CecLogAddrs {
    pub log_addr: [u8; CEC_MAX_LOG_ADDRS],
    pub log_addr_mask: u16,
    pub cec_version: u8,
    pub num_log_addrs: u8,
    pub vendor_id: u32,
    pub flags: u32,
    pub osd_name: [u8; 15],
    pub primary_device_type: [u8; CEC_MAX_LOG_ADDRS],
    pub log_addr_type: [u8; CEC_MAX_LOG_ADDRS],
    pub all_device_types: [u8; CEC_MAX_LOG_ADDRS],
    pub features: [[u8; 12]; CEC_MAX_LOG_ADDRS],
}

/// `struct cec_msg` (56 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CecMsg {
    pub tx_ts: u64,
    pub rx_ts: u64,
    pub len: u32,
    pub timeout: u32,
    pub sequence: u32,
    pub flags: u32,
    pub msg: [u8; CEC_MAX_MSG_SIZE],
    pub reply: u8,
    pub rx_status: u8,
    pub tx_status: u8,
    pub tx_arb_lost_cnt: u8,
    pub tx_nack_cnt: u8,
    pub tx_low_drive_cnt: u8,
    pub tx_error_cnt: u8,
}

impl CecMsg {
    /// Initialise a frame from `initiator` to `destination` with `payload`
    /// bytes (opcode followed by operands).
    pub fn from_bytes(initiator: u8, destination: u8, payload: &[u8]) -> CecMsg {
        let mut m = CecMsg::default();
        m.msg[0] = ((initiator & 0x0f) << 4) | (destination & 0x0f);
        let n = payload.len().min(CEC_MAX_MSG_SIZE - 1);
        m.msg[1..1 + n].copy_from_slice(&payload[..n]);
        m.len = (1 + n) as u32;
        m
    }

    pub fn initiator(&self) -> u8 {
        self.msg[0] >> 4
    }

    pub fn destination(&self) -> u8 {
        self.msg[0] & 0x0f
    }

    pub fn opcode(&self) -> Option<u8> {
        (self.len > 1).then_some(self.msg[1])
    }

    pub fn bytes(&self) -> &[u8] {
        &self.msg[..(self.len as usize).min(CEC_MAX_MSG_SIZE)]
    }

    /// True if `CEC_RECEIVE` returned the async result of an earlier
    /// non-blocking `CEC_TRANSMIT` (`cec_msg_recv_is_tx_result`).
    pub fn is_tx_result(&self) -> bool {
        self.sequence != 0 && self.tx_status != 0 && self.rx_status == 0
    }
}

/// `struct cec_event_state_change` (6 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CecEventStateChange {
    pub phys_addr: u16,
    pub log_addr_mask: u16,
    pub have_conn_info: u16,
}

/// Union payload of `struct cec_event` (64 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub union CecEventPayload {
    pub state_change: CecEventStateChange,
    pub lost_msgs: u32,
    pub raw: [u32; 16],
}

impl Default for CecEventPayload {
    fn default() -> Self {
        Self { raw: [0; 16] }
    }
}

/// `struct cec_event` (80 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CecEvent {
    pub ts: u64,
    pub event: u32,
    pub flags: u32,
    pub payload: CecEventPayload,
}

// --- ioctl request encoding (<asm-generic/ioctl.h>, magic 'a') ---

const IOC_NONE: u64 = 0;
const IOC_WRITE: u64 = 1;
const IOC_READ: u64 = 2;

const fn ioc(dir: u64, ty: u8, nr: u64, size: u64) -> u64 {
    (dir << 30) | (size << 16) | ((ty as u64) << 8) | nr
}

#[allow(dead_code)]
const fn io(ty: u8, nr: u64) -> u64 {
    ioc(IOC_NONE, ty, nr, 0)
}

const fn ior<T>(ty: u8, nr: u64) -> u64 {
    ioc(IOC_READ, ty, nr, std::mem::size_of::<T>() as u64)
}

const fn iow<T>(ty: u8, nr: u64) -> u64 {
    ioc(IOC_WRITE, ty, nr, std::mem::size_of::<T>() as u64)
}

const fn iowr<T>(ty: u8, nr: u64) -> u64 {
    ioc(IOC_READ | IOC_WRITE, ty, nr, std::mem::size_of::<T>() as u64)
}

pub const CEC_ADAP_G_CAPS: u64 = iowr::<CecCaps>(b'a', 0);
pub const CEC_ADAP_G_PHYS_ADDR: u64 = ior::<u16>(b'a', 1);
pub const CEC_ADAP_S_PHYS_ADDR: u64 = iow::<u16>(b'a', 2);
pub const CEC_ADAP_G_LOG_ADDRS: u64 = ior::<CecLogAddrs>(b'a', 3);
pub const CEC_ADAP_S_LOG_ADDRS: u64 = iowr::<CecLogAddrs>(b'a', 4);
pub const CEC_TRANSMIT: u64 = iowr::<CecMsg>(b'a', 5);
pub const CEC_RECEIVE: u64 = iowr::<CecMsg>(b'a', 6);
pub const CEC_DQEVENT: u64 = iowr::<CecEvent>(b'a', 7);
pub const CEC_G_MODE: u64 = ior::<u32>(b'a', 8);
pub const CEC_S_MODE: u64 = iow::<u32>(b'a', 9);

// --- Protocol builders & pure logic ---

/// Build a `struct cec_log_addrs` claiming one `Playback` logical address
/// named [`OSD_NAME`]. Does not enable `CEC_LOG_ADDRS_FL_ALLOW_RC_PASSTHRU`
/// so TV remote keys are read once via `/dev/cec*` rather than duplicated
/// through `rc-core`.
pub fn playback_log_addrs(cec_version: u8) -> CecLogAddrs {
    let mut addrs = CecLogAddrs {
        cec_version,
        num_log_addrs: 1,
        vendor_id: CEC_VENDOR_ID_NONE,
        flags: CEC_LOG_ADDRS_FL_ALLOW_UNREG_FALLBACK,
        ..CecLogAddrs::default()
    };
    let name = OSD_NAME.as_bytes();
    let n = name.len().min(addrs.osd_name.len() - 1);
    addrs.osd_name[..n].copy_from_slice(&name[..n]);
    addrs.primary_device_type[0] = CEC_OP_PRIM_DEVTYPE_PLAYBACK;
    addrs.log_addr_type[0] = CEC_LOG_ADDR_TYPE_PLAYBACK;
    if cec_version >= CEC_OP_CEC_VERSION_2_0 {
        addrs.all_device_types[0] = CEC_OP_ALL_DEVTYPE_PLAYBACK;
        addrs.features[0][0] = CEC_OP_FEAT_RC_SRC_HAS_DEV_ROOT_MENU | CEC_OP_FEAT_RC_SRC_HAS_CONTENTS_MENU;
    }
    addrs
}

/// `<Image View On>` (`0x04`) directed to the television (`0x0`).
pub fn msg_image_view_on(initiator: u8) -> CecMsg {
    CecMsg::from_bytes(initiator, CEC_LOG_ADDR_TV, &[CEC_MSG_IMAGE_VIEW_ON])
}

/// `<Active Source>` (`0x82`) broadcast (`0xF`) carrying `phys_addr`.
pub fn msg_active_source(initiator: u8, phys_addr: u16) -> CecMsg {
    let [hi, lo] = phys_addr.to_be_bytes();
    CecMsg::from_bytes(initiator, CEC_LOG_ADDR_BROADCAST, &[CEC_MSG_ACTIVE_SOURCE, hi, lo])
}

/// One Touch Play sequence: `<Image View On>` to TV followed by broadcast
/// `<Active Source>`.
pub fn one_touch_play_frames(initiator: u8, phys_addr: u16) -> [CecMsg; 2] {
    [msg_image_view_on(initiator), msg_active_source(initiator, phys_addr)]
}

/// `<Report Power Status>` (`0x90`) directed to `destination`.
pub fn msg_report_power_status(initiator: u8, destination: u8, status: u8) -> CecMsg {
    CecMsg::from_bytes(initiator, destination, &[CEC_MSG_REPORT_POWER_STATUS, status])
}

/// `<Report Physical Address>` (`0x84`) broadcast (`0xF`).
pub fn msg_report_physical_addr(initiator: u8, phys_addr: u16, device_type: u8) -> CecMsg {
    let [hi, lo] = phys_addr.to_be_bytes();
    CecMsg::from_bytes(initiator, CEC_LOG_ADDR_BROADCAST, &[CEC_MSG_REPORT_PHYSICAL_ADDR, hi, lo, device_type])
}

/// `<Set OSD Name>` (`0x47`) directed to `destination` (at most 14 bytes, no
/// NUL byte on the wire).
pub fn msg_set_osd_name(initiator: u8, destination: u8, name: &str) -> CecMsg {
    let bytes = name.as_bytes();
    let n = bytes.len().min(14);
    let mut payload = [0u8; 15];
    payload[0] = CEC_MSG_SET_OSD_NAME;
    payload[1..1 + n].copy_from_slice(&bytes[..n]);
    CecMsg::from_bytes(initiator, destination, &payload[..1 + n])
}

/// `<Menu Status>` (`0x8E`) directed to `destination`.
pub fn msg_menu_status(initiator: u8, destination: u8, state: u8) -> CecMsg {
    CecMsg::from_bytes(initiator, destination, &[CEC_MSG_MENU_STATUS, state])
}

/// Translate a CEC `<User Control Pressed>` (`0x44`) UI command byte into a
/// Chanoma [`Input`].
pub fn map_remote_key(ui_cmd: u8) -> Option<Input> {
    Some(match ui_cmd {
        CEC_OP_UI_CMD_UP => Input::Dir(Dir::Up),
        CEC_OP_UI_CMD_DOWN => Input::Dir(Dir::Down),
        CEC_OP_UI_CMD_LEFT => Input::Dir(Dir::Left),
        CEC_OP_UI_CMD_RIGHT => Input::Dir(Dir::Right),
        CEC_OP_UI_CMD_SELECT | CEC_OP_UI_CMD_ENTER => Input::Ok,
        CEC_OP_UI_CMD_BACK | CEC_OP_UI_CMD_STOP => Input::Back,
        CEC_OP_UI_CMD_DEVICE_ROOT_MENU | CEC_OP_UI_CMD_CONTENTS_MENU | CEC_OP_UI_CMD_MEDIA_TOP_MENU => Input::Home,
        CEC_OP_UI_CMD_PLAY | CEC_OP_UI_CMD_PAUSE | CEC_OP_UI_CMD_PLAY_FUNCTION | CEC_OP_UI_CMD_PAUSE_PLAY_FUNCTION => {
            Input::Space
        }
        CEC_OP_UI_CMD_NUMBER_0_OR_NUMBER_10 => Input::Digit(0),
        CEC_OP_UI_CMD_NUMBER_1..=CEC_OP_UI_CMD_NUMBER_9 => Input::Digit(ui_cmd - CEC_OP_UI_CMD_NUMBER_0_OR_NUMBER_10),
        CEC_OP_UI_CMD_PAGE_UP => Input::Prev,
        CEC_OP_UI_CMD_PAGE_DOWN => Input::Next,
        CEC_OP_UI_CMD_CLEAR => Input::Erase,
        _ => return None,
    })
}

/// What handling an incoming CEC message produced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IncomingOutcome {
    pub reply: Option<CecMsg>,
    pub input: Option<Input>,
}

/// Handle a received CEC message for an adapter whose logical address is
/// `our_la` and physical address is `phys_addr`, updating whether Chanoma is
/// currently the active source (`active`).
pub fn handle_incoming_message(msg: &CecMsg, our_la: u8, phys_addr: u16, active: &mut bool) -> IncomingOutcome {
    let Some(opcode) = msg.opcode() else {
        return IncomingOutcome::default();
    };
    let src = msg.initiator();
    let dst = msg.destination();
    if our_la != CEC_LOG_ADDR_UNREGISTERED && src == our_la {
        return IncomingOutcome::default();
    }
    let directed_to_us = our_la != CEC_LOG_ADDR_UNREGISTERED && dst == our_la;
    let is_broadcast = dst == CEC_LOG_ADDR_BROADCAST;

    match opcode {
        CEC_MSG_REQUEST_ACTIVE_SOURCE if is_broadcast && msg.len == 2 => {
            let reply = (*active && phys_addr != CEC_PHYS_ADDR_INVALID).then(|| msg_active_source(our_la, phys_addr));
            IncomingOutcome { reply, input: None }
        }
        CEC_MSG_ACTIVE_SOURCE if is_broadcast && msg.len >= 4 => {
            let other = u16::from_be_bytes([msg.msg[2], msg.msg[3]]);
            *active = other == phys_addr && phys_addr != CEC_PHYS_ADDR_INVALID;
            IncomingOutcome::default()
        }
        CEC_MSG_SET_STREAM_PATH if is_broadcast && msg.len >= 4 => {
            let target = u16::from_be_bytes([msg.msg[2], msg.msg[3]]);
            if target == phys_addr && phys_addr != CEC_PHYS_ADDR_INVALID {
                *active = true;
                IncomingOutcome { reply: Some(msg_active_source(our_la, phys_addr)), input: None }
            } else {
                *active = false;
                IncomingOutcome::default()
            }
        }
        CEC_MSG_ROUTING_CHANGE if is_broadcast && msg.len >= 6 => {
            let new_phys = u16::from_be_bytes([msg.msg[4], msg.msg[5]]);
            *active = new_phys == phys_addr && phys_addr != CEC_PHYS_ADDR_INVALID;
            IncomingOutcome::default()
        }
        CEC_MSG_ROUTING_INFORMATION if is_broadcast && msg.len >= 4 => {
            let new_phys = u16::from_be_bytes([msg.msg[2], msg.msg[3]]);
            *active = new_phys == phys_addr && phys_addr != CEC_PHYS_ADDR_INVALID;
            IncomingOutcome::default()
        }
        CEC_MSG_STANDBY if directed_to_us || is_broadcast => {
            *active = false;
            IncomingOutcome::default()
        }
        CEC_MSG_GIVE_DEVICE_POWER_STATUS if directed_to_us && src != CEC_LOG_ADDR_UNREGISTERED && msg.len == 2 => {
            IncomingOutcome { reply: Some(msg_report_power_status(our_la, src, CEC_OP_POWER_STATUS_ON)), input: None }
        }
        CEC_MSG_GIVE_PHYSICAL_ADDR if directed_to_us && msg.len == 2 => {
            let reply = (phys_addr != CEC_PHYS_ADDR_INVALID)
                .then(|| msg_report_physical_addr(our_la, phys_addr, CEC_OP_PRIM_DEVTYPE_PLAYBACK));
            IncomingOutcome { reply, input: None }
        }
        CEC_MSG_GIVE_OSD_NAME if directed_to_us && src != CEC_LOG_ADDR_UNREGISTERED && msg.len == 2 => {
            IncomingOutcome { reply: Some(msg_set_osd_name(our_la, src, OSD_NAME)), input: None }
        }
        CEC_MSG_MENU_REQUEST if directed_to_us && src != CEC_LOG_ADDR_UNREGISTERED && msg.len >= 3 => {
            let state = if msg.msg[2] == CEC_OP_MENU_REQUEST_DEACTIVATE {
                CEC_OP_MENU_STATE_DEACTIVATED
            } else {
                CEC_OP_MENU_STATE_ACTIVATED
            };
            IncomingOutcome { reply: Some(msg_menu_status(our_la, src, state)), input: None }
        }
        CEC_MSG_USER_CONTROL_PRESSED if directed_to_us && msg.len >= 3 => {
            IncomingOutcome { reply: None, input: map_remote_key(msg.msg[2]) }
        }
        _ => IncomingOutcome::default(),
    }
}

/// Debounces One Touch Play wake transmissions so rapid events don't spam the
/// CEC bus.
#[derive(Clone, Debug)]
pub struct WakeGate {
    last_sent: Option<Instant>,
    cooldown: Duration,
}

impl WakeGate {
    pub fn new(cooldown: Duration) -> WakeGate {
        WakeGate { last_sent: None, cooldown }
    }

    /// Returns `true` if a wake may be transmitted at `now`, recording `now`
    /// as the last transmission timestamp.
    pub fn allow(&mut self, now: Instant) -> bool {
        if self.last_sent.is_some_and(|t| now.saturating_duration_since(t) < self.cooldown) {
            return false;
        }
        self.last_sent = Some(now);
        true
    }

    /// Record a forced transmission (such as Settings' manual "Wake TV now").
    pub fn force(&mut self, now: Instant) {
        self.last_sent = Some(now);
    }
}

/// Format an HDMI physical address (`0x1234` -> `"1.2.3.4"`).
pub fn format_phys_addr(phys: u16) -> String {
    format!("{}.{}.{}.{}", (phys >> 12) & 0xf, (phys >> 8) & 0xf, (phys >> 4) & 0xf, phys & 0xf)
}

/// Whether `name` is a `/dev/cecN` device node name (`cec` + ASCII digits).
pub fn is_cec_dev_name(name: &[u8]) -> bool {
    name.strip_prefix(b"cec").is_some_and(|rest| !rest.is_empty() && rest.iter().all(u8::is_ascii_digit))
}

fn cstr_field(bytes: &[u8]) -> String {
    CStr::from_bytes_until_nul(bytes)
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or_else(|_| String::from_utf8_lossy(bytes).into_owned())
}

fn log_addr_from(addrs: &CecLogAddrs, mask: u16) -> Option<u8> {
    if addrs.num_log_addrs > 0 && addrs.log_addr[0] <= CEC_LOG_ADDR_UNREGISTERED && mask != 0 {
        return Some(addrs.log_addr[0]);
    }
    (mask != 0).then(|| mask.trailing_zeros() as u8)
}

fn already_chanoma_playback(addrs: &CecLogAddrs) -> bool {
    addrs.num_log_addrs > 0
        && addrs.log_addr_mask != 0
        && addrs.flags & CEC_LOG_ADDRS_FL_CONFIG_FAILED == 0
        && addrs.log_addr_type[0] == CEC_LOG_ADDR_TYPE_PLAYBACK
        && cstr_field(&addrs.osd_name) == OSD_NAME
}

// --- Public state & worker handle ---

/// Summary of a detected `/dev/cec*` adapter, for Chanoma's UI and wake logic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterInfo {
    pub path: PathBuf,
    pub driver: String,
    pub name: String,
    pub phys_addr: u16,
    pub log_addr: Option<u8>,
    pub can_transmit: bool,
}

impl AdapterInfo {
    /// Whether this adapter has both a valid HDMI physical address and a
    /// claimed logical address, and can transmit on the bus.
    pub fn ready(&self) -> bool {
        self.can_transmit && self.phys_addr != CEC_PHYS_ADDR_INVALID && self.log_addr.is_some()
    }

    pub fn phys_addr_label(&self) -> String {
        format_phys_addr(self.phys_addr)
    }

    pub fn label(&self) -> String {
        if !self.name.is_empty() {
            self.name.clone()
        } else if !self.driver.is_empty() {
            self.driver.clone()
        } else {
            self.path.file_name().map_or_else(|| "CEC".to_owned(), |n| n.to_string_lossy().into_owned())
        }
    }
}

/// Events reported from the CEC worker thread to Chanoma.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The set of detected adapters or their readiness changed.
    Adapters(Vec<AdapterInfo>),
    /// A TV remote button press translated to a Chanoma [`Input`].
    Input(Input),
}

enum Cmd {
    Wake { force: bool },
    Stop,
}

/// Background `/dev/cec*` worker thread handle.
pub struct Cec {
    cmds: Arc<Mutex<Vec<Cmd>>>,
    wake: Option<OwnedFd>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Cec {
    /// Watch `dir` (normally `/dev`) for `/dev/cec*` adapters, reporting
    /// adapter state changes and TV remote inputs through `send`.
    pub fn start(dir: PathBuf, send: impl Fn(Event) + Send + 'static) -> Cec {
        let cmds = Arc::new(Mutex::new(Vec::new()));
        let mut fds = [0; 2];
        // SAFETY: pipe2 writes two fresh descriptors, owned immediately below.
        let piped = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } == 0;
        let (read, write) = if piped {
            // SAFETY: just created by pipe2, uniquely owned here.
            unsafe { (Some(OwnedFd::from_raw_fd(fds[0])), Some(OwnedFd::from_raw_fd(fds[1]))) }
        } else {
            (None, None)
        };
        let worker = Worker::new(dir, cmds.clone(), read, Box::new(send));
        let thread = std::thread::Builder::new().name("chanoma-cec".into()).spawn(move || worker.run()).ok();
        Cec { cmds, wake: write, thread }
    }

    fn send(&self, cmd: Cmd) {
        self.cmds.lock().unwrap_or_else(|e| e.into_inner()).push(cmd);
        if let Some(w) = &self.wake {
            // SAFETY: writing a single wake byte to the pipe's write end.
            unsafe { libc::write(w.as_raw_fd(), [1u8].as_ptr().cast(), 1) };
        }
    }

    /// Ask the TV to turn on and switch to this HDMI input (One Touch Play),
    /// subject to [`WAKE_COOLDOWN`].
    pub fn wake_tv(&self) {
        self.send(Cmd::Wake { force: false });
    }

    /// Ask the TV to turn on and switch to this HDMI input immediately,
    /// bypassing the automatic cooldown (used by Settings' "Wake TV now").
    pub fn wake_tv_now(&self) {
        self.send(Cmd::Wake { force: true });
    }
}

impl Drop for Cec {
    fn drop(&mut self) {
        self.send(Cmd::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

// --- Kernel device wrapper ---

struct Adapter {
    fd: OwnedFd,
    path: PathBuf,
    caps: CecCaps,
    driver: String,
    name: String,
    phys_addr: u16,
    log_addr_mask: u16,
    log_addr: Option<u8>,
    /// Physical address we already asked the kernel to claim a logical address
    /// for, so repeated state events don't re-trigger `CEC_ADAP_S_LOG_ADDRS`.
    claimed_for_phys: Option<u16>,
    /// Whether Chanoma considers itself the active HDMI source on this bus.
    active: bool,
}

impl Adapter {
    fn open(path: &Path) -> std::io::Result<Adapter> {
        let c = CString::new(path.as_os_str().as_encoded_bytes()).map_err(std::io::Error::other)?;
        let flags = libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC;
        // SAFETY: `c` is a valid NUL-terminated path; fd is owned immediately.
        let fd = unsafe { libc::open(c.as_ptr(), flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: freshly opened fd, owned here alone.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let caps = ioctl_caps(fd.as_raw_fd())?;
        let driver = cstr_field(&caps.driver);
        let name = cstr_field(&caps.name);

        if caps.capabilities & CEC_CAP_TRANSMIT != 0 {
            let mut mode = CEC_MODE_INITIATOR | CEC_MODE_FOLLOWER;
            // SAFETY: CEC_S_MODE takes a pointer to a u32 mode bitmask.
            if unsafe { libc::ioctl(fd.as_raw_fd(), CEC_S_MODE as _, &mut mode) } != 0 {
                let err = std::io::Error::last_os_error();
                log::warn!(
                    "chanoma: {}: CEC_S_MODE follower failed ({err}); falling back to initiator",
                    path.display()
                );
                let mut fallback = CEC_MODE_INITIATOR | CEC_MODE_NO_FOLLOWER;
                // SAFETY: same as above.
                let _ = unsafe { libc::ioctl(fd.as_raw_fd(), CEC_S_MODE as _, &mut fallback) };
            }
        }

        let phys_addr = ioctl_phys_addr(fd.as_raw_fd()).unwrap_or(CEC_PHYS_ADDR_INVALID);
        let log_addrs = ioctl_get_log_addrs(fd.as_raw_fd()).unwrap_or_default();
        let log_addr_mask = log_addrs.log_addr_mask;
        let log_addr = log_addr_from(&log_addrs, log_addr_mask);

        let mut adapter = Adapter {
            fd,
            path: path.to_owned(),
            caps,
            driver,
            name,
            phys_addr,
            log_addr_mask,
            log_addr,
            claimed_for_phys: None,
            active: true,
        };
        if adapter.phys_addr != CEC_PHYS_ADDR_INVALID {
            adapter.ensure_logical_addr();
        }
        Ok(adapter)
    }

    fn can_transmit(&self) -> bool {
        self.caps.capabilities & CEC_CAP_TRANSMIT != 0
    }

    fn can_log_addrs(&self) -> bool {
        self.caps.capabilities & CEC_CAP_LOG_ADDRS != 0 && self.caps.available_log_addrs > 0
    }

    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            path: self.path.clone(),
            driver: self.driver.clone(),
            name: self.name.clone(),
            phys_addr: self.phys_addr,
            log_addr: self.log_addr,
            can_transmit: self.can_transmit(),
        }
    }

    fn is_ready(&self) -> bool {
        self.can_transmit() && self.phys_addr != CEC_PHYS_ADDR_INVALID && self.log_addr.is_some()
    }

    /// Claim a Playback logical address if the adapter has a valid physical
    /// address and supports userspace logical address configuration.
    fn ensure_logical_addr(&mut self) {
        if self.phys_addr == CEC_PHYS_ADDR_INVALID {
            self.claimed_for_phys = None;
            self.log_addr_mask = 0;
            self.log_addr = None;
            return;
        }
        let current = ioctl_get_log_addrs(self.fd.as_raw_fd()).unwrap_or_default();
        if !self.can_log_addrs() {
            self.log_addr_mask = current.log_addr_mask;
            self.log_addr = log_addr_from(&current, current.log_addr_mask);
            self.claimed_for_phys = Some(self.phys_addr);
            return;
        }
        if already_chanoma_playback(&current) {
            self.log_addr_mask = current.log_addr_mask;
            self.log_addr = log_addr_from(&current, current.log_addr_mask);
            self.claimed_for_phys = Some(self.phys_addr);
            return;
        }
        if self.claimed_for_phys == Some(self.phys_addr) {
            return;
        }
        self.claimed_for_phys = Some(self.phys_addr);
        // The kernel returns EBUSY if num_log_addrs > 0 when setting new
        // logical addresses; clear any previous configuration first.
        if current.num_log_addrs > 0 {
            let mut clear = CecLogAddrs::default();
            // SAFETY: CEC_ADAP_S_LOG_ADDRS reads/writes struct cec_log_addrs.
            let _ = unsafe { libc::ioctl(self.fd.as_raw_fd(), CEC_ADAP_S_LOG_ADDRS as _, &mut clear) };
        }
        let mut req = playback_log_addrs(CEC_OP_CEC_VERSION_2_0);
        // SAFETY: CEC_ADAP_S_LOG_ADDRS reads/writes struct cec_log_addrs.
        let mut rc = unsafe { libc::ioctl(self.fd.as_raw_fd(), CEC_ADAP_S_LOG_ADDRS as _, &mut req) };
        if rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL) {
            req = playback_log_addrs(CEC_OP_CEC_VERSION_1_4);
            // SAFETY: same as above.
            rc = unsafe { libc::ioctl(self.fd.as_raw_fd(), CEC_ADAP_S_LOG_ADDRS as _, &mut req) };
        }
        if rc == 0 {
            self.log_addr_mask = req.log_addr_mask;
            self.log_addr = log_addr_from(&req, req.log_addr_mask);
            log::info!(
                "chanoma: {}: claiming CEC Playback address at {} (mask {:#06x})",
                self.path.display(),
                format_phys_addr(self.phys_addr),
                self.log_addr_mask
            );
        } else {
            let err = std::io::Error::last_os_error();
            log::warn!("chanoma: {}: CEC_ADAP_S_LOG_ADDRS failed: {err}", self.path.display());
            // Keep any already-valid logical address reported by the adapter.
            self.log_addr_mask = current.log_addr_mask;
            self.log_addr = log_addr_from(&current, current.log_addr_mask);
        }
    }

    fn transmit(&self, mut msg: CecMsg) {
        if !self.can_transmit() {
            return;
        }
        // SAFETY: CEC_TRANSMIT reads and updates struct cec_msg.
        let rc = unsafe { libc::ioctl(self.fd.as_raw_fd(), CEC_TRANSMIT as _, &mut msg) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            log::debug!("chanoma: {}: CEC_TRANSMIT {:02x?} failed: {err}", self.path.display(), msg.bytes());
        }
    }

    fn send_one_touch_play(&mut self) -> bool {
        let Some(la) = self.log_addr else { return false };
        if !self.can_transmit() || self.phys_addr == CEC_PHYS_ADDR_INVALID {
            return false;
        }
        self.active = true;
        let frames = one_touch_play_frames(la, self.phys_addr);
        log::info!(
            "chanoma: {}: HDMI-CEC One Touch Play from LA {la} ({})",
            self.path.display(),
            format_phys_addr(self.phys_addr)
        );
        for frame in frames {
            self.transmit(frame);
        }
        true
    }
}

fn ioctl_caps(fd: RawFd) -> std::io::Result<CecCaps> {
    let mut caps = CecCaps::default();
    // SAFETY: CEC_ADAP_G_CAPS fills struct cec_caps.
    if unsafe { libc::ioctl(fd, CEC_ADAP_G_CAPS as _, &mut caps) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(caps)
}

fn ioctl_phys_addr(fd: RawFd) -> std::io::Result<u16> {
    let mut phys: u16 = CEC_PHYS_ADDR_INVALID;
    // SAFETY: CEC_ADAP_G_PHYS_ADDR writes a u16.
    if unsafe { libc::ioctl(fd, CEC_ADAP_G_PHYS_ADDR as _, &mut phys) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(phys)
}

fn ioctl_get_log_addrs(fd: RawFd) -> std::io::Result<CecLogAddrs> {
    let mut addrs = CecLogAddrs::default();
    // SAFETY: CEC_ADAP_G_LOG_ADDRS fills struct cec_log_addrs.
    if unsafe { libc::ioctl(fd, CEC_ADAP_G_LOG_ADDRS as _, &mut addrs) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(addrs)
}

fn fatal_ioctl_err(err: &std::io::Error) -> bool {
    matches!(err.raw_os_error(), Some(libc::ENODEV | libc::EBADF | libc::EIO | libc::ENXIO))
}

// --- Background worker thread ---

struct Worker {
    dir: PathBuf,
    cmds: Arc<Mutex<Vec<Cmd>>>,
    wake: Option<OwnedFd>,
    send: Box<dyn Fn(Event) + Send>,
    inotify: Option<OwnedFd>,
    adapters: Vec<Adapter>,
    pending: HashSet<PathBuf>,
    last_published: Vec<AdapterInfo>,
    wake_gate: WakeGate,
    pending_wake_until: Option<Instant>,
}

impl Worker {
    fn new(dir: PathBuf, cmds: Arc<Mutex<Vec<Cmd>>>, wake: Option<OwnedFd>, send: Box<dyn Fn(Event) + Send>) -> Worker {
        Worker {
            dir,
            cmds,
            wake,
            send,
            inotify: None,
            adapters: Vec::new(),
            pending: HashSet::new(),
            last_published: Vec::new(),
            wake_gate: WakeGate::new(WAKE_COOLDOWN),
            pending_wake_until: None,
        }
    }

    fn watch(&mut self) {
        // SAFETY: inotify_init1 returns a fresh fd owned immediately below.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return;
        }
        // SAFETY: freshly created inotify fd.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let Ok(dir) = CString::new(self.dir.as_os_str().as_encoded_bytes()) else { return };
        let mask = libc::IN_CREATE | libc::IN_ATTRIB | libc::IN_DELETE | libc::IN_MOVED_TO;
        // SAFETY: valid fd and NUL-terminated path.
        if unsafe { libc::inotify_add_watch(fd.as_raw_fd(), dir.as_ptr(), mask) } >= 0 {
            self.inotify = Some(fd);
        }
    }

    fn scan(&mut self, now: Instant) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| is_cec_dev_name(n.as_encoded_bytes())))
            .collect();
        paths.sort_by_key(|p| {
            p.file_name().and_then(|n| n.to_string_lossy().trim_start_matches("cec").parse::<u32>().ok())
        });
        for p in paths {
            self.consider(&p, now);
        }
    }

    fn consider(&mut self, path: &Path, now: Instant) {
        if self.adapters.iter().any(|a| a.path == path) {
            return;
        }
        match Adapter::open(path) {
            Ok(adapter) => {
                self.pending.remove(path);
                log::info!(
                    "chanoma: HDMI-CEC adapter {} ({}, driver {}, phys {})",
                    adapter.path.display(),
                    adapter.name,
                    adapter.driver,
                    format_phys_addr(adapter.phys_addr)
                );
                let idx = self.adapters.len();
                self.adapters.push(adapter);
                // Drain any initial state-change event queued on open.
                if !self.drain_events(idx, now) {
                    self.remove(idx);
                    return;
                }
                self.publish_adapters();
                self.try_pending_wake(now);
            }
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {
                self.pending.remove(path);
            }
            Err(_) => {
                self.pending.insert(path.to_owned());
            }
        }
    }

    fn remove(&mut self, i: usize) {
        let adapter = self.adapters.remove(i);
        log::info!("chanoma: HDMI-CEC adapter {} removed", adapter.path.display());
        self.publish_adapters();
    }

    fn publish_adapters(&mut self) {
        let current: Vec<AdapterInfo> = self.adapters.iter().map(Adapter::info).collect();
        if current != self.last_published {
            self.last_published = current.clone();
            (self.send)(Event::Adapters(current));
        }
    }

    fn handle_wake(&mut self, force: bool, now: Instant) {
        let any_ready = self.adapters.iter().any(Adapter::is_ready);
        if !any_ready {
            // Adapter may still be re-acquiring HPD/EDID after resume or boot.
            self.pending_wake_until = Some(now + PENDING_WAKE_TTL);
            return;
        }
        if force {
            self.wake_gate.force(now);
        } else if !self.wake_gate.allow(now) {
            return;
        }
        self.pending_wake_until = None;
        for a in &mut self.adapters {
            a.send_one_touch_play();
        }
    }

    fn try_pending_wake(&mut self, now: Instant) {
        let Some(until) = self.pending_wake_until else { return };
        if now > until {
            self.pending_wake_until = None;
            return;
        }
        if self.adapters.iter().any(Adapter::is_ready) {
            self.pending_wake_until = None;
            if self.wake_gate.allow(now) {
                for a in &mut self.adapters {
                    a.send_one_touch_play();
                }
            }
        }
    }

    fn commands(&mut self, now: Instant) -> bool {
        if let Some(w) = &self.wake {
            let mut buf = [0u8; 64];
            // SAFETY: draining the wake pipe into a valid buffer.
            while unsafe { libc::read(w.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
        }
        let cmds = std::mem::take(&mut *self.cmds.lock().unwrap_or_else(|e| e.into_inner()));
        for cmd in cmds {
            match cmd {
                Cmd::Wake { force } => self.handle_wake(force, now),
                Cmd::Stop => return false,
            }
        }
        true
    }

    fn inotify_events(&mut self, now: Instant) {
        let Some(fd) = &self.inotify else { return };
        let mut buf = [0u8; 4096];
        let mut seen: Vec<(u32, PathBuf)> = Vec::new();
        loop {
            // SAFETY: reading inotify events into a valid stack buffer.
            let n = unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
            let mut at = 0usize;
            let header = std::mem::size_of::<libc::inotify_event>();
            while at + header <= n as usize {
                // SAFETY: kernel writes whole inotify_event structs; read unaligned.
                let ev: libc::inotify_event = unsafe { std::ptr::read_unaligned(buf[at..].as_ptr().cast()) };
                let end = (at + header + ev.len as usize).min(n as usize);
                let name = &buf[at + header..end];
                let name = name.split(|b| *b == 0).next().unwrap_or_default();
                if is_cec_dev_name(name) {
                    // SAFETY: kernel-provided directory entry bytes.
                    let os = unsafe { OsStr::from_encoded_bytes_unchecked(name) };
                    seen.push((ev.mask, self.dir.join(os)));
                }
                at = end;
            }
        }
        for (mask, path) in seen {
            if mask & libc::IN_DELETE != 0 {
                self.pending.remove(&path);
                if let Some(i) = self.adapters.iter().position(|a| a.path == path) {
                    self.remove(i);
                }
            } else {
                self.consider(&path, now);
            }
        }
    }

    /// Drain queued CEC events (`CEC_DQEVENT`); returns `false` if the device
    /// disappeared.
    fn drain_events(&mut self, i: usize, now: Instant) -> bool {
        let mut changed = false;
        let mut became_ready = false;
        loop {
            let mut ev = CecEvent::default();
            // SAFETY: CEC_DQEVENT fills struct cec_event.
            let rc = unsafe { libc::ioctl(self.adapters[i].fd.as_raw_fd(), CEC_DQEVENT as _, &mut ev) };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                if matches!(err.raw_os_error(), Some(libc::EAGAIN)) {
                    break;
                }
                if matches!(err.raw_os_error(), Some(libc::EINTR)) {
                    continue;
                }
                if fatal_ioctl_err(&err) {
                    return false;
                }
                break;
            }
            match ev.event {
                CEC_EVENT_STATE_CHANGE => {
                    // SAFETY: `ev.event == CEC_EVENT_STATE_CHANGE` selects `state_change`.
                    let sc = unsafe { ev.payload.state_change };
                    let a = &mut self.adapters[i];
                    let was_ready = a.is_ready();
                    let prev = (a.phys_addr, a.log_addr_mask, a.log_addr);
                    if sc.phys_addr != a.phys_addr {
                        a.claimed_for_phys = None;
                    }
                    a.phys_addr = sc.phys_addr;
                    a.log_addr_mask = sc.log_addr_mask;
                    if sc.phys_addr == CEC_PHYS_ADDR_INVALID {
                        a.log_addr = None;
                        a.active = false;
                    } else if sc.log_addr_mask == 0 {
                        a.log_addr = None;
                        a.ensure_logical_addr();
                    } else {
                        let addrs = ioctl_get_log_addrs(a.fd.as_raw_fd()).unwrap_or_default();
                        a.log_addr = log_addr_from(&addrs, sc.log_addr_mask);
                        if !already_chanoma_playback(&addrs) && a.can_log_addrs() {
                            a.ensure_logical_addr();
                        }
                    }
                    changed |= prev != (a.phys_addr, a.log_addr_mask, a.log_addr);
                    became_ready |= !was_ready && a.is_ready();
                }
                CEC_EVENT_LOST_MSGS => {
                    // SAFETY: `ev.event == CEC_EVENT_LOST_MSGS` selects `lost_msgs`.
                    let lost = unsafe { ev.payload.lost_msgs };
                    log::debug!("chanoma: {}: lost {lost} CEC messages", self.adapters[i].path.display());
                }
                _ => {}
            }
        }
        if changed {
            self.publish_adapters();
        }
        if became_ready {
            self.try_pending_wake(now);
        }
        true
    }

    /// Drain received CEC messages (`CEC_RECEIVE`); returns `false` if the
    /// device disappeared.
    fn drain_messages(&mut self, i: usize) -> bool {
        loop {
            let mut msg = CecMsg::default();
            // SAFETY: CEC_RECEIVE fills struct cec_msg.
            let rc = unsafe { libc::ioctl(self.adapters[i].fd.as_raw_fd(), CEC_RECEIVE as _, &mut msg) };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                if matches!(err.raw_os_error(), Some(libc::EAGAIN)) {
                    return true;
                }
                if matches!(err.raw_os_error(), Some(libc::EINTR)) {
                    continue;
                }
                return !fatal_ioctl_err(&err);
            }
            if msg.is_tx_result() {
                if msg.tx_status & CEC_TX_STATUS_OK == 0 {
                    log::debug!(
                        "chanoma: {}: CEC tx seq {} status {:#04x}",
                        self.adapters[i].path.display(),
                        msg.sequence,
                        msg.tx_status
                    );
                }
                continue;
            }
            if msg.rx_status & CEC_RX_STATUS_OK == 0 || msg.len < 2 {
                continue;
            }
            let a = &mut self.adapters[i];
            let Some(la) = a.log_addr else { continue };
            let phys = a.phys_addr;
            let outcome = handle_incoming_message(&msg, la, phys, &mut a.active);
            if let Some(reply) = outcome.reply {
                a.transmit(reply);
            }
            if let Some(input) = outcome.input {
                (self.send)(Event::Input(input));
            }
        }
    }

    fn run(mut self) {
        self.watch();
        self.scan(Instant::now());
        let mut retry_at = Instant::now() + RETRY_EVERY;
        loop {
            let now = Instant::now();
            let timeout = if !self.pending.is_empty() || self.inotify.is_none() {
                retry_at.saturating_duration_since(now).as_millis().min(i32::MAX as u128) as i32
            } else {
                -1
            };
            let mut fds: Vec<libc::pollfd> = Vec::with_capacity(self.adapters.len() + 2);
            let fd_of = |fd: &Option<OwnedFd>| fd.as_ref().map_or(-1, AsRawFd::as_raw_fd);
            fds.push(libc::pollfd { fd: fd_of(&self.wake), events: libc::POLLIN, revents: 0 });
            fds.push(libc::pollfd { fd: fd_of(&self.inotify), events: libc::POLLIN, revents: 0 });
            for a in &self.adapters {
                fds.push(libc::pollfd { fd: a.fd.as_raw_fd(), events: libc::POLLIN | libc::POLLPRI, revents: 0 });
            }
            // SAFETY: every fd in `fds` stays valid across poll().
            let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
            let now = Instant::now();
            if n > 0 {
                if fds[0].revents != 0 && !self.commands(now) {
                    return;
                }
                for (i, pfd) in fds[2..].iter().enumerate().rev() {
                    let pri = pfd.revents & libc::POLLPRI != 0;
                    let readable = pfd.revents & libc::POLLIN != 0;
                    let broken = pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0;
                    let mut alive = true;
                    if pri {
                        alive &= self.drain_events(i, now);
                    }
                    if alive && readable {
                        alive &= self.drain_messages(i);
                    }
                    if !alive || (broken && !pri && !readable) {
                        self.remove(i);
                    }
                }
                if fds[1].revents != 0 {
                    self.inotify_events(now);
                }
            } else if n < 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                std::thread::sleep(Duration::from_millis(50));
            }
            if now >= retry_at {
                if self.inotify.is_none() {
                    self.scan(now);
                } else {
                    for p in self.pending.clone() {
                        self.consider(&p, now);
                    }
                }
                retry_at = now + RETRY_EVERY;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::mem::{offset_of, size_of};

    use super::*;

    #[test]
    fn requests_have_the_kernels_numbers() {
        // Struct sizes and field offsets from <linux/cec.h> (Linux 7.3).
        assert_eq!(size_of::<CecCaps>(), 76);
        assert_eq!(offset_of!(CecCaps, driver), 0);
        assert_eq!(offset_of!(CecCaps, name), 32);
        assert_eq!(offset_of!(CecCaps, available_log_addrs), 64);
        assert_eq!(offset_of!(CecCaps, capabilities), 68);
        assert_eq!(offset_of!(CecCaps, version), 72);

        assert_eq!(size_of::<CecLogAddrs>(), 92);
        assert_eq!(offset_of!(CecLogAddrs, log_addr), 0);
        assert_eq!(offset_of!(CecLogAddrs, log_addr_mask), 4);
        assert_eq!(offset_of!(CecLogAddrs, cec_version), 6);
        assert_eq!(offset_of!(CecLogAddrs, num_log_addrs), 7);
        assert_eq!(offset_of!(CecLogAddrs, vendor_id), 8);
        assert_eq!(offset_of!(CecLogAddrs, flags), 12);
        assert_eq!(offset_of!(CecLogAddrs, osd_name), 16);
        assert_eq!(offset_of!(CecLogAddrs, primary_device_type), 31);
        assert_eq!(offset_of!(CecLogAddrs, log_addr_type), 35);
        assert_eq!(offset_of!(CecLogAddrs, all_device_types), 39);
        assert_eq!(offset_of!(CecLogAddrs, features), 43);

        assert_eq!(size_of::<CecMsg>(), 56);
        assert_eq!(offset_of!(CecMsg, tx_ts), 0);
        assert_eq!(offset_of!(CecMsg, rx_ts), 8);
        assert_eq!(offset_of!(CecMsg, len), 16);
        assert_eq!(offset_of!(CecMsg, timeout), 20);
        assert_eq!(offset_of!(CecMsg, sequence), 24);
        assert_eq!(offset_of!(CecMsg, flags), 28);
        assert_eq!(offset_of!(CecMsg, msg), 32);
        assert_eq!(offset_of!(CecMsg, reply), 48);
        assert_eq!(offset_of!(CecMsg, rx_status), 49);
        assert_eq!(offset_of!(CecMsg, tx_status), 50);
        assert_eq!(offset_of!(CecMsg, tx_arb_lost_cnt), 51);
        assert_eq!(offset_of!(CecMsg, tx_nack_cnt), 52);
        assert_eq!(offset_of!(CecMsg, tx_low_drive_cnt), 53);
        assert_eq!(offset_of!(CecMsg, tx_error_cnt), 54);

        assert_eq!(size_of::<CecEventStateChange>(), 6);
        assert_eq!(size_of::<CecEvent>(), 80);
        assert_eq!(offset_of!(CecEvent, ts), 0);
        assert_eq!(offset_of!(CecEvent, event), 8);
        assert_eq!(offset_of!(CecEvent, flags), 12);
        assert_eq!(offset_of!(CecEvent, payload), 16);

        // Exact ioctl request numbers from <linux/cec.h>.
        assert_eq!(CEC_ADAP_G_CAPS, 0xc04c_6100);
        assert_eq!(CEC_ADAP_G_PHYS_ADDR, 0x8002_6101);
        assert_eq!(CEC_ADAP_S_PHYS_ADDR, 0x4002_6102);
        assert_eq!(CEC_ADAP_G_LOG_ADDRS, 0x805c_6103);
        assert_eq!(CEC_ADAP_S_LOG_ADDRS, 0xc05c_6104);
        assert_eq!(CEC_TRANSMIT, 0xc038_6105);
        assert_eq!(CEC_RECEIVE, 0xc038_6106);
        assert_eq!(CEC_DQEVENT, 0xc050_6107);
        assert_eq!(CEC_G_MODE, 0x8004_6108);
        assert_eq!(CEC_S_MODE, 0x4004_6109);
    }

    #[test]
    fn one_touch_play_frames_match_hdmi_cec_spec() {
        let [ivo, active] = one_touch_play_frames(CEC_LOG_ADDR_PLAYBACK_1, 0x2100);
        // Playback 1 (0x4) -> TV (0x0): <Image View On> (0x04).
        assert_eq!(ivo.bytes(), &[0x40, 0x04]);
        // Playback 1 (0x4) -> Broadcast (0xF): <Active Source> (0x82, 0x21, 0x00).
        assert_eq!(active.bytes(), &[0x4f, 0x82, 0x21, 0x00]);

        let [ivo2, active2] = one_touch_play_frames(CEC_LOG_ADDR_PLAYBACK_2, 0x1000);
        assert_eq!(ivo2.bytes(), &[0x80, 0x04]);
        assert_eq!(active2.bytes(), &[0x8f, 0x82, 0x10, 0x00]);
    }

    #[test]
    fn passive_responders_answer_bus_queries() {
        let la = CEC_LOG_ADDR_PLAYBACK_1; // 0x4
        let phys = 0x1200;
        let mut active = true;

        // <Request Active Source> (broadcast) while active -> <Active Source>.
        let req_active = CecMsg::from_bytes(CEC_LOG_ADDR_TV, CEC_LOG_ADDR_BROADCAST, &[CEC_MSG_REQUEST_ACTIVE_SOURCE]);
        let out = handle_incoming_message(&req_active, la, phys, &mut active);
        assert_eq!(out.reply.unwrap().bytes(), &[0x4f, 0x82, 0x12, 0x00]);
        assert!(out.input.is_none());

        // Another device broadcasts <Active Source> -> we become inactive and
        // stop replying to <Request Active Source>.
        let other_active = CecMsg::from_bytes(CEC_LOG_ADDR_PLAYBACK_2, CEC_LOG_ADDR_BROADCAST, &[0x82, 0x30, 0x00]);
        let out = handle_incoming_message(&other_active, la, phys, &mut active);
        assert!(!active);
        assert!(out.reply.is_none());
        let out = handle_incoming_message(&req_active, la, phys, &mut active);
        assert!(out.reply.is_none(), "inactive source must not steal Active Source");

        // <Set Stream Path> pointing to our physical address makes us active
        // again and announces <Active Source>.
        let stream_path = CecMsg::from_bytes(CEC_LOG_ADDR_TV, CEC_LOG_ADDR_BROADCAST, &[0x86, 0x12, 0x00]);
        let out = handle_incoming_message(&stream_path, la, phys, &mut active);
        assert!(active);
        assert_eq!(out.reply.unwrap().bytes(), &[0x4f, 0x82, 0x12, 0x00]);

        // <Give Device Power Status> (0x8F) -> <Report Power Status: On> (0x90, 0x00).
        let give_pwr = CecMsg::from_bytes(CEC_LOG_ADDR_TV, la, &[CEC_MSG_GIVE_DEVICE_POWER_STATUS]);
        let out = handle_incoming_message(&give_pwr, la, phys, &mut active);
        assert_eq!(out.reply.unwrap().bytes(), &[0x40, 0x90, 0x00]);

        // <Give Physical Address> (0x83) -> broadcast <Report Physical Address> (0x84, phys_hi, phys_lo, 0x04).
        let give_phys = CecMsg::from_bytes(CEC_LOG_ADDR_TV, la, &[CEC_MSG_GIVE_PHYSICAL_ADDR]);
        let out = handle_incoming_message(&give_phys, la, phys, &mut active);
        assert_eq!(out.reply.unwrap().bytes(), &[0x4f, 0x84, 0x12, 0x00, 0x04]);

        // <Give OSD Name> (0x46) -> <Set OSD Name: "Chanoma"> (0x47, ...).
        let give_osd = CecMsg::from_bytes(CEC_LOG_ADDR_TV, la, &[CEC_MSG_GIVE_OSD_NAME]);
        let out = handle_incoming_message(&give_osd, la, phys, &mut active);
        assert_eq!(out.reply.unwrap().bytes(), &[0x40, 0x47, b'C', b'h', b'a', b'n', b'o', b'm', b'a']);

        // <Menu Request: Query> -> <Menu Status: Activated>.
        let menu_q = CecMsg::from_bytes(CEC_LOG_ADDR_TV, la, &[CEC_MSG_MENU_REQUEST, CEC_OP_MENU_REQUEST_QUERY]);
        let out = handle_incoming_message(&menu_q, la, phys, &mut active);
        assert_eq!(out.reply.unwrap().bytes(), &[0x40, 0x8e, 0x00]);

        // Queries directed to another logical address are ignored.
        let other_give_osd = CecMsg::from_bytes(CEC_LOG_ADDR_TV, CEC_LOG_ADDR_PLAYBACK_2, &[CEC_MSG_GIVE_OSD_NAME]);
        assert!(handle_incoming_message(&other_give_osd, la, phys, &mut active).reply.is_none());

        // <Standby> marks us inactive.
        let standby = CecMsg::from_bytes(CEC_LOG_ADDR_TV, CEC_LOG_ADDR_BROADCAST, &[CEC_MSG_STANDBY]);
        handle_incoming_message(&standby, la, phys, &mut active);
        assert!(!active);
    }

    #[test]
    fn tv_remote_keys_map_to_chanoma_inputs() {
        let la = CEC_LOG_ADDR_PLAYBACK_1;
        let mut active = true;
        let cases: &[(u8, Input)] = &[
            (CEC_OP_UI_CMD_UP, Input::Dir(Dir::Up)),
            (CEC_OP_UI_CMD_DOWN, Input::Dir(Dir::Down)),
            (CEC_OP_UI_CMD_LEFT, Input::Dir(Dir::Left)),
            (CEC_OP_UI_CMD_RIGHT, Input::Dir(Dir::Right)),
            (CEC_OP_UI_CMD_SELECT, Input::Ok),
            (CEC_OP_UI_CMD_ENTER, Input::Ok),
            (CEC_OP_UI_CMD_BACK, Input::Back),
            (CEC_OP_UI_CMD_STOP, Input::Back),
            (CEC_OP_UI_CMD_DEVICE_ROOT_MENU, Input::Home),
            (CEC_OP_UI_CMD_CONTENTS_MENU, Input::Home),
            (CEC_OP_UI_CMD_MEDIA_TOP_MENU, Input::Home),
            (CEC_OP_UI_CMD_PLAY, Input::Space),
            (CEC_OP_UI_CMD_PAUSE, Input::Space),
            (CEC_OP_UI_CMD_PLAY_FUNCTION, Input::Space),
            (CEC_OP_UI_CMD_PAUSE_PLAY_FUNCTION, Input::Space),
            (CEC_OP_UI_CMD_PAGE_UP, Input::Prev),
            (CEC_OP_UI_CMD_PAGE_DOWN, Input::Next),
            (CEC_OP_UI_CMD_CLEAR, Input::Erase),
        ];
        for &(code, want) in cases {
            assert_eq!(map_remote_key(code), Some(want), "ui_cmd {code:#04x}");
            let msg = CecMsg::from_bytes(CEC_LOG_ADDR_TV, la, &[CEC_MSG_USER_CONTROL_PRESSED, code]);
            let out = handle_incoming_message(&msg, la, 0x1000, &mut active);
            assert_eq!(out.input, Some(want));
            assert!(out.reply.is_none());
        }
        for d in 0u8..=9 {
            assert_eq!(map_remote_key(CEC_OP_UI_CMD_NUMBER_0_OR_NUMBER_10 + d), Some(Input::Digit(d)));
        }
        assert_eq!(map_remote_key(0x76), None);
        // Remote press addressed to another device is ignored.
        let other = CecMsg::from_bytes(CEC_LOG_ADDR_TV, CEC_LOG_ADDR_PLAYBACK_2, &[0x44, CEC_OP_UI_CMD_SELECT]);
        assert_eq!(handle_incoming_message(&other, la, 0x1000, &mut active).input, None);
    }

    #[test]
    fn wake_gate_debounces_bursts_and_allows_force() {
        let mut gate = WakeGate::new(WAKE_COOLDOWN);
        let t0 = Instant::now();
        assert!(gate.allow(t0), "first wake allowed");
        assert!(!gate.allow(t0 + Duration::from_secs(1)), "debounced inside cooldown");
        assert!(!gate.allow(t0 + Duration::from_millis(4999)));
        assert!(gate.allow(t0 + WAKE_COOLDOWN), "allowed once cooldown expires");
        assert!(!gate.allow(t0 + WAKE_COOLDOWN + Duration::from_secs(2)));
        // Manual wake resets the cooldown window.
        gate.force(t0 + WAKE_COOLDOWN + Duration::from_secs(2));
        assert!(!gate.allow(t0 + WAKE_COOLDOWN + Duration::from_secs(6)));
        assert!(gate.allow(t0 + WAKE_COOLDOWN + Duration::from_secs(7)));
    }

    #[test]
    fn playback_log_addrs_configures_chanoma_as_playback_device() {
        let a20 = playback_log_addrs(CEC_OP_CEC_VERSION_2_0);
        assert_eq!(a20.cec_version, CEC_OP_CEC_VERSION_2_0);
        assert_eq!(a20.num_log_addrs, 1);
        assert_eq!(a20.vendor_id, CEC_VENDOR_ID_NONE);
        assert_eq!(a20.flags & CEC_LOG_ADDRS_FL_ALLOW_UNREG_FALLBACK, CEC_LOG_ADDRS_FL_ALLOW_UNREG_FALLBACK);
        assert_eq!(a20.flags & CEC_LOG_ADDRS_FL_ALLOW_RC_PASSTHRU, 0, "must not duplicate remote keys via rc-core");
        assert_eq!(cstr_field(&a20.osd_name), OSD_NAME);
        assert_eq!(a20.osd_name[14], 0);
        assert_eq!(a20.primary_device_type[0], CEC_OP_PRIM_DEVTYPE_PLAYBACK);
        assert_eq!(a20.log_addr_type[0], CEC_LOG_ADDR_TYPE_PLAYBACK);
        assert_eq!(a20.all_device_types[0], CEC_OP_ALL_DEVTYPE_PLAYBACK);
        assert_eq!(a20.features[0][0], CEC_OP_FEAT_RC_SRC_HAS_DEV_ROOT_MENU | CEC_OP_FEAT_RC_SRC_HAS_CONTENTS_MENU);

        let a14 = playback_log_addrs(CEC_OP_CEC_VERSION_1_4);
        assert_eq!(a14.cec_version, CEC_OP_CEC_VERSION_1_4);
        assert_eq!(a14.all_device_types[0], 0);
    }

    #[test]
    fn cec_device_names_and_physical_addresses_format_cleanly() {
        assert!(is_cec_dev_name(b"cec0"));
        assert!(is_cec_dev_name(b"cec12"));
        assert!(!is_cec_dev_name(b"cec"));
        assert!(!is_cec_dev_name(b"ceca"));
        assert!(!is_cec_dev_name(b"cec0a"));
        assert!(!is_cec_dev_name(b"event0"));
        assert_eq!(format_phys_addr(0x1000), "1.0.0.0");
        assert_eq!(format_phys_addr(0x2345), "2.3.4.5");
    }

    #[test]
    fn worker_starts_and_stops_cleanly_on_empty_dir() {
        let dir = std::env::temp_dir().join(format!("chanoma-cec-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cec = Cec::start(dir.clone(), |_| {});
        cec.wake_tv();
        cec.wake_tv_now();
        drop(cec);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

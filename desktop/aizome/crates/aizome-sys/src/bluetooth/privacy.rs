//! LE privacy: whether this computer uses a changing (resolvable private)
//! address over Bluetooth LE, and gives each device it pairs with the key
//! that recognises it by that address (its identity resolving key). BlueZ
//! hands the key over only with privacy on (main.conf's
//! `General.Privacy`). Xbox Series controllers need it: without it they
//! pair, connect, send nothing, and after a few minutes drop the link and
//! forget the key.
//!
//! The cost falls on devices paired while it was off. They never got the
//! key, and one that only answers the computer it knows may not recognise
//! the changing address: it stops reconnecting until it's forgotten and
//! paired again. So Aizome chooses for each computer, each time bluetoothd
//! starts (`aizome-bluetooth prepare`, as root, just before it; see
//! [`decide`]): what main.conf sets, if it sets it; else what the person
//! chose in Settings › Bluetooth ([`CHOICE`]); else on, unless a device
//! paired over LE may not have the key. [`PAIRINGS`] keeps which pairings
//! have it from one start to the next. bluetoothd reads [`CONFIG`]
//! (main.conf with that in it) in main.conf's place, and [`RUNNING`] keeps
//! what it started with.
//!
//! BlueZ reads main.conf only when it starts, and NixOS doesn't restart it
//! on a switch (that would drop Bluetooth keyboards and mice). [`Status`]
//! tells Settings whether a restart would change anything, which Settings
//! offers and does only when the person says so ([`change`]).

use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::service::{Task, Wake};

/// The person's choice: `on` or `off`, absent for automatic. Root's.
pub const CHOICE: &str = "/var/lib/aizome/bluetooth-privacy";
/// Which LE pairings have this computer's key ([`Pairings`]). Root's
/// alone: it names devices.
pub const PAIRINGS: &str = "/var/lib/aizome/bluetooth-pairings.toml";
/// What bluetoothd started with ([`Running`]).
pub const RUNNING: &str = "/run/aizome-bluetooth/state.toml";
/// The main.conf bluetoothd reads, root's alone, as the system's may be.
pub const CONFIG: &str = "/run/aizome-bluetooth/main.conf";
/// The system's main.conf.
pub const MAIN_CONF: &str = "/etc/bluetooth/main.conf";
/// BlueZ's pairings and keys, by adapter.
pub const STORAGE: &str = "/var/lib/bluetooth";
/// There when Aizome chooses for bluetoothd (its NixOS module).
pub const MANAGED: &str = "/etc/aizome/bluetooth-privacy.toml";
/// The helper that changes it, run as root.
pub const HELPER: &str = "aizome-bluetooth";

/// What main.conf gets for on: BlueZ's device privacy mode, which still
/// accepts a device's identity address after it has handed over its key.
const ON: &str = "device";

/// What the person chose.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Choice {
    /// Nothing: [`decide`] chooses for the computer.
    #[default]
    Automatic,
    On,
    Off,
}

impl Choice {
    pub fn word(self) -> &'static str {
        match self {
            Choice::Automatic => "automatic",
            Choice::On => "on",
            Choice::Off => "off",
        }
    }

    pub fn parse(s: &str) -> Option<Choice> {
        [Choice::Automatic, Choice::On, Choice::Off].into_iter().find(|c| c.word() == s.trim())
    }

    /// The choice in `path` ([`CHOICE`]); automatic if there's none.
    pub fn read_from(path: &Path) -> Choice {
        std::fs::read_to_string(path).ok().and_then(|s| Choice::parse(&s)).unwrap_or_default()
    }
}

/// Why it's on or off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Why {
    /// main.conf sets it: the system configuration
    /// (`hardware.bluetooth.settings.General.Privacy`).
    System,
    /// The person chose it.
    Chosen,
    /// Automatic: nothing is paired over LE.
    NoPairings,
    /// Automatic: every device paired over LE has the key.
    AllHaveKey,
    /// Automatic: a device paired over LE may not have the key.
    EarlierPairings,
    /// `prepare` couldn't read main.conf, so bluetoothd read it as it is:
    /// privacy is whatever it says.
    Unprepared,
}

/// What bluetoothd started with, as `prepare` wrote it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Running {
    /// Whether privacy is on (not known, and false, when unprepared).
    pub privacy: bool,
    pub why: Why,
    pub choice: Choice,
    /// The file main.conf led to then: another now means the system
    /// changed since (an update).
    pub main_conf: String,
    /// Content hash of main.conf when bluetoothd started, so in-place edits
    /// are detected even when the canonical path didn't change. For an
    /// unprepared start, there only when `prepare` read and understood
    /// main.conf and what failed was a write ([`Running::main_conf_unread`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_conf_hash: Option<String>,
    /// Systemd `INVOCATION_ID` for this bluetooth.service start, so `finish`
    /// only credits bonds made during the exact managed invocation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invocation_id: Option<String>,
    /// Uppercase Bluetooth addresses of LE pairings that lacked this
    /// computer's IRK when bluetoothd started (`None` when the scan failed
    /// or `prepare` could not run; `Some([])` only when a complete scan found
    /// none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unkeyed_devices: Option<Vec<String>>,
    /// Uppercase Bluetooth addresses of adapters holding unkeyed LE pairings
    /// when bluetoothd started (`None` when the scan failed or `prepare` could
    /// not run), so Settings does not mistake an unplugged adapter for a
    /// forgotten device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unkeyed_adapters: Option<Vec<String>>,
    /// Uppercase Bluetooth addresses of every paired device (`info` file)
    /// present in BlueZ storage when bluetoothd started (`None` when the scan
    /// failed or `prepare` could not run), so Settings can detect devices
    /// paired since startup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_devices: Option<Vec<String>>,
}

impl Running {
    pub fn read_from(path: &Path) -> Option<Running> {
        Running::parse(&std::fs::read_to_string(path).ok()?)
    }

    pub fn parse(text: &str) -> Option<Running> {
        toml::from_str(text).ok()
    }

    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    /// Whether bluetoothd read the system's main.conf because `prepare`
    /// couldn't read or understand it (not because a write failed): once
    /// it can, a restart prepares it.
    pub fn main_conf_unread(&self) -> bool {
        self.why == Why::Unprepared && self.main_conf_hash.is_none()
    }
}

/// Which LE pairings have this computer's key, kept from one start of
/// bluetoothd to the next ([`PAIRINGS`]). A pairing is named by its
/// adapter's folder, its device's, a fingerprint of its 16-byte LE keys,
/// and (when credited) the adapter's local IRK fingerprint.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Pairings {
    /// What bluetoothd started with during an active managed invocation
    /// (`Some` only until `finish` seals the run on stop). Never trusted by
    /// `prepare` directly; only `finish` with a matching `invocation_id`
    /// credits newly discovered bonds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub privacy: Option<bool>,
    /// Systemd `INVOCATION_ID` of the managed `bluetooth.service` run that
    /// wrote this unsealed record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invocation_id: Option<String>,
    #[serde(default)]
    pub keyed: BTreeSet<String>,
    #[serde(default)]
    pub unkeyed: BTreeSet<String>,
}

impl Pairings {
    pub fn read_from(path: &Path) -> Option<Pairings> {
        toml::from_str(&std::fs::read_to_string(path).ok()?).ok()
    }

    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    /// The run this record was written for, when it started with privacy
    /// on and `finish` never sealed it: bluetoothd's stop never came (the
    /// power went, say). See [`recover`].
    pub fn unfinished_run(&self) -> Option<&str> {
        if self.privacy == Some(true) { self.invocation_id.as_deref() } else { None }
    }
}

/// Systemd's unique invocation ID for the current service execution, if set.
pub fn current_invocation_id() -> Option<String> {
    std::env::var("INVOCATION_ID").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// FNV-1a 64-bit hash encoded as 16 lowercase hex digits.
pub fn content_hash(text: &str) -> String {
    bytes_hash(text.as_bytes())
}

fn bytes_hash(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Maximum size of a BlueZ `info` or `identity` file read by the pre-start scan.
const MAX_BLUEZ_FILE_BYTES: u64 = 1024 * 1024;

/// Read a regular file without following symlinks or blocking on FIFOs/devices.
/// Returns `Ok(None)` when the path does not exist, and `Err` for symlinks,
/// special files, oversized files, or I/O errors.
fn read_regular_file(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let file = match std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if !meta.file_type().is_file() {
        return Err(std::io::Error::other(format!("{}: not a regular file", path.display())));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BLUEZ_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BLUEZ_FILE_BYTES {
        return Err(std::io::Error::other(format!("{}: file too large", path.display())));
    }
    Ok(Some(bytes))
}

/// Unescape a GLib `GKeyFile` string value (`\s`, `\n`, `\t`, `\r`, `\\`).
fn unescape_glib_string(raw: &str) -> Result<String, String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => return Err(format!("invalid escape \\{other}")),
            None => return Err("trailing backslash".into()),
        }
    }
    Ok(out)
}

/// Split a GLib key-file `key = value` line: trims spaces/tabs around `key`
/// and leading spaces/tabs on `value`, preserving trailing whitespace in `value`
/// just as GLib's `g_key_file_parse_key_value_pair` does.
fn split_kv(line: &str) -> Option<(&str, &str)> {
    let (k, v) = line.split_once('=')?;
    let k = k.trim_matches([' ', '\t']);
    if k.is_empty() || k.bytes().any(|b| b < 0x20 || b == b'[' || b == b']' || b == b'=') {
        return None;
    }
    let v = v.trim_start_matches([' ', '\t']);
    Some((k, v))
}

/// The key of a `key = value` line, as BlueZ's key files have them.
fn key(line: &str) -> Option<&str> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
        return None;
    }
    split_kv(trimmed).map(|(k, _)| k)
}

/// The system's main.conf, for `prepare`: none there is empty (BlueZ's
/// defaults). One that can't be read, or isn't UTF-8, is an error, so that
/// bluetoothd reads it itself rather than a copy that lost what it says.
pub fn read_main_conf(path: &Path) -> Result<String, String> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Parse `main.conf` with GLib `GKeyFile` semantics and return what
/// `[General].Privacy` sets, if anything. Trailing spaces in values are
/// preserved so BlueZ's exact `strcmp` is matched; malformed key-file syntax
/// returns `Err` so `prepare` leaves `main.conf` to bluetoothd.
pub fn parse_system_privacy(main_conf: &str) -> Result<Option<bool>, String> {
    let mut group: Option<&str> = None;
    let mut group_count: usize = 0;
    let mut found = None;
    for (lineno, line) in main_conf.lines().enumerate() {
        let trimmed_start = line.trim_start_matches([' ', '\t']);
        if trimmed_start.is_empty() || trimmed_start.starts_with('#') {
            continue;
        }
        if trimmed_start.starts_with('[') {
            let trimmed = trimmed_start.trim_end_matches([' ', '\t']);
            let Some(name) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
                return Err(format!("line {}: malformed group header", lineno + 1));
            };
            if name.is_empty() || name.bytes().any(|b| b < 0x20 || b == b'[' || b == b']') {
                return Err(format!("line {}: invalid group name", lineno + 1));
            }
            group = Some(name);
            group_count += 1;
            continue;
        }
        if group.is_none() {
            return Err(format!("line {}: key-value pair before any group", lineno + 1));
        }
        let Some((k, raw_v)) = split_kv(trimmed_start) else {
            return Err(format!("line {}: invalid key-value pair", lineno + 1));
        };
        // GLib's GKeyFile rejects a non-UTF-8 `Encoding=` in the first group
        // with G_KEY_FILE_ERROR_UNKNOWN_ENCODING, causing BlueZ to discard the
        // whole configuration file.
        if group_count == 1 && k == "Encoding" && raw_v != "UTF-8" {
            return Err(format!("line {}: unsupported key-file encoding", lineno + 1));
        }
        if group == Some("General") && k == "Privacy" {
            let value = unescape_glib_string(raw_v).map_err(|e| format!("line {}: {e}", lineno + 1))?;
            found = Some(matches!(value.as_str(), "on" | "network" | "device" | "limited-network" | "limited-device"));
        }
    }
    Ok(found)
}

/// What main.conf's `[General]` sets `Privacy` to, if it does: on for any
/// of BlueZ's modes but off (BlueZ takes what it doesn't know as off).
pub fn system_privacy(main_conf: &str) -> Option<bool> {
    parse_system_privacy(main_conf).ok().flatten()
}

/// main.conf with `Privacy` set in its `[General]`.
pub fn render(main_conf: &str, privacy: bool) -> String {
    let setting = format!("Privacy={}\n", if privacy { ON } else { "off" });
    let mut out = String::with_capacity(main_conf.len() + setting.len());
    let mut general = false;
    let mut placed = false;
    for line in main_conf.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            general = t == "[General]";
            out.push_str(line);
            out.push('\n');
            if general && !placed {
                out.push_str(&setting);
                placed = true;
            }
        } else if !(general && key(line) == Some("Privacy")) {
            out.push_str(line);
            out.push('\n');
        }
    }
    if placed { out } else { format!("[General]\n{setting}\n{out}") }
}

/// A Bluetooth address, as BlueZ names a device's folder.
fn address(name: &str) -> bool {
    name.len() == 17
        && name.split(':').count() == 6
        && name.split(':').all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// An adapter's folder: its address, with `static-` before a random
/// static one's.
fn adapter_folder(name: &str) -> bool {
    address(name.strip_prefix("static-").unwrap_or(name))
}

/// The adapters' folders in `storage`; an error (or a symlinked/unexpected
/// adapter-shaped entry) is `Err`.
fn adapters(storage: &Path) -> std::io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(storage) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !adapter_folder(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(std::io::Error::other(format!("{}: unexpected adapter entry", path.display())));
        }
        dirs.push(path);
    }
    Ok(dirs)
}

/// Decode a 16-byte (32-hex-char) BlueZ key (LTK or IRK).
fn decode_key16(s: &str) -> Option<[u8; 16]> {
    if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = [0u8; 16];
    for (i, &[hi, lo]) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let hi = (hi as char).to_digit(16)? as u8;
        let lo = (lo as char).to_digit(16)? as u8;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

/// FNV-1a fingerprint of `storage/<adapter>/identity`'s valid 16-byte non-zero
/// `IdentityResolvingKey`, or `None` if missing, unreadable, malformed, or all
/// zeros. Tying credited bonds to this fingerprint ensures replacing the
/// adapter's IRK invalidates previous credit.
pub fn adapter_irk_fingerprint(storage: &Path, adapter: &str) -> Option<u64> {
    let path = storage.join(adapter).join("identity");
    let bytes = read_regular_file(&path).ok()??;
    let text = std::str::from_utf8(&bytes).ok()?;
    let mut general = false;
    let mut irk: Option<[u8; 16]> = None;
    for line in text.lines() {
        let trimmed = line.trim_start_matches([' ', '\t']);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') {
            general = trimmed.trim_end_matches([' ', '\t']) == "[General]";
        } else if general && let Some(("IdentityResolvingKey", raw_v)) = split_kv(trimmed) {
            irk = unescape_glib_string(raw_v).ok().and_then(|v| decode_key16(&v));
        }
    }
    let key = irk.filter(|k| k.iter().any(|&b| b != 0))?;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    Some(hash)
}

/// Canonical FNV-1a fingerprint over decoded 16-byte LE keys in fixed role
/// order (`[LongTermKey]` then peripheral key, matching BlueZ's precedence
/// where `[PeripheralLongTermKey]` wins over legacy `[SlaveLongTermKey]`),
/// independent of case, whitespace, or group order.
/// Returns `Ok(None)` when the device has no LE key group, and `Err` if an LE
/// key group is present without a valid 16-byte hex `Key` value.
fn fingerprint(info: &str) -> std::io::Result<Option<u64>> {
    #[derive(Clone, Copy)]
    enum Role {
        Ltk,
        Pltk,
        LegacyPltk,
    }
    let mut current: Option<Role> = None;
    let mut saw_ltk = false;
    let mut saw_pltk = false;
    let mut saw_legacy_pltk = false;
    let mut ltk: Option<[u8; 16]> = None;
    let mut pltk: Option<[u8; 16]> = None;
    let mut legacy_pltk: Option<[u8; 16]> = None;
    for line in info.lines() {
        let trimmed = line.trim_start_matches([' ', '\t']);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') {
            let group = trimmed.trim_end_matches([' ', '\t']);
            current = match group {
                "[LongTermKey]" => {
                    saw_ltk = true;
                    Some(Role::Ltk)
                }
                "[PeripheralLongTermKey]" => {
                    saw_pltk = true;
                    Some(Role::Pltk)
                }
                "[SlaveLongTermKey]" => {
                    saw_legacy_pltk = true;
                    Some(Role::LegacyPltk)
                }
                _ => None,
            };
        } else if let Some(role) = current
            && let Some(("Key", raw_v)) = split_kv(trimmed)
        {
            let decoded =
                decode_key16(raw_v.trim()).ok_or_else(|| std::io::Error::other("malformed 16-byte LE Key value"))?;
            match role {
                Role::Ltk => ltk = Some(decoded),
                Role::Pltk => pltk = Some(decoded),
                Role::LegacyPltk => legacy_pltk = Some(decoded),
            }
        }
    }
    if !saw_ltk && !saw_pltk && !saw_legacy_pltk {
        return Ok(None);
    }
    if (saw_ltk && ltk.is_none()) || (saw_pltk && pltk.is_none()) || (saw_legacy_pltk && legacy_pltk.is_none()) {
        return Err(std::io::Error::other("LE key group missing valid 16-byte Key"));
    }
    let effective_pltk = pltk.or(legacy_pltk);
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |tag: &[u8], bytes: &[u8]| {
        for b in tag.iter().chain(bytes).chain(b"\n") {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    };
    if let Some(bytes) = &ltk {
        feed(b"ltk:", bytes);
    }
    if let Some(bytes) = &effective_pltk {
        feed(b"pltk:", bytes);
    }
    Ok(Some(hash))
}

/// An LE pairing in BlueZ's storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pairing {
    /// Its adapter's folder.
    pub adapter: String,
    /// Its device's address folder (uppercase).
    pub device: String,
    /// Stable bond identity `adapter/device#fingerprint` (independent of IRK).
    pub id: String,
    /// Current adapter local IRK fingerprint, if valid.
    pub irk: Option<u64>,
}

/// Result of scanning BlueZ's storage directory.
struct StorageScan {
    le: Vec<Pairing>,
    /// Sorted unique uppercase addresses of every paired device (`info` file),
    /// both classic and LE.
    all_devices: Vec<String>,
}

fn scan_storage(storage: &Path) -> std::io::Result<StorageScan> {
    let mut le = Vec::new();
    let mut all_devices = BTreeSet::new();
    let mut adapter_irks: HashMap<String, Option<u64>> = HashMap::new();
    for adapter in adapters(storage)? {
        let adapter_name = adapter.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let irk_fp = *adapter_irks
            .entry(adapter_name.clone())
            .or_insert_with(|| adapter_irk_fingerprint(storage, &adapter_name));
        for device in std::fs::read_dir(&adapter)? {
            let device = device?;
            let device_name = device.file_name().to_string_lossy().into_owned();
            if !address(&device_name) {
                continue;
            }
            let dev_path = device.path();
            let dev_meta = std::fs::symlink_metadata(&dev_path)?;
            if dev_meta.file_type().is_symlink() || !dev_meta.file_type().is_dir() {
                return Err(std::io::Error::other(format!("{}: unexpected device entry", dev_path.display())));
            }
            let Some(bytes) = read_regular_file(&dev_path.join("info"))? else { continue };
            let upper = device_name.to_ascii_uppercase();
            all_devices.insert(upper.clone());
            let info = String::from_utf8_lossy(&bytes);
            if let Some(fp) = fingerprint(&info)? {
                let id = format!("{adapter_name}/{device_name}#{fp:016x}");
                le.push(Pairing { adapter: adapter_name.clone(), device: upper, id, irk: irk_fp });
            }
        }
    }
    Ok(StorageScan { le, all_devices: all_devices.into_iter().collect() })
}

/// The LE pairings in `storage`, on every adapter. `Err` if some of it
/// can't be read, contains symlinks/non-regular `info` files, or has a
/// malformed LE key group (none there at all is none).
pub fn le_pairings(storage: &Path) -> std::io::Result<Vec<Pairing>> {
    scan_storage(storage).map(|s| s.le)
}

fn keyed_entry(bond_id: &str, irk: u64) -> String {
    format!("{bond_id}@{irk:016x}")
}

fn strip_irk(entry: &str) -> &str {
    entry.split_once('@').map_or(entry, |(bond, _)| bond)
}

struct Classified {
    keyed: BTreeSet<String>,
    unkeyed: BTreeSet<String>,
    unkeyed_devices: Option<Vec<String>>,
    unkeyed_adapters: Option<Vec<String>>,
    known_devices: Option<Vec<String>>,
    known: bool,
}

/// Classify current pairings against `before`.
/// Only `finish` (with `allow_credit = true` and matching `invocation_id`)
/// credits genuinely new bonds (matching `adapter/device#ltk_fp` independently
/// of the adapter's IRK so creating or rotating an IRK never credits an
/// existing bond), and only when the adapter's current local IRK is valid.
fn classify_pairings(
    storage: &Path,
    before: Option<&Pairings>,
    allow_credit: bool,
    invocation_id: Option<&str>,
) -> Classified {
    match scan_storage(storage) {
        Ok(scan) => {
            let can_credit = allow_credit
                && before.is_some_and(|b| {
                    b.privacy == Some(true) && b.invocation_id.is_some() && b.invocation_id.as_deref() == invocation_id
                });
            let (mut keyed, mut unkeyed) = (BTreeSet::new(), BTreeSet::new());
            let mut unkeyed_addrs = BTreeSet::new();
            let mut unkeyed_adapters = BTreeSet::new();
            for p in scan.le {
                let keyed_id = p.irk.map(|irk| keyed_entry(&p.id, irk));
                let already_keyed = before.zip(keyed_id.as_deref()).is_some_and(|(b, kid)| b.keyed.contains(kid));
                let previously_seen_bond = before.is_some_and(|b| {
                    b.unkeyed.iter().any(|u| strip_irk(u) == p.id) || b.keyed.iter().any(|k| strip_irk(k) == p.id)
                });
                if let Some(kid) = keyed_id.filter(|_| already_keyed || (!previously_seen_bond && can_credit)) {
                    keyed.insert(kid);
                } else {
                    let adapter_addr = p.adapter.strip_prefix("static-").unwrap_or(&p.adapter).to_ascii_uppercase();
                    unkeyed_adapters.insert(adapter_addr);
                    unkeyed_addrs.insert(p.device);
                    unkeyed.insert(p.id);
                }
            }
            Classified {
                keyed,
                unkeyed,
                unkeyed_devices: Some(unkeyed_addrs.into_iter().collect()),
                unkeyed_adapters: Some(unkeyed_adapters.into_iter().collect()),
                known_devices: Some(scan.all_devices),
                known: true,
            }
        }
        Err(_) => {
            let b = before.cloned().unwrap_or_default();
            Classified {
                keyed: b.keyed,
                unkeyed: b.unkeyed,
                unkeyed_devices: None,
                unkeyed_adapters: None,
                known_devices: None,
                known: false,
            }
        }
    }
}

/// What [`decide`] decides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub privacy: bool,
    pub why: Why,
    /// What to keep for the next start ([`PAIRINGS`]).
    pub pairings: Pairings,
    /// Sorted unique Bluetooth addresses of unkeyed LE pairings (`None` when
    /// the storage scan failed).
    pub unkeyed_devices: Option<Vec<String>>,
    /// Sorted unique uppercase addresses of adapters holding unkeyed LE
    /// pairings (`None` when the storage scan failed).
    pub unkeyed_adapters: Option<Vec<String>>,
    /// Sorted unique Bluetooth addresses of all paired devices present at
    /// startup (`None` when the storage scan failed).
    pub known_devices: Option<Vec<String>>,
}

/// Whether bluetoothd starts with privacy, and why: what main.conf says,
/// if it says; else the person's choice; else on, unless a device paired
/// over LE may not have the key.
pub fn decide(choice: Choice, main_conf: &str, storage: &Path, before: Option<&Pairings>) -> Decision {
    decide_for_invocation(choice, main_conf, storage, before, current_invocation_id().as_deref())
}

/// Like [`decide`], with an explicit systemd `INVOCATION_ID`.
/// `decide` never credits unfamiliar bonds directly: only [`seal`] running in
/// `ExecStopPost` for the exact same invocation attributes new bonds to
/// `keyed` (or [`recover`], for a run whose stop never came, when the
/// journal shows it was the last), so an unmanaged daemon run can never
/// receive credit.
pub fn decide_for_invocation(
    choice: Choice,
    main_conf: &str,
    storage: &Path,
    before: Option<&Pairings>,
    invocation_id: Option<&str>,
) -> Decision {
    let Classified { keyed, unkeyed, unkeyed_devices, unkeyed_adapters, known_devices, known } =
        classify_pairings(storage, before, false, invocation_id);
    let (privacy, why) = match (system_privacy(main_conf), choice) {
        (Some(on), _) => (on, Why::System),
        (None, Choice::On) => (true, Why::Chosen),
        (None, Choice::Off) => (false, Why::Chosen),
        (None, Choice::Automatic) if !known || !unkeyed.is_empty() => (false, Why::EarlierPairings),
        (None, Choice::Automatic) if keyed.is_empty() => (true, Why::NoPairings),
        (None, Choice::Automatic) => (true, Why::AllHaveKey),
    };
    let pairings = Pairings {
        privacy: known.then_some(privacy),
        invocation_id: known.then(|| invocation_id.map(str::to_owned)).flatten(),
        keyed,
        unkeyed,
    };
    Decision { privacy, why, pairings, unkeyed_devices, unkeyed_adapters, known_devices }
}

/// Record bonds made during the just-ended managed bluetoothd invocation (when
/// `running_privacy == Some(true)` and `invocation_id` matches both `RUNNING`
/// and `PAIRINGS`, and the adapter has a valid local IRK) and seal the ledger
/// (`privacy = None`, `invocation_id = None`).
pub fn seal(
    storage: &Path,
    before: Option<&Pairings>,
    running_privacy: Option<bool>,
    invocation_id: Option<&str>,
) -> Pairings {
    let allow_credit = running_privacy == Some(true) && invocation_id.is_some();
    let Classified { keyed, unkeyed, .. } = classify_pairings(storage, before, allow_credit, invocation_id);
    Pairings { privacy: None, invocation_id: None, keyed, unkeyed }
}

/// `before`, from the run before this one, as `prepare` finds it: a run
/// that started with privacy on and that `finish` never sealed
/// ([`Pairings::unfinished_run`]) is sealed now, with what was paired during
/// it credited as [`seal`] would have, but only when `last_run` (the
/// bluetooth.service run before this one, as systemd's journal has it) is
/// that run: then no bluetoothd that Aizome didn't prepare (an older
/// generation's, booted in between) has run since. Otherwise, or when the
/// journal doesn't say, `before` is as it was, and what's new in it counts
/// as without the key.
pub fn recover(storage: &Path, before: Pairings, last_run: Option<&str>) -> Pairings {
    let run = before.unfinished_run().filter(|run| last_run == Some(*run)).map(str::to_owned);
    match run {
        Some(run) => seal(storage, Some(&before), Some(true), Some(&run)),
        None => before,
    }
}

/// Why a restart of Bluetooth would change it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart {
    /// The system changed since bluetoothd started (an update, or this
    /// coming with one): its Bluetooth settings wait for a restart.
    Update,
    /// The person's choice changed since.
    Choice,
}

/// Where [`Status`] reads from: the system's files, or a test's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    pub managed: PathBuf,
    pub choice: PathBuf,
    pub running: PathBuf,
    pub main_conf: PathBuf,
}

impl Paths {
    pub fn system() -> Paths {
        Paths { managed: MANAGED.into(), choice: CHOICE.into(), running: RUNNING.into(), main_conf: MAIN_CONF.into() }
    }
}

/// What Settings shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// What bluetoothd started with; none if it started before Aizome
    /// chose for it.
    pub running: Option<Running>,
    pub choice: Choice,
    /// What main.conf sets, which the person's choice doesn't change.
    pub system: Option<bool>,
    /// True when main.conf changed (or is unreadable) so Settings cannot tell
    /// whether the updated system configuration turns privacy on.
    pub system_unknown: bool,
    /// True when automatic was held off by `unkeyed_devices` at startup, and
    /// all of those devices have since been forgotten in BlueZ.
    pub automatic_ready: bool,
    pub restart: Option<Restart>,
}

impl Status {
    /// The system's; none where Aizome doesn't choose for bluetoothd.
    pub fn read() -> Option<Status> {
        Status::read_from(&Paths::system())
    }

    pub fn read_from(paths: &Paths) -> Option<Status> {
        if !paths.managed.exists() {
            return None;
        }
        let running = Running::read_from(&paths.running);
        let choice = Choice::read_from(&paths.choice);
        let now = std::fs::canonicalize(&paths.main_conf).ok().map(|p| p.display().to_string());
        let same_path = running.as_ref().is_some_and(|r| now.as_deref() == Some(r.main_conf.as_str()));
        let (system, now_hash, system_unknown) = match std::fs::read(&paths.main_conf) {
            Ok(bytes) => {
                let hash = bytes_hash(&bytes);
                let changed = running.as_ref().and_then(|r| r.main_conf_hash.as_deref()).is_some_and(|old| old != hash);
                match String::from_utf8(bytes) {
                    Ok(text) => match parse_system_privacy(&text) {
                        Ok(sys) => (sys, Some(hash), false),
                        Err(_) if same_path && !changed => {
                            (running.as_ref().filter(|r| r.why == Why::System).map(|r| r.privacy), None, false)
                        }
                        Err(_) => (None, Some(hash), true),
                    },
                    Err(_) if same_path && !changed => {
                        (running.as_ref().filter(|r| r.why == Why::System).map(|r| r.privacy), None, false)
                    }
                    Err(_) => (None, Some(hash), true),
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (None, Some(content_hash("")), false),
            Err(_) if same_path => (running.as_ref().filter(|r| r.why == Why::System).map(|r| r.privacy), None, false),
            Err(_) => (None, None, true),
        };
        Some(Status::new_detailed(running, choice, system, now, now_hash, system_unknown))
    }

    /// With `main_conf`, the file main.conf leads to now.
    pub fn new(running: Option<Running>, choice: Choice, system: Option<bool>, main_conf: Option<String>) -> Status {
        Status::new_detailed(running, choice, system, main_conf, None, false)
    }

    pub fn new_detailed(
        running: Option<Running>,
        choice: Choice,
        system: Option<bool>,
        main_conf: Option<String>,
        main_conf_hash: Option<String>,
        system_unknown: bool,
    ) -> Status {
        let restart = match &running {
            None => Some(Restart::Update),
            Some(r) if main_conf.is_some_and(|now| now != r.main_conf) => Some(Restart::Update),
            Some(r)
                if main_conf_hash
                    .as_deref()
                    .zip(r.main_conf_hash.as_deref())
                    .is_some_and(|(now_h, old_h)| now_h != old_h) =>
            {
                Some(Restart::Update)
            }
            // main.conf couldn't be read or understood when bluetoothd
            // started, and can be now. (A write that failed is no reason:
            // a restart would fail the same way.)
            Some(r) if r.main_conf_unread() && !system_unknown && main_conf_hash.is_some() => Some(Restart::Update),
            Some(r)
                if !system_unknown
                    && r.why != Why::Unprepared
                    && system != (r.why == Why::System).then_some(r.privacy) =>
            {
                Some(Restart::Update)
            }
            Some(r) if matches!(r.why, Why::System | Why::Unprepared) => None,
            Some(r) => {
                let next = match choice {
                    Choice::On => Some(true),
                    Choice::Off => Some(false),
                    Choice::Automatic if r.choice == Choice::Automatic => Some(r.privacy),
                    Choice::Automatic => None,
                };
                (next != Some(r.privacy)).then_some(Restart::Choice)
            }
        };
        Status { running, choice, system, system_unknown, automatic_ready: false, restart }
    }

    /// Re-evaluate the prospective automatic decision against the currently
    /// present adapter addresses and paired Bluetooth device addresses
    /// reported by BlueZ: automatic would now turn privacy on only when the
    /// startup scan was complete, every adapter holding an unkeyed bond is
    /// still present (so an unplugged dongle is not mistaken for a forgotten
    /// device), all previously unkeyed devices have been forgotten, AND no new
    /// device has been paired since startup while privacy was off.
    pub fn with_live_state(mut self, adapters: &[&str], paired: &[&str]) -> Status {
        let cleared = self.system.is_none()
            && !self.system_unknown
            && self.choice == Choice::Automatic
            && self.running.as_ref().is_some_and(|r| {
                let (Some(unkeyed), Some(unkeyed_adapters), Some(known)) =
                    (&r.unkeyed_devices, &r.unkeyed_adapters, &r.known_devices)
                else {
                    return false;
                };
                r.why == Why::EarlierPairings
                    && !r.privacy
                    && !unkeyed.is_empty()
                    && unkeyed_adapters.iter().all(|a| adapters.iter().any(|live| live.eq_ignore_ascii_case(a)))
                    && unkeyed.iter().all(|addr| !paired.iter().any(|p| p.eq_ignore_ascii_case(addr)))
                    && paired.iter().all(|p| known.iter().any(|k| k.eq_ignore_ascii_case(p)))
            });
        self.automatic_ready = cleared;
        if cleared && self.restart.is_none() {
            self.restart = Some(Restart::Choice);
        }
        self
    }

    /// Whether bluetoothd couldn't be prepared, and reads the system's
    /// main.conf as it is: no choice of the person's reaches it.
    pub fn unprepared(&self) -> bool {
        self.running.as_ref().is_some_and(|r| r.why == Why::Unprepared)
    }

    /// Whether it's on after Bluetooth restarts, as far as can be told
    /// without root (automatic decides as it did, if it did).
    pub fn next(&self) -> Option<bool> {
        if let Some(on) = self.system {
            return Some(on);
        }
        if self.system_unknown || self.unprepared() {
            return None;
        }
        match self.choice {
            Choice::On => Some(true),
            Choice::Off => Some(false),
            Choice::Automatic if self.automatic_ready => Some(true),
            Choice::Automatic => self
                .running
                .as_ref()
                .filter(|r| matches!(r.why, Why::NoPairings | Why::AllHaveKey | Why::EarlierPairings))
                .map(|r| r.privacy),
        }
    }

    /// Whether the restart offered turns privacy on: devices paired while
    /// it was off may then stop connecting until they're paired again.
    /// For either reason (an update may turn it on, or an unreadable updated
    /// `main.conf` may have turned it on), and from off or from not known.
    pub fn restart_turns_on(&self) -> bool {
        self.restart.is_some()
            && !self.running.as_ref().is_some_and(|r| r.privacy)
            && (self.next() == Some(true)
                || self.system_unknown
                || (self.unprepared() && self.system != Some(false) && self.choice != Choice::Off))
    }
}

/// What Settings asks of the helper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Keep this choice for bluetoothd's next start.
    Set(Choice),
    /// Restart bluetoothd, which then starts with what's chosen.
    Restart,
}

impl Change {
    pub fn args(self) -> Vec<String> {
        match self {
            Change::Set(c) => vec!["set".into(), c.word().into()],
            Change::Restart => vec!["restart".into()],
        }
    }
}

/// Where the helper is: `../libexec` beside this program in Aizome's
/// package (the path its polkit action names), or the same folder in a
/// build.
fn helper() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    [dir.join("../libexec").join(HELPER), dir.join(HELPER)]
        .into_iter()
        .find(|p| p.is_file())
        .and_then(|p| p.canonicalize().ok())
}

/// Run `change` through pkexec (polkit asks the session's agent, if it
/// asks), off this thread.
pub fn change(wake: &Wake, change: Change) -> Task<()> {
    let Some(helper) = helper() else {
        return Task::ready(Err(Error::Unavailable(format!("{HELPER} isn't installed"))));
    };
    Task::spawn("bluetooth-privacy", wake, move || {
        // On NixOS only the wrapper is setuid.
        let wrapper = Path::new("/run/wrappers/bin/pkexec");
        let pkexec = if wrapper.exists() { wrapper } else { Path::new("pkexec") };
        let out = std::process::Command::new(pkexec)
            .arg("--disable-internal-agent")
            .arg(helper)
            .args(change.args())
            .env("LC_ALL", "C")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .output()
            .map_err(|e| Error::Unavailable(format!("pkexec: {e}")))?;
        match out.status.code() {
            Some(0) => Ok(()),
            // pkexec's: dismissed, or not authorised.
            Some(126) => Err(Error::Cancelled),
            Some(127) => Err(Error::NotAuthorized("Not allowed to change Bluetooth".into())),
            _ => Err(Error::Failed(String::from_utf8_lossy(&out.stderr).trim().to_owned())),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NIXOS: &str = "[General]\nControllerMode=dual\nFastConnectable=true\n\n[Policy]\nAutoEnable=true\n";
    const A: &str = "A8:7E:EA:4C:19:D1";
    const B: &str = "00:AA:01:00:00:23";

    const K0: &str = "00000000000000000000000000000001";
    const K1: &str = "11111111111111111111111111111111";
    const K2: &str = "22222222222222222222222222222222";
    const K3: &str = "33333333333333333333333333333333";

    fn storage(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aizome-bt-privacy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn device(storage: &Path, adapter: &str, device: &str, info: &str) {
        let dir = storage.join(adapter).join(device);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("info"), info).unwrap();
    }

    fn keyboard(storage: &Path, adapter: &str, key: &str) {
        device(storage, adapter, "F4:4E:FD:2A:03:6F", &format!("[General]\nName=K3\n\n[LongTermKey]\nKey={key}\n"));
    }

    fn identity_with(storage: &Path, adapter: &str, irk: &str) {
        std::fs::create_dir_all(storage.join(adapter)).unwrap();
        std::fs::write(storage.join(adapter).join("identity"), format!("[General]\nIdentityResolvingKey={irk}\n"))
            .unwrap();
    }

    fn identity(storage: &Path, adapter: &str) {
        identity_with(storage, adapter, "00112233445566778899AABBCCDDEEFF");
    }

    fn automatic(storage: &Path, before: Option<&Pairings>) -> (bool, Why) {
        let d = decide(Choice::Automatic, NIXOS, storage, before);
        (d.privacy, d.why)
    }

    #[test]
    fn privacy_goes_in_general_once() {
        let on = render(NIXOS, true);
        assert_eq!(
            on,
            "[General]\nPrivacy=device\nControllerMode=dual\nFastConnectable=true\n\n[Policy]\nAutoEnable=true\n"
        );
        assert_eq!(system_privacy(&on), Some(true));
        assert_eq!(system_privacy(&render(&on, false)), Some(false));
        assert_eq!(render(&on, false).matches("Privacy=").count(), 1);
        // No [General]: one at the top.
        assert_eq!(
            render("[Policy]\nAutoEnable=true\n", false),
            "[General]\nPrivacy=off\n\n[Policy]\nAutoEnable=true\n"
        );
        // Another section's key of the name stays.
        assert!(render("[General]\n[Other]\nPrivacy=x\n", true).ends_with("[Other]\nPrivacy=x\n"));
    }

    #[test]
    fn what_main_conf_sets_is_read_as_bluez_reads_it() {
        assert_eq!(system_privacy(NIXOS), None);
        assert_eq!(system_privacy("[General]\nPrivacy = network\n"), Some(true));
        assert_eq!(system_privacy("[General]\nPrivacy=limited-device\n"), Some(true));
        assert_eq!(system_privacy("[General]\nPrivacy=off\n"), Some(false));
        assert_eq!(system_privacy("[General]\nPrivacy=sometimes\n"), Some(false));
        assert_eq!(system_privacy("[General]\n#Privacy=device\n"), None);
        assert_eq!(system_privacy("[LE]\nPrivacy=device\n"), None);
    }

    #[test]
    fn main_conf_prepare_cannot_read_is_left_to_bluetoothd() {
        let s = storage("main-conf");
        assert_eq!(read_main_conf(&s.join("none")), Ok(String::new()));
        // A Latin-1 comment: GLib reads the rest; a copy would lose it.
        std::fs::write(s.join("latin1"), b"# caf\xe9\n[General]\nPrivacy=off\nControllerMode=bredr\n").unwrap();
        assert!(read_main_conf(&s.join("latin1")).is_err());
        std::fs::write(s.join("main.conf"), NIXOS).unwrap();
        assert_eq!(read_main_conf(&s.join("main.conf")).as_deref(), Ok(NIXOS));
        let _ = std::fs::remove_dir_all(&s);
    }

    #[test]
    fn automatic_keeps_what_was_paired_working() {
        let s = storage("automatic");
        // Nothing paired, nothing there at all.
        assert_eq!(automatic(&s.join("none"), None), (true, Why::NoPairings));
        assert_eq!(automatic(&s, None), (true, Why::NoPairings));
        // A classic (BR/EDR) pairing: privacy is LE's only.
        device(&s, A, "F4:4E:FD:2A:01:25", "[General]\nName=WH-1000XM5\n\n[LinkKey]\nKey=00\n");
        std::fs::create_dir_all(s.join(A).join("cache")).unwrap();
        assert_eq!(automatic(&s, None), (true, Why::NoPairings));
        // A keyboard paired over LE before privacy was ever on.
        keyboard(&s, A, K0);
        assert_eq!(automatic(&s, None), (false, Why::EarlierPairings));
        // The person's choice comes first, and main.conf before that.
        assert_eq!(decide(Choice::On, NIXOS, &s, None).why, Why::Chosen);
        assert!(!decide(Choice::Off, NIXOS, &s.join("none"), None).privacy);
        let system = decide(Choice::On, "[General]\nPrivacy=off\n", &s, None);
        assert_eq!((system.privacy, system.why), (false, Why::System));
        // Its adapter has BlueZ's key for this computer: privacy was on
        // there once, which says nothing of whether it was when the
        // keyboard paired (BlueZ keeps the key after it's turned off).
        identity(&s, A);
        assert_eq!(automatic(&s, None), (false, Why::EarlierPairings));
        let _ = std::fs::remove_dir_all(&s);
    }

    #[test]
    fn one_adapters_key_says_nothing_of_another_adapters_pairings() {
        let s = storage("adapters");
        identity(&s, A);
        keyboard(&s, B, K0);
        assert_eq!(automatic(&s, None), (false, Why::EarlierPairings));
        // A random static adapter's folder.
        let s2 = storage("static");
        keyboard(&s2, &format!("static-{B}"), K0);
        assert_eq!(automatic(&s2, None), (false, Why::EarlierPairings));
        // Nor of its own: nothing kept, nothing known.
        identity(&s2, &format!("static-{B}"));
        assert_eq!(automatic(&s2, None), (false, Why::EarlierPairings));
        let _ = std::fs::remove_dir_all(&s);
        let _ = std::fs::remove_dir_all(&s2);
    }

    #[test]
    fn pairings_made_while_off_are_remembered_as_without_the_key() {
        let s = storage("history");
        // Started with nothing paired: on.
        let first = decide_for_invocation(Choice::Automatic, NIXOS, &s, None, Some("inv-1"));
        assert_eq!((first.privacy, first.why), (true, Why::NoPairings));
        // BlueZ creates a valid local IRK when privacy is on; a controller paired
        // during that invocation is credited when `finish` (`seal`) runs on stop.
        identity(&s, A);
        device(&s, A, "78:86:2E:DC:05:B1", &format!("[LongTermKey]\nKey={K1}\n"));
        let sealed1 = seal(&s, Some(&first.pairings), Some(true), Some("inv-1"));
        let second = decide_for_invocation(Choice::Automatic, NIXOS, &s, Some(&sealed1), Some("inv-2"));
        assert_eq!((second.privacy, second.why), (true, Why::AllHaveKey));
        // Turned off, and a keyboard paired meanwhile: it hasn't, though
        // the adapter has BlueZ's key from before.
        let off = decide_for_invocation(Choice::Off, NIXOS, &s, Some(&second.pairings), Some("inv-3"));
        keyboard(&s, A, K0);
        let sealed_off = seal(&s, Some(&off.pairings), Some(false), Some("inv-3"));
        let back = decide_for_invocation(Choice::Automatic, NIXOS, &s, Some(&sealed_off), Some("inv-4"));
        assert_eq!((back.privacy, back.why), (false, Why::EarlierPairings));
        assert_eq!((back.pairings.keyed.len(), back.pairings.unkeyed.len()), (1, 1));
        // Paired again with privacy chosen on (new keys): credited when inv-5 stops.
        let on = decide_for_invocation(Choice::On, NIXOS, &s, Some(&back.pairings), Some("inv-5"));
        keyboard(&s, A, K2);
        let sealed_on = seal(&s, Some(&on.pairings), Some(true), Some("inv-5"));
        let after = decide_for_invocation(Choice::Automatic, NIXOS, &s, Some(&sealed_on), Some("inv-6"));
        assert_eq!((after.privacy, after.why), (true, Why::AllHaveKey));
        // What's forgotten is forgotten.
        let _ = std::fs::remove_dir_all(s.join(A).join("F4:4E:FD:2A:03:6F"));
        assert_eq!(
            decide_for_invocation(Choice::Automatic, NIXOS, &s, Some(&after.pairings), Some("inv-7"))
                .pairings
                .keyed
                .len(),
            1
        );
        // Started from the system's main.conf, unknown: none since has it.
        let unknown = Pairings { privacy: None, invocation_id: None, ..after.pairings.clone() };
        keyboard(&s, A, K3);
        assert_eq!(
            decide_for_invocation(Choice::Automatic, NIXOS, &s, Some(&unknown), Some("inv-8")).why,
            Why::EarlierPairings
        );
        let _ = std::fs::remove_dir_all(&s);
    }

    #[test]
    fn older_and_peripheral_keys_are_pairings_too() {
        for group in ["[PeripheralLongTermKey]", "[SlaveLongTermKey]"] {
            let s = storage("groups");
            device(&s, B, "11:22:33:44:55:66", &format!("{group}\nKey={K0}\n"));
            assert_eq!(le_pairings(&s).unwrap().len(), 1, "{group}");
            let _ = std::fs::remove_dir_all(&s);
        }
    }

    #[test]
    fn the_kept_pairings_read_back() {
        let s = storage("kept");
        keyboard(&s, A, K0);
        let d = decide(Choice::Off, NIXOS, &s, None);
        std::fs::write(s.join("kept.toml"), d.pairings.to_toml()).unwrap();
        assert_eq!(Pairings::read_from(&s.join("kept.toml")), Some(d.pairings));
        assert_eq!(Pairings::read_from(&s.join("none.toml")), None);
        let _ = std::fs::remove_dir_all(&s);
    }

    fn running(privacy: bool, why: Why, choice: Choice) -> Running {
        Running {
            privacy,
            why,
            choice,
            main_conf: "/nix/store/a-main.conf".into(),
            main_conf_hash: None,
            invocation_id: None,
            unkeyed_devices: Some(Vec::new()),
            unkeyed_adapters: Some(Vec::new()),
            known_devices: Some(Vec::new()),
        }
    }

    #[test]
    fn a_restart_is_offered_only_when_it_would_change_something() {
        let same = Some("/nix/store/a-main.conf".to_owned());
        let status = |r: Option<Running>, c: Choice, now: Option<String>| Status::new(r, c, None, now).restart;
        // Started before Aizome chose for it, or the system changed since.
        assert_eq!(status(None, Choice::Automatic, same.clone()), Some(Restart::Update));
        let r = running(true, Why::NoPairings, Choice::Automatic);
        assert_eq!(
            status(Some(r.clone()), Choice::Automatic, Some("/nix/store/b-main.conf".into())),
            Some(Restart::Update)
        );
        // Nothing changed.
        assert_eq!(status(Some(r.clone()), Choice::Automatic, same.clone()), None);
        // On chosen while automatic has it on: nothing to restart for.
        assert_eq!(status(Some(r.clone()), Choice::On, same.clone()), None);
        assert_eq!(status(Some(r), Choice::Off, same.clone()), Some(Restart::Choice));
        let off = running(false, Why::Chosen, Choice::Off);
        assert_eq!(status(Some(off.clone()), Choice::On, same.clone()), Some(Restart::Choice));
        // Back to automatic: unknown without root, so offered.
        assert_eq!(status(Some(off), Choice::Automatic, same.clone()), Some(Restart::Choice));
        // main.conf decides, or was read as it is: no choice changes it.
        assert_eq!(
            Status::new(Some(running(false, Why::System, Choice::Automatic)), Choice::On, Some(false), same.clone())
                .restart,
            None
        );
        // Removing Privacy=off from main.conf while Why::System was running offers Update.
        assert_eq!(
            status(Some(running(false, Why::System, Choice::Automatic)), Choice::On, same.clone()),
            Some(Restart::Update)
        );
        assert_eq!(status(Some(running(false, Why::Unprepared, Choice::Automatic)), Choice::On, same), None);
    }

    #[test]
    fn a_restart_that_turns_it_on_is_known_as_one() {
        let off = Some(running(false, Why::EarlierPairings, Choice::Automatic));
        assert!(Status::new(off.clone(), Choice::On, None, None).restart_turns_on());
        assert!(!Status::new(off.clone(), Choice::Off, None, None).restart_turns_on());
        let on = Some(running(true, Why::NoPairings, Choice::Automatic));
        assert!(!Status::new(on.clone(), Choice::Off, None, None).restart_turns_on());
        // An update that sets Privacy=device: from off, it turns it on too.
        let new = Some("/nix/store/new-main.conf".to_owned());
        let update = Status::new(off.clone(), Choice::Automatic, Some(true), new.clone());
        assert_eq!((update.restart, update.next()), (Some(Restart::Update), Some(true)));
        assert!(update.restart_turns_on());
        // From on, or to off, it doesn't.
        assert!(!Status::new(on, Choice::Automatic, Some(true), new.clone()).restart_turns_on());
        assert!(!Status::new(off, Choice::Automatic, Some(false), new.clone()).restart_turns_on());
        // bluetoothd started before Aizome chose for it (the update that
        // brings this), and the switch turned on before the first restart:
        // not known to be on, so it may turn it on.
        let first = Status::new(None, Choice::On, None, new.clone());
        assert_eq!((first.restart, first.next()), (Some(Restart::Update), Some(true)));
        assert!(first.restart_turns_on());
        // Automatic then decides at the restart, not known here.
        assert!(!Status::new(None, Choice::Automatic, None, new).restart_turns_on());
    }

    #[test]
    fn what_comes_next_is_what_settings_shows() {
        let r = Some(running(false, Why::EarlierPairings, Choice::Automatic));
        assert_eq!(Status::new(r.clone(), Choice::Automatic, None, None).next(), Some(false));
        assert_eq!(Status::new(r.clone(), Choice::On, None, None).next(), Some(true));
        assert_eq!(Status::new(r, Choice::On, Some(false), None).next(), Some(false));
        assert_eq!(Status::new(None, Choice::Automatic, None, None).next(), None);
        let unprepared = Status::new(Some(running(false, Why::Unprepared, Choice::On)), Choice::On, None, None);
        assert!(unprepared.unprepared() && unprepared.next().is_none());
        let from_system =
            Status::new(Some(running(true, Why::System, Choice::Automatic)), Choice::Automatic, None, None);
        assert_eq!((from_system.restart, from_system.next()), (Some(Restart::Update), None));
    }

    #[test]
    fn the_record_and_the_choice_read_back() {
        let r = running(true, Why::AllHaveKey, Choice::Automatic);
        assert_eq!(Running::parse(&r.to_toml()), Some(r));
        let s = storage("choice");
        assert_eq!(Choice::read_from(&s.join("missing")), Choice::Automatic);
        std::fs::write(s.join("choice"), "off\n").unwrap();
        assert_eq!(Choice::read_from(&s.join("choice")), Choice::Off);
        std::fs::write(s.join("choice"), "maybe\n").unwrap();
        assert_eq!(Choice::read_from(&s.join("choice")), Choice::Automatic);
        assert_eq!(Change::Set(Choice::Off).args(), ["set", "off"]);
        assert_eq!(Change::Restart.args(), ["restart"]);
        let _ = std::fs::remove_dir_all(&s);
    }

    #[test]
    fn with_nothing_kept_no_pairing_is_known_to_have_the_key() {
        // A keyboard beside BlueZ's key for this computer, the first time
        // Aizome chooses: it may have paired after privacy was turned off.
        let s = storage("unknown");
        keyboard(&s, A, K0);
        identity(&s, A);
        let first = decide(Choice::Automatic, NIXOS, &s, None);
        assert_eq!((first.privacy, first.why), (false, Why::EarlierPairings));
        assert_eq!((first.pairings.keyed.len(), first.pairings.unkeyed.len()), (0, 1));
        // main.conf that sets it keeps it on; what was paired before stays
        // not known, so automatic is off once main.conf stops setting it.
        let system = decide(Choice::Automatic, "[General]\nPrivacy=device\n", &s, None);
        assert_eq!((system.privacy, system.why), (true, Why::System));
        assert_eq!(automatic(&s, Some(&system.pairings)), (false, Why::EarlierPairings));
        // Chosen on in Settings, it's on.
        assert!(decide(Choice::On, NIXOS, &s, Some(&first.pairings)).privacy);
        let _ = std::fs::remove_dir_all(&s);
    }

    #[test]
    fn status_reads_only_where_aizome_chooses() {
        let s = storage("status");
        let paths = Paths {
            managed: s.join("managed"),
            choice: s.join("choice"),
            running: s.join("state.toml"),
            main_conf: s.join("main.conf"),
        };
        assert_eq!(Status::read_from(&paths), None);
        std::fs::write(&paths.managed, "").unwrap();
        std::fs::write(&paths.main_conf, NIXOS).unwrap();
        let now = std::fs::canonicalize(&paths.main_conf).unwrap().display().to_string();
        let r = Running { main_conf: now.clone(), ..running(true, Why::NoPairings, Choice::Automatic) };
        std::fs::write(&paths.running, r.to_toml()).unwrap();
        let status = Status::read_from(&paths).unwrap();
        assert_eq!((status.restart, status.next(), status.system), (None, Some(true), None));
        std::fs::write(&paths.choice, "off").unwrap();
        assert_eq!(Status::read_from(&paths).unwrap().restart, Some(Restart::Choice));
        // main.conf that can't be read here (root's alone, or not UTF-8):
        // the record says the system sets it.
        std::fs::write(&paths.main_conf, b"# caf\xe9\n[General]\nPrivacy=off\n").unwrap();
        let r = Running { main_conf: now, ..running(false, Why::System, Choice::Automatic) };
        std::fs::write(&paths.running, r.to_toml()).unwrap();
        assert_eq!(Status::read_from(&paths).unwrap().system, Some(false));
        let _ = std::fs::remove_dir_all(&s);
    }

    #[test]
    fn unmanaged_run_malformed_irk_and_irk_rotation_never_credit_bonds() {
        let s = storage("inv-and-irk");
        let on = decide_for_invocation(Choice::Automatic, NIXOS, &s, None, Some("inv-1"));
        assert_eq!(on.pairings.privacy, Some(true));
        identity(&s, A);
        keyboard(&s, A, K1);
        // `decide` alone NEVER credits unfamiliar bonds even in the same boot
        // (e.g. if a generation switch removed ExecStopPost and ran an unmanaged daemon).
        let unsealed_next = decide_for_invocation(Choice::Automatic, NIXOS, &s, Some(&on.pairings), Some("inv-2"));
        assert_eq!((unsealed_next.privacy, unsealed_next.why), (false, Why::EarlierPairings));
        assert_eq!(unsealed_next.unkeyed_devices.as_deref(), Some(&["F4:4E:FD:2A:03:6F".to_owned()][..]));

        // Clean stop (`finish` / `seal`) with the matching invocation credits it.
        let sealed = seal(&s, Some(&on.pairings), Some(true), Some("inv-1"));
        assert_eq!(sealed.privacy, None);
        assert_eq!(sealed.invocation_id, None);
        assert_eq!(sealed.keyed.len(), 1);
        let next_start = decide_for_invocation(Choice::Automatic, NIXOS, &s, Some(&sealed), Some("inv-2"));
        assert_eq!((next_start.privacy, next_start.why), (true, Why::AllHaveKey));

        // No stop at all (the power went): `recover` credits it as the clean
        // stop would have, but only when the journal's run before this one
        // is inv-1. Another run since (an unmanaged daemon), or no word from
        // the journal, leaves the record as it was.
        assert_eq!(on.pairings.unfinished_run(), Some("inv-1"));
        assert_eq!(sealed.unfinished_run(), None);
        assert_eq!(recover(&s, on.pairings.clone(), Some("inv-1")), sealed);
        for last in [Some("inv-unmanaged"), None] {
            let kept = recover(&s, on.pairings.clone(), last);
            assert_eq!(kept, on.pairings);
            let next = decide_for_invocation(Choice::Automatic, NIXOS, &s, Some(&kept), Some("inv-2"));
            assert_eq!((next.privacy, next.why), (false, Why::EarlierPairings));
        }
        // A run that started with privacy off never vouches for anything.
        let off = Pairings { privacy: Some(false), ..on.pairings.clone() };
        assert_eq!(off.unfinished_run(), None);
        assert_eq!(recover(&s, off.clone(), Some("inv-1")), off);

        // Replacing adapter A's IRK invalidates the previously credited bond,
        // and even a clean finish during a privacy-on run MUST NOT credit that
        // same LTK bond under the new IRK.
        identity_with(&s, A, "FFEEDDCCBBAA99887766554433221100");
        let rotated_sealed = seal(&s, Some(&next_start.pairings), Some(true), Some("inv-2"));
        assert!(rotated_sealed.keyed.is_empty());
        assert_eq!(rotated_sealed.unkeyed.len(), 1);
        let rotated = decide_for_invocation(Choice::Automatic, NIXOS, &s, Some(&rotated_sealed), Some("inv-3"));
        assert_eq!((rotated.privacy, rotated.why), (false, Why::EarlierPairings));
        // Restore A's IRK so we can test adapter B independently.
        identity(&s, A);

        // Creating an adapter's FIRST IRK while an existing unkeyed bond sits
        // on that adapter must NEVER credit that pre-existing bond at finish!
        keyboard(&s, B, K2);
        let before_first_irk = decide_for_invocation(Choice::On, NIXOS, &s, Some(&next_start.pairings), Some("inv-4"));
        assert!(before_first_irk.unkeyed_devices.as_deref().unwrap().contains(&"F4:4E:FD:2A:03:6F".to_owned()));
        // BlueZ creates B's first identity key while running with Privacy=device.
        identity(&s, B);
        let after_first_irk = seal(&s, Some(&before_first_irk.pairings), Some(true), Some("inv-4"));
        let check_first_irk =
            decide_for_invocation(Choice::Automatic, NIXOS, &s, Some(&after_first_irk), Some("inv-5"));
        assert_eq!((check_first_irk.privacy, check_first_irk.why), (false, Why::EarlierPairings));

        // Malformed IRK on adapter B leaves a genuinely new bond on B unkeyed even inside `seal`.
        identity_with(&s, B, "0011");
        keyboard(&s, B, K3);
        let bad_irk_sealed = seal(&s, Some(&next_start.pairings), Some(true), Some("inv-2"));
        let bad_irk = decide_for_invocation(Choice::Automatic, NIXOS, &s, Some(&bad_irk_sealed), Some("inv-6"));
        assert_eq!((bad_irk.privacy, bad_irk.why), (false, Why::EarlierPairings));
        let _ = std::fs::remove_dir_all(&s);
    }

    #[test]
    fn incomplete_scan_never_persists_positive_baseline() {
        let s = storage("incomplete");
        // A malformed LE key group or short key causes le_pairings to fail.
        device(&s, A, "F4:4E:FD:2A:03:6F", "[LongTermKey]\nKey=AABB\n");
        assert!(le_pairings(&s).is_err());
        let explicit = decide_for_invocation(Choice::Automatic, "[General]\nPrivacy=device\n", &s, None, Some("inv-1"));
        assert_eq!((explicit.privacy, explicit.why), (true, Why::System));
        assert_eq!(explicit.pairings.privacy, None);
        assert_eq!(explicit.pairings.invocation_id, None);
        assert_eq!(explicit.unkeyed_devices, None);
        assert_eq!(explicit.known_devices, None);
        let _ = std::fs::remove_dir_all(&s);
    }

    #[test]
    fn fingerprint_is_invariant_to_formatting_case_and_prefers_peripheral_ltk() {
        let s1 = storage("fp1");
        let s2 = storage("fp2");
        let s3 = storage("fp3");
        device(&s1, A, "11:22:33:44:55:66", &format!("[LongTermKey]\nKey={K0}\n[PeripheralLongTermKey]\nKey={K1}\n"));
        device(
            &s2,
            A,
            "11:22:33:44:55:66",
            &format!("[SlaveLongTermKey]\nKey = {}\n[LongTermKey]\nKey = {}\n", K1.to_lowercase(), K0.to_lowercase()),
        );
        // When both PeripheralLongTermKey and SlaveLongTermKey appear, BlueZ prefers
        // PeripheralLongTermKey regardless of order.
        device(
            &s3,
            A,
            "11:22:33:44:55:66",
            &format!("[PeripheralLongTermKey]\nKey={K1}\n[SlaveLongTermKey]\nKey={K2}\n[LongTermKey]\nKey={K0}\n"),
        );
        assert_eq!(le_pairings(&s1).unwrap(), le_pairings(&s2).unwrap());
        assert_eq!(le_pairings(&s1).unwrap(), le_pairings(&s3).unwrap());
        let _ = std::fs::remove_dir_all(&s1);
        let _ = std::fs::remove_dir_all(&s2);
        let _ = std::fs::remove_dir_all(&s3);
    }

    #[test]
    fn glib_key_file_trailing_space_encoding_and_syntax_errors() {
        assert_eq!(parse_system_privacy("[General]\nPrivacy=device \n"), Ok(Some(false)));
        assert_eq!(parse_system_privacy("[General]\nPrivacy = device\n"), Ok(Some(true)));
        assert_eq!(parse_system_privacy("[General]\nPrivacy=\\sdevice\n"), Ok(Some(false)));
        assert_eq!(parse_system_privacy("[General]\nEncoding=UTF-8\nPrivacy=device\n"), Ok(Some(true)));
        assert!(parse_system_privacy("[General]\nEncoding=ISO-8859-1\nPrivacy=device\n").is_err());
        assert!(parse_system_privacy("Privacy=device\n").is_err());
        assert!(parse_system_privacy("[General\nPrivacy=device\n").is_err());
    }

    #[test]
    fn special_files_and_symlinks_fail_scan_without_hanging() {
        let s = storage("special");
        let dev_dir = s.join(A).join("11:22:33:44:55:66");
        std::fs::create_dir_all(&dev_dir).unwrap();
        let fifo = dev_dir.join("info");
        let c_fifo = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: valid NUL-terminated path for mkfifo.
        assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
        assert!(le_pairings(&s).is_err());
        let _ = std::fs::remove_file(&fifo);
        // Symlinked info is rejected too.
        let real = s.join("real-info");
        std::fs::write(&real, format!("[LongTermKey]\nKey={K0}\n")).unwrap();
        std::os::unix::fs::symlink(&real, &fifo).unwrap();
        assert!(le_pairings(&s).is_err());
        let _ = std::fs::remove_dir_all(&s);
    }

    #[test]
    fn status_detects_in_place_edits_repairs_root_only_updates_and_forgotten_keyboards() {
        let s = storage("status-edges");
        let paths = Paths {
            managed: s.join("managed"),
            choice: s.join("choice"),
            running: s.join("state.toml"),
            main_conf: s.join("main.conf"),
        };
        std::fs::write(&paths.managed, "").unwrap();
        let initial = "[General]\nPrivacy=off\n";
        std::fs::write(&paths.main_conf, initial).unwrap();
        let now = std::fs::canonicalize(&paths.main_conf).unwrap().display().to_string();
        let r = Running {
            privacy: false,
            why: Why::System,
            choice: Choice::Automatic,
            main_conf: now.clone(),
            main_conf_hash: Some(content_hash(initial)),
            invocation_id: None,
            unkeyed_devices: Some(Vec::new()),
            unkeyed_adapters: Some(Vec::new()),
            known_devices: Some(Vec::new()),
        };
        std::fs::write(&paths.running, r.to_toml()).unwrap();
        assert_eq!(Status::read_from(&paths).unwrap().restart, None);

        // In-place edit of readable main.conf from off to on triggers Update + warning.
        std::fs::write(&paths.main_conf, "[General]\nPrivacy=device\n").unwrap();
        let edited = Status::read_from(&paths).unwrap();
        assert_eq!((edited.restart, edited.system), (Some(Restart::Update), Some(true)));
        assert!(edited.restart_turns_on());

        // In-place edit to invalid UTF-8 or malformed GKeyFile still triggers Update + conservative warning.
        std::fs::write(&paths.main_conf, b"# caf\xe9\n[General]\nPrivacy=device\n").unwrap();
        let non_utf8 = Status::read_from(&paths).unwrap();
        assert_eq!(non_utf8.restart, Some(Restart::Update));
        assert!(non_utf8.system_unknown);
        assert!(non_utf8.restart_turns_on());
        std::fs::write(&paths.main_conf, "[General\nPrivacy=device\n").unwrap();
        let malformed = Status::read_from(&paths).unwrap();
        assert_eq!(malformed.restart, Some(Restart::Update));
        assert!(malformed.system_unknown);
        assert!(malformed.restart_turns_on());
        std::fs::write(&paths.main_conf, "[General]\nPrivacy=device\n").unwrap();

        // In-place repair while running Why::Unprepared offers Restart::Update.
        let r_unprep = Running {
            privacy: false,
            why: Why::Unprepared,
            choice: Choice::Automatic,
            main_conf: now.clone(),
            main_conf_hash: None,
            invocation_id: None,
            unkeyed_devices: None,
            unkeyed_adapters: None,
            known_devices: None,
        };
        std::fs::write(&paths.running, r_unprep.to_toml()).unwrap();
        let repaired = Status::read_from(&paths).unwrap();
        assert_eq!(repaired.restart, Some(Restart::Update));

        // Unprepared because a write failed (a full disk, say), main.conf read
        // fine: a restart would fail the same way, so none is offered, until
        // main.conf itself changes.
        let main_conf_now = std::fs::read_to_string(&paths.main_conf).unwrap();
        let r_unwritten = Running { main_conf_hash: Some(content_hash(&main_conf_now)), ..r_unprep.clone() };
        assert!(!r_unwritten.main_conf_unread() && r_unprep.main_conf_unread());
        std::fs::write(&paths.running, r_unwritten.to_toml()).unwrap();
        let unwritten = Status::read_from(&paths).unwrap();
        assert_eq!(unwritten.restart, None);
        assert!(!unwritten.restart_turns_on());
        std::fs::write(&paths.main_conf, "[General]\nPrivacy=off\n").unwrap();
        assert_eq!(Status::read_from(&paths).unwrap().restart, Some(Restart::Update));
        std::fs::write(&paths.main_conf, &main_conf_now).unwrap();

        // Root-only/unreadable updated main.conf (different canonical path) must warn when old mode was off.
        std::fs::write(&paths.running, r.to_toml()).unwrap();
        let new_conf = s.join("new-main.conf");
        std::fs::write(&new_conf, b"# caf\xe9\n[General]\nPrivacy=device\n").unwrap();
        let paths_updated = Paths { main_conf: new_conf, ..paths.clone() };
        let updated = Status::read_from(&paths_updated).unwrap();
        assert_eq!(updated.restart, Some(Restart::Update));
        assert!(updated.system_unknown);
        assert!(updated.restart_turns_on());

        // Forgetting the last unkeyed keyboard offers restart under Choice::Automatic
        // ONLY when the unkeyed adapter is still present AND no new device has paired since startup.
        let r_auto = Running {
            privacy: false,
            why: Why::EarlierPairings,
            choice: Choice::Automatic,
            main_conf: now,
            main_conf_hash: Some(content_hash(NIXOS)),
            invocation_id: None,
            unkeyed_devices: Some(vec!["F4:4E:FD:2A:03:6F".into()]),
            unkeyed_adapters: Some(vec![A.into()]),
            known_devices: Some(vec!["F4:4E:FD:2A:03:6F".into()]),
        };
        let still_paired = Status::new(Some(r_auto.clone()), Choice::Automatic, None, None)
            .with_live_state(&[A], &["F4:4E:FD:2A:03:6F"]);
        assert_eq!(still_paired.restart, None);
        let unplugged_adapter =
            Status::new(Some(r_auto.clone()), Choice::Automatic, None, None).with_live_state(&[B], &[]);
        assert_eq!(unplugged_adapter.restart, None);
        let new_device = Status::new(Some(r_auto.clone()), Choice::Automatic, None, None)
            .with_live_state(&[A], &["11:22:33:44:55:66"]);
        assert_eq!(new_device.restart, None);
        let forgotten = Status::new(Some(r_auto), Choice::Automatic, None, None).with_live_state(&[A], &[]);
        assert_eq!((forgotten.restart, forgotten.next()), (Some(Restart::Choice), Some(true)));
        let _ = std::fs::remove_dir_all(&s);
    }
}

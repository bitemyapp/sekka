//! LG webOS TV control over the local network: DRM EDID HDMI port detection,
//! SSDP discovery, ARP MAC lookup, Wake-on-LAN, and a self-contained RFC 6455
//! WebSocket + LG webOS SSAP client (`wss://<ip>:3001` with `ws://<ip>:3000`
//! fallback).
//!
//! No external WebSocket crate is needed: `rustls`, `rustls-pki-types` and
//! `base64` are already in Aizome's workspace lockfile, and SHA-1 for the
//! WebSocket handshake is implemented inline.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Default LG webOS SSAP ports: modern webOS 6+/22+ requires TLS on 3001,
/// older webOS 3–5 serves plain WebSocket on 3000.
pub const WSS_PORT: u16 = 3001;
pub const WS_PORT: u16 = 3000;

/// RFC 6455 §1.3 WebSocket handshake GUID.
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Maximum WebSocket frame/message size accepted from a TV (2 MiB).
const MAX_WS_PAYLOAD: usize = 2 * 1024 * 1024;
/// Maximum HTTP upgrade header block size (16 KiB).
const MAX_HTTP_HEADERS: usize = 16 * 1024;
/// Maximum SSDP device description XML size (64 KiB).
const MAX_SSDP_XML: u64 = 64 * 1024;

/// How long to keep retrying SSAP connection while a TV wakes out of standby
/// (or while the host's network link finishes coming up after boot/resume).
const WAKE_RETRY_WINDOW: Duration = Duration::from_secs(15);
const WAKE_RETRY_DELAY: Duration = Duration::from_millis(750);
/// Re-send Wake-on-LAN periodically while waiting for the TV's SSAP port so
/// cold-boot link bring-up or dropped UDP packets still wake the television.
const WOL_RETRY_INTERVAL: Duration = Duration::from_secs(2);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(2500);
const IO_TIMEOUT: Duration = Duration::from_secs(4);
/// How long pairing waits for someone to click Accept on the TV screen.
const PAIR_TIMEOUT: Duration = Duration::from_secs(60);
/// Default cooldown between automatic wake & switch attempts.
pub const COOLDOWN: Duration = Duration::from_secs(9);

/// Private greeter-owned copy of the paired LG webOS TV configuration
/// (`0600 greeter:greeter`), written only by `aizome-greeter --serve-tv-config`.
pub const GREETER_TV_PATH: &str = "/var/lib/aizome-greeter/lg-tv.json";
/// Socket-activated channel (`aizome-greeter-tv.socket`) used by Chanoma to
/// publish LG TV pairing updates to the unprivileged greeter service.
pub const GREETER_TV_SOCKET: &str = "/run/aizome/greeter-tv.sock";
/// Maximum serialized [`SavedTv`] payload accepted over [`GREETER_TV_SOCKET`].
pub const MAX_SAVED_TV_BYTES: usize = 4096;

/// Minimal LG webOS permissions needed for power and HDMI input switching.
const SSAP_PERMISSIONS: &[&str] =
    &["LAUNCH", "CONTROL_POWER", "READ_POWER_STATE", "READ_CURRENT_CHANNEL", "READ_INSTALLED_APPS", "CONTROL_INPUT_TV"];

// ---------------------------------------------------------------------------
// DRM EDID detection
// ---------------------------------------------------------------------------

/// An LG display identified from a connected DRM output's EDID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdidLgTv {
    /// Monitor product name descriptor (for example `"LG TV SSCR2"`), if present.
    pub name: Option<String>,
    /// CEC physical address nibbles `A.B.C.D` from the HDMI 1.4 VSDB.
    pub physical_address: Option<[u8; 4]>,
    /// TV HDMI input number (`1..=4`) inferred from the physical address's top nibble.
    pub hdmi_input: Option<u8>,
}

impl EdidLgTv {
    /// Formatted CEC physical address (`"2.0.0.0"`), if present.
    pub fn physical_address_str(&self) -> Option<String> {
        let [a, b, c, d] = self.physical_address?;
        Some(format!("{a}.{b}.{c}.{d}"))
    }
}

/// Parse an EDID blob; returns `Some` only for an LG Electronics (`GSM`,
/// manufacturer ID `0x1e 0x6d`) display, with its HDMI input if a CEA-861
/// HDMI 1.4 Vendor-Specific Data Block (`03 0c 00 <AB> <CD>`) is present.
pub fn parse_lg_edid(bytes: &[u8]) -> Option<EdidLgTv> {
    const HEADER: [u8; 8] = [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00];
    if bytes.len() < 128 || bytes[..8] != HEADER {
        return None;
    }
    // Manufacturer ID bytes 8..10: `G` (7), `S` (19), `M` (13) -> 0x1e6d.
    if bytes[8] != 0x1e || bytes[9] != 0x6d {
        return None;
    }
    let name = edid_monitor_name(bytes);
    let ext_count = usize::from(bytes[126]);
    let mut physical_address = None;
    let mut hdmi_input = None;

    for ext_idx in 0..ext_count {
        let start = 128 * (1 + ext_idx);
        let Some(ext) = bytes.get(start..start + 128) else { break };
        // CEA-861 / CTA-861 extension block tag.
        if ext[0] != 0x02 {
            continue;
        }
        let dtd = usize::from(ext[2]);
        if !(4..=127).contains(&dtd) {
            continue;
        }
        let mut pos = 4;
        while pos < dtd {
            let hdr = ext[pos];
            let tag = (hdr >> 5) & 0x07;
            let len = usize::from(hdr & 0x1f);
            let payload_start = pos + 1;
            let payload_end = payload_start + len;
            if payload_end > dtd {
                break;
            }
            let payload = &ext[payload_start..payload_end];
            // Tag 3 = Vendor-Specific Data Block; OUI 0x000C03 (LE: 03 0c 00) = HDMI 1.4.
            if tag == 3 && payload.len() >= 5 && payload[..3] == [0x03, 0x0c, 0x00] {
                let ab = payload[3];
                let cd = payload[4];
                let a = (ab >> 4) & 0x0f;
                let b = ab & 0x0f;
                let c = (cd >> 4) & 0x0f;
                let d = cd & 0x0f;
                physical_address = Some([a, b, c, d]);
                hdmi_input = (1..=4).contains(&a).then_some(a);
                break;
            }
            pos = payload_end;
        }
        if physical_address.is_some() {
            break;
        }
    }

    Some(EdidLgTv { name, physical_address, hdmi_input })
}

/// Extract the Display Product Name descriptor (`00 00 00 FC`) from an EDID base block.
fn edid_monitor_name(base: &[u8]) -> Option<String> {
    for offset in [54usize, 72, 90, 108] {
        let desc = base.get(offset..offset + 18)?;
        if desc[..4] == [0x00, 0x00, 0x00, 0xfc] {
            let raw = &desc[5..18];
            let end = raw.iter().position(|&b| b == b'\n' || b == 0).unwrap_or(raw.len());
            let s = String::from_utf8_lossy(&raw[..end]).trim().to_owned();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

/// Scan `/sys/class/drm/card*-*/edid` for a connected LG display.
pub fn detect_edid() -> Option<EdidLgTv> {
    detect_edid_from(Path::new("/sys/class/drm"))
}

/// Scan `drm_dir` (`card*-*/edid`) for a connected LG display.
pub fn detect_edid_from(drm_dir: &Path) -> Option<EdidLgTv> {
    let entries = std::fs::read_dir(drm_dir).ok()?;
    let mut dirs: Vec<_> = entries
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let s = name.to_string_lossy();
            s.starts_with("card") && s.contains('-')
        })
        .collect();
    dirs.sort_by_key(|e| e.file_name());

    let mut fallback = None;
    for entry in dirs {
        let dir = entry.path();
        let status_path = dir.join("status");
        if let Ok(status) = std::fs::read_to_string(&status_path)
            && status.trim() != "connected"
        {
            continue;
        }
        let Ok(edid) = std::fs::read(dir.join("edid")) else { continue };
        if edid.is_empty() {
            continue;
        }
        if let Some(tv) = parse_lg_edid(&edid) {
            if tv.hdmi_input.is_some() {
                return Some(tv);
            }
            if fallback.is_none() {
                fallback = Some(tv);
            }
        }
    }
    fallback
}

// ---------------------------------------------------------------------------
// MAC addresses, /proc/net/arp, and Wake-on-LAN
// ---------------------------------------------------------------------------

/// Parse a MAC address (`aa:bb:cc:dd:ee:ff`, `aa-bb-cc-dd-ee-ff`, or
/// `aabbccddeeff`), rejecting all-zero and broadcast addresses.
pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let trimmed = s.trim();
    let hex_bytes: Vec<u8> = if trimmed.contains(':') || trimmed.contains('-') {
        let sep = if trimmed.contains(':') { ':' } else { '-' };
        let parts: Vec<&str> = trimmed.split(sep).collect();
        if parts.len() != 6 || parts.iter().any(|p| p.len() != 2) {
            return None;
        }
        parts.into_iter().map(|p| u8::from_str_radix(p, 16).ok()).collect::<Option<Vec<u8>>>()?
    } else if trimmed.len() == 12 {
        (0..12).step_by(2).map(|i| u8::from_str_radix(&trimmed[i..i + 2], 16).ok()).collect::<Option<Vec<u8>>>()?
    } else {
        return None;
    };
    let mac: [u8; 6] = hex_bytes.try_into().ok()?;
    if mac == [0; 6] || mac == [0xff; 6] {
        return None;
    }
    Some(mac)
}

/// Canonical lowercase colon-separated MAC string (`aa:bb:cc:dd:ee:ff`).
pub fn format_mac(mac: [u8; 6]) -> String {
    format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", mac[0], mac[1], mac[2], mac[3], mac[4], mac[5])
}

/// Build a standard 102-byte Wake-on-LAN magic packet (`6 × 0xFF` + `16 × MAC`).
pub fn wol_magic_packet(mac: [u8; 6]) -> [u8; 102] {
    let mut pkt = [0u8; 102];
    pkt[..6].fill(0xff);
    for i in 0..16 {
        pkt[6 + i * 6..6 + (i + 1) * 6].copy_from_slice(&mac);
    }
    pkt
}

/// Parse `/proc/net/arp` contents and return the normalized MAC for `target_ip`.
pub fn parse_proc_arp(contents: &str, target_ip: &str) -> Option<String> {
    let target = target_ip.trim();
    if target.is_empty() {
        return None;
    }
    for line in contents.lines().skip(1) {
        let mut cols = line.split_whitespace();
        let ip = cols.next()?;
        let _hw_type = cols.next()?;
        let flags = cols.next()?;
        let hw_addr = cols.next()?;
        if ip != target {
            continue;
        }
        // Flags 0x0 = incomplete ARP entry; 0x2 = complete, 0x6 = complete+perm.
        if flags == "0x0" {
            continue;
        }
        if let Some(mac) = parse_mac(hw_addr) {
            return Some(format_mac(mac));
        }
    }
    None
}

/// Look up `ip`'s MAC address in Linux's `/proc/net/arp`.
pub fn lookup_arp_mac(ip: &str) -> Option<String> {
    let contents = std::fs::read_to_string("/proc/net/arp").ok()?;
    parse_proc_arp(&contents, ip)
}

/// Derive the directed IPv4 subnet broadcast address for `target` from the
/// host's active IPv4 interfaces (`getifaddrs`).
fn subnet_broadcast_for(target: Ipv4Addr) -> Option<Ipv4Addr> {
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs allocates a linked list freed by freeifaddrs below.
    if unsafe { libc::getifaddrs(&mut ifap) } != 0 || ifap.is_null() {
        return None;
    }
    let mut found = None;
    let target_bits = u32::from(target);
    let mut cur = ifap;
    while !cur.is_null() {
        // SAFETY: `cur` is a valid node in the list returned by getifaddrs.
        let ifa = unsafe { &*cur };
        let up = (ifa.ifa_flags & libc::IFF_UP as u32) != 0;
        let loopback = (ifa.ifa_flags & libc::IFF_LOOPBACK as u32) != 0;
        if up && !loopback && !ifa.ifa_addr.is_null() && !ifa.ifa_netmask.is_null() {
            // SAFETY: checking sa_family before casting to sockaddr_in.
            let family = unsafe { (*ifa.ifa_addr).sa_family };
            let mask_family = unsafe { (*ifa.ifa_netmask).sa_family };
            if i32::from(family) == libc::AF_INET && i32::from(mask_family) == libc::AF_INET {
                let addr_in = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
                let mask_in = unsafe { &*(ifa.ifa_netmask as *const libc::sockaddr_in) };
                let ip = u32::from_be(addr_in.sin_addr.s_addr);
                let mask = u32::from_be(mask_in.sin_addr.s_addr);
                if mask != 0 && mask != u32::MAX && (ip & mask) == (target_bits & mask) {
                    let bcast = (ip & mask) | !mask;
                    found = Some(Ipv4Addr::from(bcast));
                    break;
                }
            }
        }
        cur = ifa.ifa_next;
    }
    // SAFETY: frees the list allocated by getifaddrs.
    unsafe { libc::freeifaddrs(ifap) };
    found
}

/// Broadcast a Wake-on-LAN magic packet burst over UDP port 9 (3 packets spaced
/// 250 ms apart) to `255.255.255.255:9` and, if derivable, the target subnet's
/// directed broadcast address.
pub fn send_wol(mac: [u8; 6], ip: Option<Ipv4Addr>) -> Result<(), String> {
    let mut targets = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), 9)];
    if let Some(bcast) = ip.and_then(subnet_broadcast_for)
        && bcast != Ipv4Addr::BROADCAST
    {
        targets.push(SocketAddr::new(IpAddr::V4(bcast), 9));
    }
    send_wol_burst(mac, &targets, 3, Duration::from_millis(250))
}

fn send_wol_burst(mac: [u8; 6], targets: &[SocketAddr], count: usize, spacing: Duration) -> Result<(), String> {
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("WOL socket: {e}"))?;
    sock.set_broadcast(true).map_err(|e| format!("WOL broadcast: {e}"))?;
    let pkt = wol_magic_packet(mac);
    let mut sent = 0usize;
    let mut last_err = None;
    for i in 0..count {
        for &dest in targets {
            match sock.send_to(&pkt, dest) {
                Ok(_) => sent += 1,
                Err(e) => last_err = Some(e),
            }
        }
        if i + 1 < count && !spacing.is_zero() {
            std::thread::sleep(spacing);
        }
    }
    if sent == 0 {
        return Err(format!(
            "sending Wake-on-LAN failed: {}",
            last_err.map_or_else(|| "no destinations".into(), |e| e.to_string())
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// SSDP Discovery
// ---------------------------------------------------------------------------

/// An LG webOS TV discovered on the LAN via SSDP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredTv {
    pub ip: String,
    pub name: String,
    pub mac: Option<String>,
}

impl DiscoveredTv {
    pub fn display_name(&self) -> &str {
        if self.name.trim().is_empty() { &self.ip } else { self.name.trim() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SsdpHit {
    ip: IpAddr,
    location: Option<String>,
    server: String,
    st: String,
    usn: String,
    wakeup_mac: Option<String>,
}

impl SsdpHit {
    fn looks_like_lg(&self) -> bool {
        let hay = format!("{} {} {}", self.st, self.usn, self.server).to_ascii_lowercase();
        hay.contains("lge-com") || hay.contains("webos") || hay.contains("lge ") || hay.contains("lge/")
    }

    fn maybe_renderer(&self) -> bool {
        let hay = format!("{} {}", self.st, self.usn).to_ascii_lowercase();
        hay.contains("mediarenderer") || hay.contains("rootdevice")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct DeviceDesc {
    friendly_name: Option<String>,
    model_name: Option<String>,
    manufacturer: Option<String>,
}

impl DeviceDesc {
    fn is_lg(&self) -> bool {
        let check = |o: &Option<String>| {
            o.as_deref().is_some_and(|s| {
                let l = s.to_ascii_lowercase();
                l.contains("lg electronics") || l.contains("lge") || l.contains("webos") || l.starts_with("[lg]")
            })
        };
        check(&self.manufacturer) || check(&self.friendly_name) || check(&self.model_name)
    }

    fn best_name(&self) -> Option<String> {
        self.friendly_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| self.model_name.as_deref().map(str::trim).filter(|s| !s.is_empty()))
            .map(str::to_owned)
    }
}

/// Parse an SSDP HTTP-like UDP response.
fn parse_ssdp_response(raw: &str, peer: IpAddr) -> Option<SsdpHit> {
    let mut lines = raw.lines();
    let status = lines.next()?.trim();
    if !status.starts_with("HTTP/1.") || !status.contains(" 200") {
        return None;
    }
    let mut location = None;
    let mut server = String::new();
    let mut st = String::new();
    let mut usn = String::new();
    let mut wakeup_mac = None;
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            break;
        }
        let Some((name, val)) = line.split_once(':') else { continue };
        let val = val.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "location" => location = Some(val.to_owned()),
            "server" => server = val.to_owned(),
            "st" => st = val.to_owned(),
            "usn" => usn = val.to_owned(),
            "wakeup" => wakeup_mac = parse_wakeup_mac(val),
            _ => {}
        }
    }
    Some(SsdpHit { ip: peer, location, server, st, usn, wakeup_mac })
}

/// Parse `MAC=aa:bb:cc:dd:ee:ff;Timeout=10` from an SSDP `WAKEUP` header.
fn parse_wakeup_mac(val: &str) -> Option<String> {
    for part in val.split(';') {
        if let Some((k, v)) = part.split_once('=')
            && k.trim().eq_ignore_ascii_case("mac")
            && let Some(mac) = parse_mac(v)
        {
            return Some(format_mac(mac));
        }
    }
    None
}

/// Parse UPnP device description XML (`LOCATION` response) using `roxmltree`.
fn parse_device_xml(xml: &str) -> Option<DeviceDesc> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let mut desc = DeviceDesc::default();
    for node in doc.descendants() {
        if !node.is_element() {
            continue;
        }
        let Some(text) = node.text().map(str::trim).filter(|s| !s.is_empty()) else { continue };
        match node.tag_name().name() {
            "friendlyName" if desc.friendly_name.is_none() => desc.friendly_name = Some(text.to_owned()),
            "modelName" if desc.model_name.is_none() => desc.model_name = Some(text.to_owned()),
            "manufacturer" if desc.manufacturer.is_none() => desc.manufacturer = Some(text.to_owned()),
            _ => {}
        }
    }
    Some(desc)
}

/// Validate that a UPnP `LOCATION` URL is plain HTTP pointing at the same peer
/// IP that answered SSDP, preventing a spoofed packet from triggering requests
/// to arbitrary hosts.
fn location_matches_peer(location: &str, peer: IpAddr) -> bool {
    let Some(rest) = location.strip_prefix("http://") else { return false };
    let authority = rest.split('/').next().unwrap_or("");
    let host = if let Some(h) = authority.strip_prefix('[') {
        h.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    host.parse::<IpAddr>().ok() == Some(peer)
}

fn fetch_device_xml(agent: &ureq::Agent, location: &str, peer: IpAddr) -> Option<DeviceDesc> {
    if !location_matches_peer(location, peer) {
        return None;
    }
    let resp = agent.get(location).call().ok()?;
    if resp.status() != 200 {
        return None;
    }
    let xml = resp.into_body().with_config().limit(MAX_SSDP_XML).read_to_string().ok()?;
    parse_device_xml(&xml)
}

/// Discover LG webOS TVs on the local network using SSDP `M-SEARCH`.
pub fn discover_tvs(timeout: Duration) -> Result<Vec<DiscoveredTv>, String> {
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("SSDP bind: {e}"))?;
    sock.set_read_timeout(Some(Duration::from_millis(200))).map_err(|e| format!("SSDP timeout: {e}"))?;
    let mcast: SocketAddr = "239.255.255.250:1900".parse().expect("valid multicast addr");
    let targets =
        ["urn:lge-com:service:webos-second-screen:1", "urn:schemas-upnp-org:device:MediaRenderer:1", "ssdp:all"];
    let send_queries = |sock: &UdpSocket| {
        for st in targets {
            let msg = format!(
                "M-SEARCH * HTTP/1.1\r\n\
                 HOST: 239.255.255.250:1900\r\n\
                 MAN: \"ssdp:discover\"\r\n\
                 MX: 2\r\n\
                 ST: {st}\r\n\
                 \r\n"
            );
            let _ = sock.send_to(msg.as_bytes(), mcast);
        }
    };

    let start = Instant::now();
    send_queries(&sock);
    let mut resent = false;
    let mut hits: BTreeMap<IpAddr, SsdpHit> = BTreeMap::new();
    let mut buf = [0u8; 4096];

    while start.elapsed() < timeout {
        if !resent && timeout >= Duration::from_millis(600) && start.elapsed() >= Duration::from_millis(400) {
            send_queries(&sock);
            resent = true;
        }
        match sock.recv_from(&mut buf) {
            Ok((n, peer)) => {
                let raw = String::from_utf8_lossy(&buf[..n]);
                let Some(hit) = parse_ssdp_response(&raw, peer.ip()) else { continue };
                if !hit.looks_like_lg() && !hit.maybe_renderer() {
                    continue;
                }
                // Prefer an explicitly LG-tagged response over a generic MediaRenderer one.
                let replace = match hits.get(&peer.ip()) {
                    None => true,
                    Some(prev) => {
                        (!prev.looks_like_lg() && hit.looks_like_lg())
                            || (prev.location.is_none() && hit.location.is_some())
                            || (prev.wakeup_mac.is_none() && hit.wakeup_mac.is_some())
                    }
                };
                if replace {
                    hits.insert(peer.ip(), hit);
                }
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            Err(e) => {
                log::debug!("chanoma: webos SSDP recv: {e}");
                break;
            }
        }
    }

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(1500)))
        .timeout_connect(Some(Duration::from_millis(1000)))
        .http_status_as_error(false)
        .build()
        .into();

    let mut found = Vec::new();
    for (ip, hit) in hits {
        let desc = hit.location.as_deref().and_then(|loc| fetch_device_xml(&agent, loc, ip));
        let confirmed_lg = hit.looks_like_lg() || desc.as_ref().is_some_and(DeviceDesc::is_lg);
        if !confirmed_lg {
            continue;
        }
        let ip_str = ip.to_string();
        let name = desc.and_then(|d| d.best_name()).unwrap_or_else(|| format!("LG webOS TV ({ip_str})"));
        let mac = hit.wakeup_mac.or_else(|| lookup_arp_mac(&ip_str));
        found.push(DiscoveredTv { ip: ip_str, name, mac });
    }
    found.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.ip.cmp(&b.ip)));
    Ok(found)
}

// ---------------------------------------------------------------------------
// Pure-Rust SHA-1 (FIPS 180-4) for RFC 6455 Sec-WebSocket-Accept
// ---------------------------------------------------------------------------

/// Compute a 20-byte SHA-1 digest (used solely for RFC 6455 WebSocket handshake).
pub(crate) fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity((data.len() + 9 + 63) & !63);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC_u32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[4 * i..4 * (i + 1)].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Compute `Sec-WebSocket-Accept` from `Sec-WebSocket-Key` per RFC 6455 §1.3.
pub(crate) fn ws_accept_key(client_key: &str) -> String {
    let mut input = Vec::with_capacity(client_key.len() + WS_GUID.len());
    input.extend_from_slice(client_key.trim().as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    BASE64.encode(sha1(&input))
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    // SAFETY: getrandom fills `out` up to `N` bytes.
    let n = unsafe { libc::getrandom(out.as_mut_ptr().cast(), N, 0) };
    if n != N as isize {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let digest = sha1(format!("{t}:{:p}", &out).as_bytes());
        for (dst, src) in out.iter_mut().zip(digest.iter().cycle()) {
            *dst = *src;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// TLS verifier scoped strictly to LAN LG webOS TVs
// ---------------------------------------------------------------------------

/// Accepts the local LG webOS TV's self-signed TLS certificate on port 3001
/// while still verifying TLS handshake signatures via `ring`.
///
/// Strictly scoped to LG webOS LAN WebSocket connections created by this module.
#[derive(Debug)]
struct LanTvCertVerifier {
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl LanTvCertVerifier {
    fn new() -> LanTvCertVerifier {
        LanTvCertVerifier { provider: Arc::new(rustls::crypto::ring::default_provider()) }
    }
}

impl ServerCertVerifier for LanTvCertVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

fn lan_tv_tls_config() -> Result<Arc<ClientConfig>, String> {
    let verifier = Arc::new(LanTvCertVerifier::new());
    let cfg = ClientConfig::builder_with_provider(verifier.provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS versions: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

// ---------------------------------------------------------------------------
// RFC 6455 WebSocket Client (wss + ws)
// ---------------------------------------------------------------------------

const OP_CONT: u8 = 0x0;
const OP_TEXT: u8 = 0x1;
const OP_BIN: u8 = 0x2;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RawFrame {
    pub fin: bool,
    pub opcode: u8,
    pub payload: Vec<u8>,
}

/// Encode a single RFC 6455 frame. Client frames MUST set `mask = Some(key)`.
pub(crate) fn encode_frame(fin: bool, opcode: u8, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
    let mut out = Vec::with_capacity(14 + payload.len());
    out.push((if fin { 0x80 } else { 0 }) | (opcode & 0x0f));
    let mask_bit = if mask.is_some() { 0x80 } else { 0 };
    if payload.len() < 126 {
        out.push(mask_bit | payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        out.push(mask_bit | 126);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        out.push(mask_bit | 127);
        out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    if let Some(key) = mask {
        out.extend_from_slice(&key);
        for (i, &b) in payload.iter().enumerate() {
            out.push(b ^ key[i % 4]);
        }
    } else {
        out.extend_from_slice(payload);
    }
    out
}

/// Decode one RFC 6455 frame from `reader`.
pub(crate) fn decode_frame(reader: &mut impl Read) -> io::Result<RawFrame> {
    let mut hdr = [0u8; 2];
    reader.read_exact(&mut hdr)?;
    let fin = (hdr[0] & 0x80) != 0;
    let opcode = hdr[0] & 0x0f;
    let masked = (hdr[1] & 0x80) != 0;
    let len_code = hdr[1] & 0x7f;
    let len: usize = match len_code {
        0..=125 => usize::from(len_code),
        126 => {
            let mut ext = [0u8; 2];
            reader.read_exact(&mut ext)?;
            usize::from(u16::from_be_bytes(ext))
        }
        _ => {
            let mut ext = [0u8; 8];
            reader.read_exact(&mut ext)?;
            let raw = u64::from_be_bytes(ext);
            usize::try_from(raw).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "frame too large"))?
        }
    };
    if len > MAX_WS_PAYLOAD {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "WebSocket frame exceeds size limit"));
    }
    let mask = if masked {
        let mut key = [0u8; 4];
        reader.read_exact(&mut key)?;
        Some(key)
    } else {
        None
    };
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    if let Some(key) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= key[i % 4];
        }
    }
    Ok(RawFrame { fin, opcode, payload })
}

enum Transport {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Transport {
    fn set_read_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        match self {
            Transport::Plain(s) => s.set_read_timeout(dur),
            Transport::Tls(s) => s.sock.set_read_timeout(dur),
        }
    }

    fn set_write_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        match self {
            Transport::Plain(s) => s.set_write_timeout(dur),
            Transport::Tls(s) => s.sock.set_write_timeout(dur),
        }
    }
}

impl Read for Transport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Transport::Plain(s) => s.read(buf),
            Transport::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Transport {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Transport::Plain(s) => s.write(buf),
            Transport::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Transport::Plain(s) => s.flush(),
            Transport::Tls(s) => s.flush(),
        }
    }
}

/// Buffered reader wrapper around [`Transport`] so bytes arriving in the same
/// TCP segment as the HTTP 101 response are never discarded.
struct BufferedTransport {
    inner: Transport,
    buf: Vec<u8>,
    pos: usize,
}

impl BufferedTransport {
    fn new(inner: Transport) -> BufferedTransport {
        BufferedTransport { inner, buf: Vec::new(), pos: 0 }
    }

    fn read_http_headers(&mut self) -> io::Result<String> {
        let mut tmp = [0u8; 1024];
        loop {
            if let Some(idx) = find_header_end(&self.buf[self.pos..]) {
                let end = self.pos + idx + 4;
                let head = String::from_utf8_lossy(&self.buf[self.pos..end]).into_owned();
                self.pos = end;
                if self.pos == self.buf.len() {
                    self.buf.clear();
                    self.pos = 0;
                }
                return Ok(head);
            }
            if self.buf.len().saturating_sub(self.pos) >= MAX_HTTP_HEADERS {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "HTTP upgrade headers too large"));
            }
            let n = self.inner.read(&mut tmp)?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "EOF during WebSocket handshake"));
            }
            self.buf.extend_from_slice(&tmp[..n]);
        }
    }
}

impl Read for BufferedTransport {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.buf.len() {
            let avail = &self.buf[self.pos..];
            let n = avail.len().min(out.len());
            out[..n].copy_from_slice(&avail[..n]);
            self.pos += n;
            if self.pos == self.buf.len() {
                self.buf.clear();
                self.pos = 0;
            }
            return Ok(n);
        }
        self.inner.read(out)
    }
}

impl Write for BufferedTransport {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WsMessage {
    Text(String),
    Close,
}

pub(crate) struct WsClient {
    io: BufferedTransport,
}

impl WsClient {
    fn connect_transport(
        transport: Transport,
        host_header: &str,
        io_timeout: Duration,
    ) -> Result<WsClient, WebOsError> {
        transport.set_read_timeout(Some(io_timeout)).map_err(|e| WebOsError::Connect(format!("read timeout: {e}")))?;
        transport
            .set_write_timeout(Some(io_timeout))
            .map_err(|e| WebOsError::Connect(format!("write timeout: {e}")))?;

        let mut io = BufferedTransport::new(transport);
        let nonce = random_bytes::<16>();
        let key = BASE64.encode(nonce);
        let req = format!(
            "GET / HTTP/1.1\r\n\
             Host: {host_header}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             \r\n"
        );
        io.write_all(req.as_bytes()).map_err(|e| WebOsError::Connect(format!("handshake write: {e}")))?;
        io.flush().map_err(|e| WebOsError::Connect(format!("handshake flush: {e}")))?;

        let headers = io.read_http_headers().map_err(|e| WebOsError::Connect(format!("handshake read: {e}")))?;
        verify_upgrade_response(&headers, &key)?;
        Ok(WsClient { io })
    }

    pub(crate) fn connect_ws(
        addr: SocketAddr,
        connect_timeout: Duration,
        io_timeout: Duration,
    ) -> Result<WsClient, WebOsError> {
        let tcp = TcpStream::connect_timeout(&addr, connect_timeout)
            .map_err(|e| WebOsError::Connect(format!("{addr}: {e}")))?;
        let _ = tcp.set_nodelay(true);
        Self::connect_transport(Transport::Plain(tcp), &addr.to_string(), io_timeout)
    }

    pub(crate) fn connect_wss(
        addr: SocketAddr,
        connect_timeout: Duration,
        io_timeout: Duration,
    ) -> Result<WsClient, WebOsError> {
        let tcp = TcpStream::connect_timeout(&addr, connect_timeout)
            .map_err(|e| WebOsError::Connect(format!("{addr}: {e}")))?;
        let _ = tcp.set_nodelay(true);
        tcp.set_read_timeout(Some(io_timeout)).map_err(|e| WebOsError::Connect(e.to_string()))?;
        tcp.set_write_timeout(Some(io_timeout)).map_err(|e| WebOsError::Connect(e.to_string()))?;
        let cfg = lan_tv_tls_config().map_err(WebOsError::Connect)?;
        let server_name = ServerName::IpAddress(addr.ip().into());
        let conn =
            ClientConnection::new(cfg, server_name).map_err(|e| WebOsError::Connect(format!("TLS init: {e}")))?;
        let tls = StreamOwned::new(conn, tcp);
        Self::connect_transport(Transport::Tls(Box::new(tls)), &addr.to_string(), io_timeout)
    }

    /// Connect to an LG webOS TV: tries `wss://<ip>:3001` first and falls back
    /// to `ws://<ip>:3000`.
    pub(crate) fn connect_tv(
        ip: IpAddr,
        connect_timeout: Duration,
        io_timeout: Duration,
    ) -> Result<WsClient, WebOsError> {
        let wss_addr = SocketAddr::new(ip, WSS_PORT);
        match Self::connect_wss(wss_addr, connect_timeout, io_timeout) {
            Ok(client) => Ok(client),
            Err(wss_err) => {
                log::debug!("chanoma: webos wss://{wss_addr} failed ({wss_err}); trying ws on {WS_PORT}");
                let ws_addr = SocketAddr::new(ip, WS_PORT);
                Self::connect_ws(ws_addr, connect_timeout, io_timeout)
                    .map_err(|ws_err| WebOsError::Connect(format!("wss ({wss_err}) and ws ({ws_err}) both failed")))
            }
        }
    }

    pub(crate) fn set_read_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        self.io.inner.set_read_timeout(dur)
    }

    pub(crate) fn send_text(&mut self, text: &str) -> Result<(), WebOsError> {
        let mask = random_bytes::<4>();
        let frame = encode_frame(true, OP_TEXT, text.as_bytes(), Some(mask));
        self.io.write_all(&frame).map_err(|e| WebOsError::Protocol(format!("write text: {e}")))?;
        self.io.flush().map_err(|e| WebOsError::Protocol(format!("flush text: {e}")))
    }

    pub(crate) fn send_close(&mut self) {
        let mask = random_bytes::<4>();
        let frame = encode_frame(true, OP_CLOSE, &1000u16.to_be_bytes(), Some(mask));
        let _ = self.io.write_all(&frame);
        let _ = self.io.flush();
    }

    fn send_pong(&mut self, payload: &[u8]) -> Result<(), WebOsError> {
        let mask = random_bytes::<4>();
        let frame = encode_frame(true, OP_PONG, payload, Some(mask));
        self.io.write_all(&frame).map_err(|e| WebOsError::Protocol(format!("write pong: {e}")))?;
        self.io.flush().map_err(|e| WebOsError::Protocol(format!("flush pong: {e}")))
    }

    /// Read the next message, replying to Pings and reassembling fragmented frames.
    /// Returns `Ok(None)` on read timeout (`WouldBlock`/`TimedOut`).
    pub(crate) fn read_message(&mut self) -> Result<Option<WsMessage>, WebOsError> {
        let mut frag_opcode: Option<u8> = None;
        let mut data: Vec<u8> = Vec::new();
        loop {
            let frame = match decode_frame(&mut self.io) {
                Ok(f) => f,
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    if frag_opcode.is_none() {
                        return Ok(None);
                    }
                    return Err(WebOsError::Timeout);
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(Some(WsMessage::Close)),
                Err(e) => return Err(WebOsError::Protocol(format!("frame read: {e}"))),
            };
            match frame.opcode {
                OP_PING => self.send_pong(&frame.payload)?,
                OP_PONG => {}
                OP_CLOSE => {
                    self.send_close();
                    return Ok(Some(WsMessage::Close));
                }
                OP_TEXT | OP_BIN => {
                    if frame.fin {
                        if frame.opcode == OP_TEXT {
                            let s = String::from_utf8(frame.payload)
                                .map_err(|e| WebOsError::Protocol(format!("invalid UTF-8: {e}")))?;
                            return Ok(Some(WsMessage::Text(s)));
                        }
                        continue;
                    }
                    frag_opcode = Some(frame.opcode);
                    data.clear();
                    data.extend_from_slice(&frame.payload);
                }
                OP_CONT => {
                    let Some(op) = frag_opcode else {
                        return Err(WebOsError::Protocol("unexpected continuation frame".into()));
                    };
                    if data.len() + frame.payload.len() > MAX_WS_PAYLOAD {
                        return Err(WebOsError::Protocol("fragmented message exceeds size limit".into()));
                    }
                    data.extend_from_slice(&frame.payload);
                    if frame.fin {
                        frag_opcode = None;
                        if op == OP_TEXT {
                            let s = String::from_utf8(std::mem::take(&mut data))
                                .map_err(|e| WebOsError::Protocol(format!("invalid UTF-8: {e}")))?;
                            return Ok(Some(WsMessage::Text(s)));
                        }
                        data.clear();
                    }
                }
                other => {
                    return Err(WebOsError::Protocol(format!("unsupported opcode 0x{other:x}")));
                }
            }
        }
    }
}

fn verify_upgrade_response(headers: &str, client_key: &str) -> Result<(), WebOsError> {
    let mut lines = headers.split("\r\n");
    let status = lines.next().unwrap_or("");
    if !(status.starts_with("HTTP/1.1 101") || status.starts_with("HTTP/1.0 101")) {
        return Err(WebOsError::Protocol(format!("unexpected WebSocket HTTP status: {status}")));
    }
    let mut upgrade_ok = false;
    let mut conn_ok = false;
    let mut accept = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, val)) = line.split_once(':') else { continue };
        let val = val.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "upgrade" => upgrade_ok = val.eq_ignore_ascii_case("websocket"),
            "connection" => conn_ok = val.to_ascii_lowercase().contains("upgrade"),
            "sec-websocket-accept" => accept = Some(val.to_owned()),
            _ => {}
        }
    }
    if !upgrade_ok || !conn_ok {
        return Err(WebOsError::Protocol("missing Upgrade/Connection headers in 101 response".into()));
    }
    let want = ws_accept_key(client_key);
    if accept.as_deref() != Some(want.as_str()) {
        return Err(WebOsError::Protocol("Sec-WebSocket-Accept mismatch".into()));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// LG webOS SSAP Client
// ---------------------------------------------------------------------------

/// Errors returned by LG webOS pairing and wake/switch operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebOsError {
    InvalidAddress(String),
    Connect(String),
    Protocol(String),
    Rejected(String),
    PairingExpired,
    Timeout,
    Cancelled,
}

impl fmt::Display for WebOsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WebOsError::InvalidAddress(s) => write!(f, "invalid TV IP address: {s}"),
            WebOsError::Connect(s) => write!(f, "could not connect to TV: {s}"),
            WebOsError::Protocol(s) => write!(f, "TV protocol error: {s}"),
            WebOsError::Rejected(s) => write!(f, "{s}"),
            WebOsError::PairingExpired => write!(f, "TV pairing expired — pair the LG TV again in Settings"),
            WebOsError::Timeout => write!(f, "timed out waiting for the TV"),
            WebOsError::Cancelled => write!(f, "cancelled"),
        }
    }
}

/// Parameters for waking and switching a paired LG webOS TV.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub ip: String,
    pub mac: Option<String>,
    pub client_key: String,
    pub hdmi_input: u8,
}

/// Result of pairing with an LG webOS TV.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairResult {
    pub ip: String,
    pub mac: Option<String>,
    pub client_key: String,
}

/// Result of a wake & switch request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchOutcome {
    AlreadyOnInput(u8),
    Switched(u8),
}

#[derive(Clone, Copy, Debug)]
enum Endpoint {
    Tv(IpAddr),
    #[cfg(test)]
    Plain(SocketAddr),
}

impl Endpoint {
    fn connect(self, connect_timeout: Duration, io_timeout: Duration) -> Result<WsClient, WebOsError> {
        match self {
            Endpoint::Tv(ip) => WsClient::connect_tv(ip, connect_timeout, io_timeout),
            #[cfg(test)]
            Endpoint::Plain(addr) => WsClient::connect_ws(addr, connect_timeout, io_timeout),
        }
    }
}

fn register_message(id: &str, client_key: Option<&str>) -> String {
    let mut payload = json!({
        "forcePairing": false,
        "pairingType": "PROMPT",
        "manifest": {
            "manifestVersion": 1,
            "appVersion": "1.1",
            "signed": {
                "created": "20140509",
                "appId": "org.aizome.chanoma",
                "vendorId": "org.aizome",
                "localizedAppNames": {
                    "": "Chanoma"
                },
                "localizedVendorNames": {
                    "": "Aizome"
                },
                "serial": "2f930e2d2cfe083771f68e4fe7bb07"
            },
            "permissions": SSAP_PERMISSIONS,
        }
    });
    if let Some(key) = client_key.map(str::trim).filter(|k| !k.is_empty())
        && let Some(obj) = payload.as_object_mut()
    {
        obj.insert("client-key".into(), Value::String(key.to_owned()));
    }
    json!({
        "id": id,
        "type": "register",
        "payload": payload,
    })
    .to_string()
}

fn ssap_request(
    ws: &mut WsClient,
    id: &str,
    uri: &str,
    payload: Option<Value>,
    timeout: Duration,
) -> Result<Value, WebOsError> {
    let mut msg = json!({
        "id": id,
        "type": "request",
        "uri": uri,
    });
    if let Some(p) = payload
        && let Some(obj) = msg.as_object_mut()
    {
        obj.insert("payload".into(), p);
    }
    ws.send_text(&msg.to_string())?;
    let deadline = Instant::now() + timeout;
    let _ = ws.set_read_timeout(Some(Duration::from_millis(250)));
    while Instant::now() < deadline {
        match ws.read_message()? {
            Some(WsMessage::Text(text)) => {
                let val: Value =
                    serde_json::from_str(&text).map_err(|e| WebOsError::Protocol(format!("invalid SSAP JSON: {e}")))?;
                if val.get("id").and_then(Value::as_str) == Some(id) {
                    return Ok(val);
                }
            }
            Some(WsMessage::Close) => {
                return Err(WebOsError::Protocol("TV closed the connection".into()));
            }
            None => {}
        }
    }
    Err(WebOsError::Timeout)
}

/// Pair with an LG webOS TV at `ip` using `PROMPT` pairing.
///
/// Calls `on_prompt` as soon as the TV confirms the pairing dialog is shown on
/// screen, then waits until the user accepts, declines, cancels, or times out.
pub fn pair(ip: &str, cancel: &AtomicBool, on_prompt: impl FnMut()) -> Result<PairResult, WebOsError> {
    let ip_addr: IpAddr = ip.trim().parse().map_err(|_| WebOsError::InvalidAddress(ip.to_owned()))?;
    let mut res = pair_at(Endpoint::Tv(ip_addr), &ip_addr.to_string(), cancel, PAIR_TIMEOUT, on_prompt)?;
    // After a live LAN TCP connection, Linux's ARP cache has the TV's MAC.
    res.mac = lookup_arp_mac(&res.ip);
    Ok(res)
}

fn pair_at(
    endpoint: Endpoint,
    ip_str: &str,
    cancel: &AtomicBool,
    wait_timeout: Duration,
    mut on_prompt: impl FnMut(),
) -> Result<PairResult, WebOsError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(WebOsError::Cancelled);
    }
    let mut ws = endpoint.connect(CONNECT_TIMEOUT, IO_TIMEOUT)?;
    ws.send_text(&register_message("reg_0", None))?;
    let _ = ws.set_read_timeout(Some(Duration::from_millis(250)));
    let deadline = Instant::now() + wait_timeout;
    let mut prompted = false;

    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            ws.send_close();
            return Err(WebOsError::Cancelled);
        }
        match ws.read_message()? {
            Some(WsMessage::Text(text)) => {
                let val: Value =
                    serde_json::from_str(&text).map_err(|e| WebOsError::Protocol(format!("invalid SSAP JSON: {e}")))?;
                let ty = val.get("type").and_then(Value::as_str).unwrap_or("");
                match ty {
                    "response" => {
                        if !prompted {
                            prompted = true;
                            on_prompt();
                        }
                    }
                    "registered" => {
                        let key = val
                            .get("payload")
                            .and_then(|p| p.get("client-key"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|k| !k.is_empty())
                            .ok_or_else(|| WebOsError::Protocol("TV registered without client-key".into()))?
                            .to_owned();
                        ws.send_close();
                        return Ok(PairResult { ip: ip_str.to_owned(), mac: None, client_key: key });
                    }
                    "error" => {
                        let err_msg = val.get("error").and_then(Value::as_str).unwrap_or("pairing declined");
                        ws.send_close();
                        let friendly = if err_msg.contains("403") || err_msg.to_ascii_lowercase().contains("reject") {
                            "Pairing was declined on the TV".to_owned()
                        } else {
                            format!("TV rejected pairing: {err_msg}")
                        };
                        return Err(WebOsError::Rejected(friendly));
                    }
                    _ => {}
                }
            }
            Some(WsMessage::Close) => {
                return Err(WebOsError::Rejected("TV closed the connection before pairing completed".into()));
            }
            None => {}
        }
    }
    ws.send_close();
    Err(WebOsError::Timeout)
}

/// Wake the paired LG TV (via Wake-on-LAN if MAC is known) and switch it to
/// `target.hdmi_input` if it is not already displaying that HDMI input.
pub fn wake_and_switch(target: &Target) -> Result<SwitchOutcome, WebOsError> {
    let ip_addr: IpAddr = target.ip.trim().parse().map_err(|_| WebOsError::InvalidAddress(target.ip.clone()))?;
    let wol_mac = target.mac.as_deref().and_then(parse_mac);
    let ipv4 = match ip_addr {
        IpAddr::V4(v4) => Some(v4),
        IpAddr::V6(_) => None,
    };
    let send_wol_once = || {
        if let Some(mac) = wol_mac
            && let Err(e) = send_wol(mac, ipv4)
        {
            log::warn!("webos: WOL to {} failed: {e}", target.ip);
        }
    };
    send_wol_once();
    wake_and_switch_with_wol(
        Endpoint::Tv(ip_addr),
        target,
        WAKE_RETRY_WINDOW,
        WAKE_RETRY_DELAY,
        WOL_RETRY_INTERVAL,
        send_wol_once,
    )
}

#[cfg(test)]
fn wake_and_switch_at(
    endpoint: Endpoint,
    target: &Target,
    retry_window: Duration,
    retry_delay: Duration,
) -> Result<SwitchOutcome, WebOsError> {
    wake_and_switch_with_wol(endpoint, target, retry_window, retry_delay, Duration::from_secs(3600), || {})
}

fn wake_and_switch_with_wol(
    endpoint: Endpoint,
    target: &Target,
    retry_window: Duration,
    retry_delay: Duration,
    wol_interval: Duration,
    mut on_wol_retry: impl FnMut(),
) -> Result<SwitchOutcome, WebOsError> {
    if target.client_key.trim().is_empty() {
        return Err(WebOsError::PairingExpired);
    }
    let hdmi = target.hdmi_input.clamp(1, 4);
    let connect_deadline = Instant::now() + retry_window;
    let mut last_wol = Instant::now();
    let mut ws = loop {
        match endpoint.connect(CONNECT_TIMEOUT, IO_TIMEOUT) {
            Ok(client) => break client,
            Err(e) => {
                let now = Instant::now();
                if now >= connect_deadline {
                    return Err(e);
                }
                if now.saturating_duration_since(last_wol) >= wol_interval {
                    on_wol_retry();
                    last_wol = now;
                }
                std::thread::sleep(retry_delay);
            }
        }
    };

    // 1. Register using saved client-key (must NOT pop up a prompt).
    ws.send_text(&register_message("reg_0", Some(&target.client_key)))?;
    let reg_deadline = Instant::now() + Duration::from_secs(5);
    let _ = ws.set_read_timeout(Some(Duration::from_millis(250)));
    loop {
        if Instant::now() >= reg_deadline {
            ws.send_close();
            return Err(WebOsError::Timeout);
        }
        match ws.read_message()? {
            Some(WsMessage::Text(text)) => {
                let val: Value =
                    serde_json::from_str(&text).map_err(|e| WebOsError::Protocol(format!("invalid SSAP JSON: {e}")))?;
                match val.get("type").and_then(Value::as_str).unwrap_or("") {
                    "registered" => break,
                    "response" => {
                        // Asking for PROMPT despite a client-key means the key is no longer accepted.
                        if val.get("payload").and_then(|p| p.get("pairingType")).and_then(Value::as_str).is_some() {
                            ws.send_close();
                            return Err(WebOsError::PairingExpired);
                        }
                    }
                    "error" => {
                        ws.send_close();
                        return Err(WebOsError::PairingExpired);
                    }
                    _ => {}
                }
            }
            Some(WsMessage::Close) => {
                return Err(WebOsError::Protocol("TV closed connection during registration".into()));
            }
            None => {}
        }
    }

    // 2. Best-effort screen wake for OLED Screen-Off / Always Ready standby.
    match ssap_request(
        &mut ws,
        "req_1",
        "ssap://com.webos.service.tvpower/power/turnOnScreen",
        None,
        Duration::from_secs(2),
    ) {
        Ok(resp) if resp.get("type").and_then(Value::as_str) == Some("error") => {
            log::debug!("chanoma: webos turnOnScreen unsupported or ignored: {resp}");
        }
        Ok(_) => {}
        Err(e) => {
            log::debug!("chanoma: webos turnOnScreen ignored: {e}");
        }
    }

    // 3. Check current foreground app to avoid redundant HDMI switching.
    let target_app = format!("com.webos.app.hdmi{hdmi}");
    let target_input = format!("HDMI_{hdmi}");
    if let Ok(fg) = ssap_request(
        &mut ws,
        "req_2",
        "ssap://com.webos.applicationManager/getForegroundAppInfo",
        None,
        Duration::from_secs(3),
    ) && fg.get("type").and_then(Value::as_str) == Some("response")
    {
        let app_id = fg.get("payload").and_then(|p| p.get("appId")).and_then(Value::as_str).unwrap_or("");
        if app_id.eq_ignore_ascii_case(&target_app) {
            ws.send_close();
            return Ok(SwitchOutcome::AlreadyOnInput(hdmi));
        }
    }

    // 4. Switch input via tv/switchInput, falling back to system.launcher/launch.
    let switch_resp = ssap_request(
        &mut ws,
        "req_3",
        "ssap://tv/switchInput",
        Some(json!({ "inputId": target_input })),
        Duration::from_secs(3),
    );
    let switched_ok = switch_resp.as_ref().is_ok_and(ssap_response_ok);
    if !switched_ok {
        let launch_resp = ssap_request(
            &mut ws,
            "req_4",
            "ssap://system.launcher/launch",
            Some(json!({ "id": target_app })),
            Duration::from_secs(3),
        )?;
        if !ssap_response_ok(&launch_resp) {
            let err =
                launch_resp.get("error").and_then(Value::as_str).unwrap_or("could not switch HDMI input").to_owned();
            ws.send_close();
            return Err(WebOsError::Rejected(err));
        }
    }

    ws.send_close();
    Ok(SwitchOutcome::Switched(hdmi))
}

fn ssap_response_ok(resp: &Value) -> bool {
    if resp.get("type").and_then(Value::as_str) != Some("response") {
        return false;
    }
    resp.get("payload").and_then(|p| p.get("returnValue")).and_then(Value::as_bool) != Some(false)
}

// ---------------------------------------------------------------------------
// Debounced single-worker controller
// ---------------------------------------------------------------------------

/// Coordinates automatic and manual LG webOS wake/switch calls so rapid event
/// bursts never pile up background sockets.
pub struct Controller {
    in_flight: Arc<AtomicBool>,
    last_attempt: Option<Instant>,
    cooldown: Duration,
}

impl Default for Controller {
    fn default() -> Controller {
        Controller::new(COOLDOWN)
    }
}

impl Controller {
    pub fn new(cooldown: Duration) -> Controller {
        Controller { in_flight: Arc::new(AtomicBool::new(false)), last_attempt: None, cooldown }
    }

    pub fn is_busy(&self) -> bool {
        self.in_flight.load(Ordering::Acquire)
    }

    /// Spawn a background `wake_and_switch` worker if none is in flight and
    /// (unless `force` is true) the cooldown has elapsed. Returns `true` if a
    /// worker was started.
    pub fn trigger(
        &mut self,
        target: Target,
        force: bool,
        on_done: impl FnOnce(Result<SwitchOutcome, WebOsError>) + Send + 'static,
    ) -> bool {
        let now = Instant::now();
        if !force && self.last_attempt.is_some_and(|t| now.duration_since(t) < self.cooldown) {
            return false;
        }
        if self.in_flight.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return false;
        }
        self.last_attempt = Some(now);
        let flag = self.in_flight.clone();
        let spawned = std::thread::Builder::new().name("aizome-webos".into()).spawn(move || {
            struct Guard(Arc<AtomicBool>);
            impl Drop for Guard {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }
            let _guard = Guard(flag);
            let res = wake_and_switch(&target);
            on_done(res);
        });
        if spawned.is_err() {
            self.in_flight.store(false, Ordering::Release);
            return false;
        }
        true
    }
}

// ---------------------------------------------------------------------------
// Persisted LG TV target shared with the login screen
// ---------------------------------------------------------------------------

/// Serialized LG webOS TV pairing record synced from Chanoma to the login
/// screen's private state (`/var/lib/aizome-greeter/lg-tv.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedTv {
    pub enabled: bool,
    pub ip: String,
    pub mac: String,
    pub name: String,
    pub client_key: String,
    pub hdmi_input: u8,
}

impl SavedTv {
    pub fn is_paired(&self) -> bool {
        !self.ip.trim().is_empty() && !self.client_key.trim().is_empty()
    }

    /// Normalize and validate fields before persisting to greeter state.
    /// An unpaired or disabled record returns `Ok(None)` so callers know to
    /// clear the greeter's copy (dropping any saved `client_key`).
    pub fn validated(&self) -> Result<Option<SavedTv>, String> {
        if !self.enabled || !self.is_paired() {
            return Ok(None);
        }
        let ip_str = self.ip.trim();
        let addr: Ipv4Addr = ip_str.parse().map_err(|_| format!("invalid TV IPv4 address: {ip_str}"))?;
        if addr.is_unspecified() || addr.is_broadcast() {
            return Err(format!("invalid TV IPv4 address: {ip_str}"));
        }
        let mac_str = self.mac.trim();
        let mac = if mac_str.is_empty() {
            String::new()
        } else {
            let parsed = parse_mac(mac_str).ok_or_else(|| format!("invalid TV MAC address: {mac_str}"))?;
            format_mac(parsed)
        };
        let key = self.client_key.trim();
        if key.is_empty() || key.len() > 256 || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("invalid LG webOS client key".into());
        }
        let name: String = self.name.trim().chars().filter(|c| !c.is_control()).take(128).collect();
        Ok(Some(SavedTv {
            enabled: true,
            ip: addr.to_string(),
            mac,
            name,
            client_key: key.to_owned(),
            hdmi_input: self.hdmi_input.clamp(1, 4),
        }))
    }

    /// Convert an enabled, valid record into a wake/switch [`Target`].
    pub fn to_target(&self) -> Option<Target> {
        let valid = self.validated().ok()??;
        Some(Target {
            ip: valid.ip,
            mac: (!valid.mac.is_empty()).then_some(valid.mac),
            client_key: valid.client_key,
            hdmi_input: valid.hdmi_input,
        })
    }

    /// Read and validate a [`SavedTv`] file (`None` if absent, disabled, or invalid).
    pub fn load(path: &Path) -> Option<SavedTv> {
        let bytes = std::fs::read(path).ok()?;
        if bytes.len() > MAX_SAVED_TV_BYTES {
            log::warn!("webos: ignoring oversized config {}", path.display());
            return None;
        }
        let parsed: SavedTv = serde_json::from_slice(&bytes).ok()?;
        match parsed.validated() {
            Ok(v) => v,
            Err(e) => {
                log::warn!("webos: ignoring invalid config {}: {e}", path.display());
                None
            }
        }
    }

    /// Atomically write a validated [`SavedTv`] with mode `0600` (refusing symlinks),
    /// or remove `path` when disabled/unpaired.
    pub fn write_or_remove(&self, path: &Path) -> io::Result<()> {
        let valid = self.validated().map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let Some(clean) = valid else {
            return match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            };
        };
        if let Ok(meta) = std::fs::symlink_metadata(path)
            && meta.file_type().is_symlink()
        {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "refusing to overwrite symlink"));
        }
        let parent = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent dir"))?;
        std::fs::create_dir_all(parent)?;
        let json = serde_json::to_vec(&clean).map_err(io::Error::other)?;
        let tmp = parent.join(format!(".lg-tv.json.tmp.{}", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)?;
        f.write_all(&json)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    }
}

/// Publish `tv` to the login screen's socket-activated helper ([`GREETER_TV_SOCKET`]).
pub fn publish_greeter_tv(tv: &SavedTv) -> Result<(), String> {
    publish_greeter_tv_to(Path::new(GREETER_TV_SOCKET), tv)
}

/// Publish `tv` to a specific greeter sync Unix socket path.
pub fn publish_greeter_tv_to(socket: &Path, tv: &SavedTv) -> Result<(), String> {
    let payload = serde_json::to_vec(tv).map_err(|e| format!("serialize: {e}"))?;
    let mut stream = UnixStream::connect(socket).map_err(|e| format!("connect {}: {e}", socket.display()))?;
    let timeout = Some(Duration::from_secs(2));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    stream.write_all(&payload).map_err(|e| format!("write: {e}"))?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let mut reply = String::new();
    let _ = stream.take(256).read_to_string(&mut reply);
    let trimmed = reply.trim();
    if trimmed == "ok" {
        Ok(())
    } else if trimmed.is_empty() {
        Err("greeter TV helper closed without reply".into())
    } else {
        Err(trimmed.to_owned())
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Build a spec-compliant, checksum-valid 256-byte EDID matching an LG TV
    /// (`GSM` = `0x1e 0x6d`, product name `"LG TV SSCR2"`) with a CEA-861 rev 3
    /// extension block carrying an HDMI 1.4 VSDB (`03 0c 00 <ab> <cd>`).
    fn lg_tv_sscr2_edid(ab: u8, cd: u8) -> [u8; 256] {
        let mut edid = [0u8; 256];
        // VESA EDID 1.3 base block.
        edid[0..8].copy_from_slice(&[0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]);
        // Manufacturer ID: GSM (LG Electronics) = 0x1e6d.
        edid[8] = 0x1e;
        edid[9] = 0x6d;
        // Product code 0x0001 (LE), serial, week/year, version 1.3.
        edid[10] = 0x01;
        edid[11] = 0x00;
        edid[16] = 0x01;
        edid[17] = 0x22;
        edid[18] = 0x01;
        edid[19] = 0x03;
        edid[20] = 0x80; // digital input
        edid[21] = 0xa0; // 160 cm
        edid[22] = 0x5a; // 90 cm
        edid[23] = 0x78; // gamma 2.2
        edid[24] = 0x0a;
        // Descriptor 1 (offset 54): 3840x2160@60 detailed timing stub.
        edid[54..56].copy_from_slice(&[0x08, 0xe8]);
        // Descriptor 2 (offset 72): Display Product Name = "LG TV SSCR2\n ".
        edid[72..77].copy_from_slice(&[0x00, 0x00, 0x00, 0xfc, 0x00]);
        edid[77..90].copy_from_slice(b"LG TV SSCR2\n ");
        // Extension flag: 1 CEA-861 block follows.
        edid[126] = 0x01;
        // Base block checksum.
        let sum0: u8 = edid[..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        edid[127] = 0u8.wrapping_sub(sum0);

        // CEA-861 rev 3 extension block at offset 128.
        let ext = &mut edid[128..256];
        ext[0] = 0x02; // CEA-861 tag
        ext[1] = 0x03; // revision 3
        // Data Block Collection starting at byte 4:
        // Video Data Block (tag 2, len 4): 4 VICs.
        ext[4] = (2 << 5) | 4;
        ext[5..9].copy_from_slice(&[0x61, 0x60, 0x10, 0x1f]);
        // Audio Data Block (tag 1, len 3).
        ext[9] = (1 << 5) | 3;
        ext[10..13].copy_from_slice(&[0x09, 0x07, 0x07]);
        // Speaker Allocation Data Block (tag 4, len 3).
        ext[13] = (4 << 5) | 3;
        ext[14..17].copy_from_slice(&[0x01, 0x00, 0x00]);
        // HDMI 1.4 Vendor-Specific Data Block (tag 3, len 7): OUI 03 0c 00 + physical addr AB CD + flags.
        ext[17] = (3 << 5) | 7;
        ext[18..25].copy_from_slice(&[0x03, 0x0c, 0x00, ab, cd, 0x38, 0x3c]);
        // HDMI Forum VSDB (tag 3, len 7): OUI d8 5d c4 (should NOT confuse HDMI 1.4 parser).
        ext[25] = (3 << 5) | 7;
        ext[26..33].copy_from_slice(&[0xd8, 0x5d, 0xc4, 0x01, 0x78, 0x80, 0x03]);
        // DTD offset = 33.
        ext[2] = 33;
        ext[3] = 0xf1;
        // Extension block checksum.
        let sum1: u8 = ext[..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        ext[127] = 0u8.wrapping_sub(sum1);

        edid
    }

    #[test]
    fn parses_real_lg_tv_sscr2_edid_and_hdmi_port() {
        let edid = lg_tv_sscr2_edid(0x20, 0x00);
        // Verify both blocks have valid VESA/CEA checksums.
        assert_eq!(edid[..128].iter().fold(0u8, |a, &b| a.wrapping_add(b)), 0);
        assert_eq!(edid[128..].iter().fold(0u8, |a, &b| a.wrapping_add(b)), 0);

        let tv = parse_lg_edid(&edid).expect("LG TV detected");
        assert_eq!(tv.name.as_deref(), Some("LG TV SSCR2"));
        assert_eq!(tv.physical_address, Some([2, 0, 0, 0]));
        assert_eq!(tv.physical_address_str().as_deref(), Some("2.0.0.0"));
        assert_eq!(tv.hdmi_input, Some(2));

        // HDMI 1, HDMI 4, and behind an AVR on HDMI 3 (3.1.0.0 -> HDMI 3).
        assert_eq!(parse_lg_edid(&lg_tv_sscr2_edid(0x10, 0x00)).unwrap().hdmi_input, Some(1));
        assert_eq!(parse_lg_edid(&lg_tv_sscr2_edid(0x40, 0x00)).unwrap().hdmi_input, Some(4));
        let avr = parse_lg_edid(&lg_tv_sscr2_edid(0x31, 0x00)).unwrap();
        assert_eq!(avr.physical_address_str().as_deref(), Some("3.1.0.0"));
        assert_eq!(avr.hdmi_input, Some(3));
    }

    #[test]
    fn rejects_non_lg_and_malformed_edids() {
        let mut dell = lg_tv_sscr2_edid(0x20, 0x00);
        // Manufacturer DEL = 0x10ac.
        dell[8] = 0x10;
        dell[9] = 0xac;
        assert_eq!(parse_lg_edid(&dell), None);

        // Truncated or bad header.
        assert_eq!(parse_lg_edid(&[]), None);
        assert_eq!(parse_lg_edid(&dell[..64]), None);
        let mut bad_hdr = lg_tv_sscr2_edid(0x20, 0x00);
        bad_hdr[0] = 0x01;
        assert_eq!(parse_lg_edid(&bad_hdr), None);

        // LG display with malformed CEA extension (length overflows DTD) doesn't panic.
        let mut broken = lg_tv_sscr2_edid(0x20, 0x00);
        broken[128 + 2] = 10; // DTD offset 10
        broken[128 + 4] = (3 << 5) | 31; // length 31 overflows DTD
        let tv = parse_lg_edid(&broken).expect("still recognized as LG base block");
        assert_eq!(tv.hdmi_input, None);
        assert_eq!(tv.physical_address, None);
    }

    #[test]
    fn detect_edid_from_sysfs_fixture_picks_connected_lg_tv() {
        let root = std::env::temp_dir().join(format!("chanoma-edid-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let disc = root.join("card0-HDMI-A-1");
        let conn = root.join("card0-HDMI-A-2");
        std::fs::create_dir_all(&disc).unwrap();
        std::fs::create_dir_all(&conn).unwrap();
        std::fs::write(disc.join("status"), "disconnected\n").unwrap();
        std::fs::write(disc.join("edid"), lg_tv_sscr2_edid(0x10, 0x00)).unwrap();
        std::fs::write(conn.join("status"), "connected\n").unwrap();
        std::fs::write(conn.join("edid"), lg_tv_sscr2_edid(0x20, 0x00)).unwrap();

        let tv = detect_edid_from(&root).expect("found connected LG TV");
        assert_eq!(tv.hdmi_input, Some(2));
        assert_eq!(tv.name.as_deref(), Some("LG TV SSCR2"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mac_parsing_and_wol_magic_packet() {
        let mac = parse_mac("AA:BB:CC:DD:EE:FF").unwrap();
        assert_eq!(mac, [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]);
        assert_eq!(format_mac(mac), "aa:bb:cc:dd:ee:ff");
        assert_eq!(parse_mac("aa-bb-cc-dd-ee-ff"), Some(mac));
        assert_eq!(parse_mac("aabbccddeeff"), Some(mac));
        assert_eq!(parse_mac("00:00:00:00:00:00"), None);
        assert_eq!(parse_mac("ff:ff:ff:ff:ff:ff"), None);
        assert_eq!(parse_mac("aa:bb:cc:dd:ee"), None);
        assert_eq!(parse_mac("zz:bb:cc:dd:ee:ff"), None);

        let pkt = wol_magic_packet(mac);
        assert_eq!(pkt.len(), 102);
        assert_eq!(&pkt[..6], &[0xff; 6]);
        for i in 0..16 {
            assert_eq!(&pkt[6 + i * 6..6 + (i + 1) * 6], &mac);
        }
    }

    #[test]
    fn parses_proc_net_arp() {
        let arp = "\
IP address       HW type     Flags       HW address            Mask     Device
192.168.1.1      0x1         0x2         10:20:30:40:50:60     *        enp3s0
192.168.1.49     0x1         0x0         00:00:00:00:00:00     *        enp3s0
192.168.1.50     0x1         0x2         A8:23:FE:11:22:33     *        enp3s0
192.168.1.51     0x1         0x0         aa:bb:cc:dd:ee:ff     *        enp3s0
";
        assert_eq!(parse_proc_arp(arp, "192.168.1.50").as_deref(), Some("a8:23:fe:11:22:33"));
        assert_eq!(parse_proc_arp(arp, "192.168.1.49"), None);
        assert_eq!(parse_proc_arp(arp, "192.168.1.51"), None, "incomplete ARP entry ignored");
        assert_eq!(parse_proc_arp(arp, "192.168.1.99"), None);
    }

    #[test]
    fn parses_ssdp_response_and_upnp_xml() {
        let raw = "\
HTTP/1.1 200 OK\r\n\
CACHE-CONTROL: max-age=1800\r\n\
LOCATION: http://192.168.1.50:1291/\r\n\
SERVER: Linux/4.9 UPnP/1.0 LGE WebOS TV/1.0\r\n\
ST: urn:lge-com:service:webos-second-screen:1\r\n\
USN: uuid:1234::urn:lge-com:service:webos-second-screen:1\r\n\
WAKEUP: MAC=a8:23:fe:11:22:33;Timeout=10\r\n\
\r\n";
        let peer: IpAddr = "192.168.1.50".parse().unwrap();
        let hit = parse_ssdp_response(raw, peer).unwrap();
        assert!(hit.looks_like_lg());
        assert_eq!(hit.wakeup_mac.as_deref(), Some("a8:23:fe:11:22:33"));
        assert!(location_matches_peer(hit.location.as_deref().unwrap(), peer));
        assert!(!location_matches_peer("http://192.168.1.99:1291/", peer));

        let xml = r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0">
  <device>
    <friendlyName>[LG] webOS TV OLED65C3PUA</friendlyName>
    <manufacturer>LG Electronics</manufacturer>
    <modelName>OLED65C3PUA</modelName>
  </device>
</root>"#;
        let desc = parse_device_xml(xml).unwrap();
        assert!(desc.is_lg());
        assert_eq!(desc.best_name().as_deref(), Some("[LG] webOS TV OLED65C3PUA"));
    }

    #[test]
    fn websocket_accept_key_matches_rfc_6455_vector() {
        // RFC 6455 §1.3 official test vector.
        assert_eq!(ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn websocket_frame_encode_and_decode_round_trip() {
        // Short masked text frame.
        let encoded = encode_frame(true, OP_TEXT, b"hello", Some([0x37, 0xfa, 0x21, 0x3d]));
        let mut cursor = io::Cursor::new(encoded);
        let decoded = decode_frame(&mut cursor).unwrap();
        assert!(decoded.fin);
        assert_eq!(decoded.opcode, OP_TEXT);
        assert_eq!(decoded.payload, b"hello");

        // Medium (126..=65535) unmasked text frame.
        let medium = vec![b'x'; 300];
        let encoded = encode_frame(true, OP_TEXT, &medium, None);
        assert_eq!(encoded[1], 126);
        let decoded = decode_frame(&mut io::Cursor::new(encoded)).unwrap();
        assert_eq!(decoded.payload, medium);

        // Ping and Close frames.
        let ping = encode_frame(true, OP_PING, b"ping", None);
        let decoded = decode_frame(&mut io::Cursor::new(ping)).unwrap();
        assert_eq!((decoded.opcode, decoded.payload.as_slice()), (OP_PING, b"ping".as_slice()));

        let close = encode_frame(true, OP_CLOSE, &1000u16.to_be_bytes(), Some([1, 2, 3, 4]));
        let decoded = decode_frame(&mut io::Cursor::new(close)).unwrap();
        assert_eq!(decoded.opcode, OP_CLOSE);
        assert_eq!(decoded.payload, 1000u16.to_be_bytes());
    }

    /// Minimal loopback RFC 6455 WebSocket server for testing the full SSAP client.
    fn spawn_mock_ssap(
        handler: impl FnOnce(&mut TcpStream) + Send + 'static,
    ) -> (SocketAddr, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            // Read client HTTP upgrade request.
            let mut req = Vec::new();
            let mut buf = [0u8; 512];
            while find_header_end(&req).is_none() {
                let n = stream.read(&mut buf).unwrap();
                assert!(n > 0);
                req.extend_from_slice(&buf[..n]);
            }
            let req_str = String::from_utf8_lossy(&req);
            let client_key = req_str
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim().eq_ignore_ascii_case("sec-websocket-key").then(|| v.trim().to_owned())
                })
                .expect("Sec-WebSocket-Key");
            let accept = ws_accept_key(&client_key);
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Accept: {accept}\r\n\
                 \r\n"
            );
            stream.write_all(resp.as_bytes()).unwrap();
            stream.flush().unwrap();
            handler(&mut stream);
        });
        (addr, handle)
    }

    fn server_read_json(stream: &mut TcpStream) -> Value {
        let frame = decode_frame(stream).unwrap();
        assert_eq!(frame.opcode, OP_TEXT);
        serde_json::from_slice(&frame.payload).unwrap()
    }

    fn server_send_json(stream: &mut TcpStream, val: &Value) {
        let frame = encode_frame(true, OP_TEXT, val.to_string().as_bytes(), None);
        stream.write_all(&frame).unwrap();
        stream.flush().unwrap();
    }

    #[test]
    fn mock_ssap_pairing_succeeds_and_reports_prompt() {
        let (addr, server) = spawn_mock_ssap(|s| {
            let reg = server_read_json(s);
            assert_eq!(reg["type"], "register");
            assert_eq!(reg["payload"]["pairingType"], "PROMPT");
            assert_eq!(reg["payload"]["manifest"]["signed"]["localizedAppNames"][""], "Chanoma");
            assert!(reg["payload"].get("client-key").is_none());
            // First send a Ping to ensure client answers control frames during pairing.
            s.write_all(&encode_frame(true, OP_PING, b"hi", None)).unwrap();
            let pong = decode_frame(s).unwrap();
            assert_eq!((pong.opcode, pong.payload.as_slice()), (OP_PONG, b"hi".as_slice()));
            // Prompt shown on TV, then accepted.
            server_send_json(
                s,
                &json!({"id": "reg_0", "type": "response", "payload": {"pairingType": "PROMPT", "returnValue": true}}),
            );
            server_send_json(
                s,
                &json!({"id": "reg_0", "type": "registered", "payload": {"client-key": "deadbeef1234"}}),
            );
        });

        let cancel = AtomicBool::new(false);
        let mut prompted = false;
        let res = pair_at(Endpoint::Plain(addr), "127.0.0.1", &cancel, Duration::from_secs(5), || {
            prompted = true;
        })
        .unwrap();
        assert!(prompted);
        assert_eq!(res.client_key, "deadbeef1234");
        server.join().unwrap();
    }

    #[test]
    fn mock_ssap_pairing_rejection_returns_friendly_error() {
        let (addr, server) = spawn_mock_ssap(|s| {
            let _ = server_read_json(s);
            server_send_json(s, &json!({"id": "reg_0", "type": "response", "payload": {"pairingType": "PROMPT"}}));
            server_send_json(s, &json!({"id": "reg_0", "type": "error", "error": "403 Error user rejected pairing"}));
        });

        let cancel = AtomicBool::new(false);
        let err = pair_at(Endpoint::Plain(addr), "127.0.0.1", &cancel, Duration::from_secs(5), || {}).unwrap_err();
        assert_eq!(err, WebOsError::Rejected("Pairing was declined on the TV".into()));
        server.join().unwrap();
    }

    #[test]
    fn mock_ssap_wake_skips_switch_when_already_on_target_hdmi() {
        let (addr, server) = spawn_mock_ssap(|s| {
            let reg = server_read_json(s);
            assert_eq!(reg["payload"]["client-key"], "saved-key");
            server_send_json(s, &json!({"id": "reg_0", "type": "registered", "payload": {"client-key": "saved-key"}}));

            let wake = server_read_json(s);
            assert_eq!(wake["uri"], "ssap://com.webos.service.tvpower/power/turnOnScreen");
            // Older TVs return error for turnOnScreen; client must ignore it.
            server_send_json(s, &json!({"id": wake["id"], "type": "error", "error": "404 no such service"}));

            let fg = server_read_json(s);
            assert_eq!(fg["uri"], "ssap://com.webos.applicationManager/getForegroundAppInfo");
            server_send_json(
                s,
                &json!({"id": fg["id"], "type": "response", "payload": {"appId": "com.webos.app.hdmi2", "returnValue": true}}),
            );

            // Client must close without sending switchInput or launch.
            let close = decode_frame(s).unwrap();
            assert_eq!(close.opcode, OP_CLOSE);
        });

        let target = Target { ip: "127.0.0.1".into(), mac: None, client_key: "saved-key".into(), hdmi_input: 2 };
        let out = wake_and_switch_at(Endpoint::Plain(addr), &target, Duration::from_secs(2), Duration::from_millis(50))
            .unwrap();
        assert_eq!(out, SwitchOutcome::AlreadyOnInput(2));
        server.join().unwrap();
    }

    #[test]
    fn mock_ssap_wake_switches_input_and_falls_back_to_launcher() {
        // Case 1: switchInput succeeds directly.
        let (addr1, server1) = spawn_mock_ssap(|s| {
            let _ = server_read_json(s);
            server_send_json(s, &json!({"id": "reg_0", "type": "registered", "payload": {"client-key": "k"}}));
            let wake = server_read_json(s);
            server_send_json(s, &json!({"id": wake["id"], "type": "response", "payload": {"returnValue": true}}));
            let fg = server_read_json(s);
            server_send_json(
                s,
                &json!({"id": fg["id"], "type": "response", "payload": {"appId": "com.webos.app.livetv"}}),
            );
            let sw = server_read_json(s);
            assert_eq!(sw["uri"], "ssap://tv/switchInput");
            assert_eq!(sw["payload"]["inputId"], "HDMI_3");
            server_send_json(s, &json!({"id": sw["id"], "type": "response", "payload": {"returnValue": true}}));
        });
        let target1 = Target { ip: "127.0.0.1".into(), mac: None, client_key: "k".into(), hdmi_input: 3 };
        assert_eq!(
            wake_and_switch_at(Endpoint::Plain(addr1), &target1, Duration::from_secs(2), Duration::from_millis(50))
                .unwrap(),
            SwitchOutcome::Switched(3)
        );
        server1.join().unwrap();

        // Case 2: switchInput fails -> falls back to system.launcher/launch.
        let (addr2, server2) = spawn_mock_ssap(|s| {
            let _ = server_read_json(s);
            server_send_json(s, &json!({"id": "reg_0", "type": "registered", "payload": {"client-key": "k"}}));
            let wake = server_read_json(s);
            server_send_json(s, &json!({"id": wake["id"], "type": "response", "payload": {"returnValue": true}}));
            let fg = server_read_json(s);
            server_send_json(s, &json!({"id": fg["id"], "type": "response", "payload": {"appId": "netflix"}}));
            let sw = server_read_json(s);
            assert_eq!(sw["uri"], "ssap://tv/switchInput");
            server_send_json(s, &json!({"id": sw["id"], "type": "error", "error": "500 unsupported"}));
            let launch = server_read_json(s);
            assert_eq!(launch["uri"], "ssap://system.launcher/launch");
            assert_eq!(launch["payload"]["id"], "com.webos.app.hdmi2");
            server_send_json(s, &json!({"id": launch["id"], "type": "response", "payload": {"returnValue": true}}));
        });
        let target2 = Target { ip: "127.0.0.1".into(), mac: None, client_key: "k".into(), hdmi_input: 2 };
        assert_eq!(
            wake_and_switch_at(Endpoint::Plain(addr2), &target2, Duration::from_secs(2), Duration::from_millis(50))
                .unwrap(),
            SwitchOutcome::Switched(2)
        );
        server2.join().unwrap();
    }

    #[test]
    fn mock_ssap_wake_detects_expired_pairing_key() {
        let (addr, server) = spawn_mock_ssap(|s| {
            let _ = server_read_json(s);
            // TV prompts instead of registering -> saved client-key expired.
            server_send_json(
                s,
                &json!({"id": "reg_0", "type": "response", "payload": {"pairingType": "PROMPT", "returnValue": true}}),
            );
        });
        let target = Target { ip: "127.0.0.1".into(), mac: None, client_key: "stale".into(), hdmi_input: 1 };
        let err = wake_and_switch_at(Endpoint::Plain(addr), &target, Duration::from_secs(2), Duration::from_millis(50))
            .unwrap_err();
        assert_eq!(err, WebOsError::PairingExpired);
        server.join().unwrap();
    }

    #[test]
    fn websocket_client_reassembles_fragmented_text_frames() {
        let (addr, server) = spawn_mock_ssap(|s| {
            let _ = server_read_json(s);
            let msg = r#"{"id":"reg_0","type":"registered","payload":{"client-key":"frag-key"}}"#;
            let (a, b) = msg.split_at(20);
            let (b, c) = b.split_at(20);
            s.write_all(&encode_frame(false, OP_TEXT, a.as_bytes(), None)).unwrap();
            // Interleaved Ping between fragments must be answered without breaking reassembly.
            s.write_all(&encode_frame(true, OP_PING, b"mid", None)).unwrap();
            let pong = decode_frame(s).unwrap();
            assert_eq!((pong.opcode, pong.payload.as_slice()), (OP_PONG, b"mid".as_slice()));
            s.write_all(&encode_frame(false, OP_CONT, b.as_bytes(), None)).unwrap();
            s.write_all(&encode_frame(true, OP_CONT, c.as_bytes(), None)).unwrap();
            s.flush().unwrap();
        });
        let cancel = AtomicBool::new(false);
        let res = pair_at(Endpoint::Plain(addr), "127.0.0.1", &cancel, Duration::from_secs(5), || {}).unwrap();
        assert_eq!(res.client_key, "frag-key");
        server.join().unwrap();
    }

    #[test]
    fn lan_tv_cert_verifier_accepts_local_self_signed_cert_and_builds_tls_config() {
        let verifier = LanTvCertVerifier::new();
        let dummy = CertificateDer::from(vec![0x30, 0x00]);
        let name = ServerName::IpAddress("192.168.1.50".parse::<IpAddr>().unwrap().into());
        assert!(verifier.verify_server_cert(&dummy, &[], &name, &[], UnixTime::now()).is_ok());
        assert!(!verifier.supported_verify_schemes().is_empty());
        assert!(lan_tv_tls_config().is_ok());
    }

    #[test]
    fn controller_enforces_cooldown_and_single_in_flight_worker() {
        let mut ctrl = Controller::new(Duration::from_secs(60));
        let (tx, rx) = std::sync::mpsc::channel();
        // Invalid address finishes immediately without touching the network.
        let bad = Target { ip: "not-an-ip".into(), mac: None, client_key: "k".into(), hdmi_input: 1 };
        assert!(ctrl.trigger(bad.clone(), false, move |r| {
            let _ = tx.send(r);
        }));
        let res = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(res, Err(WebOsError::InvalidAddress(_))));
        // Wait for the guard to clear in_flight.
        let start = Instant::now();
        while ctrl.is_busy() && start.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!ctrl.is_busy());
        // Within cooldown, automatic trigger is debounced.
        assert!(!ctrl.trigger(bad.clone(), false, |_| {}));
        // Forced (manual Test) trigger bypasses cooldown.
        let (tx2, rx2) = std::sync::mpsc::channel();
        assert!(ctrl.trigger(bad, true, move |r| {
            let _ = tx2.send(r);
        }));
        assert!(matches!(rx2.recv_timeout(Duration::from_secs(2)).unwrap(), Err(WebOsError::InvalidAddress(_))));
    }

    #[test]
    fn wake_retries_wol_periodically_while_waiting_for_tv() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener); // Closed port so connect fails and retries until deadline.
        let target = Target { ip: "127.0.0.1".into(), mac: None, client_key: "k".into(), hdmi_input: 2 };
        let mut wol_retries = 0usize;
        let res = wake_and_switch_with_wol(
            Endpoint::Plain(addr),
            &target,
            Duration::from_millis(180),
            Duration::from_millis(20),
            Duration::from_millis(50),
            || wol_retries += 1,
        );
        assert!(res.is_err());
        assert!(wol_retries >= 2, "expected periodic WoL retries while TV unreachable, got {wol_retries}");
    }

    #[test]
    fn saved_tv_validates_writes_0600_and_clears_when_disabled() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = std::env::temp_dir().join(format!("aizome-webos-saved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lg-tv.json");

        let tv = SavedTv {
            enabled: true,
            ip: "192.168.1.50".into(),
            mac: "A8-23-FE-11-22-33".into(),
            name: "LG OLED".into(),
            client_key: "deadbeef1234".into(),
            hdmi_input: 2,
        };
        tv.write_or_remove(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let loaded = SavedTv::load(&path).expect("loaded saved TV");
        assert_eq!(loaded.mac, "a8:23:fe:11:22:33");
        assert_eq!(loaded.to_target().unwrap().hdmi_input, 2);

        // Disabling removes the file so the client key isn't left behind.
        SavedTv { enabled: false, ..tv.clone() }.write_or_remove(&path).unwrap();
        assert!(!path.exists());
        assert!(SavedTv::load(&path).is_none());

        // Invalid IP / MAC / key rejected cleanly.
        assert!(SavedTv { ip: "0.0.0.0".into(), ..tv.clone() }.validated().is_err());
        assert!(SavedTv { mac: "not-a-mac".into(), ..tv.clone() }.validated().is_err());
        assert!(SavedTv { client_key: "bad key\n".into(), ..tv }.validated().is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}

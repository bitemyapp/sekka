//! Reaching this machine's daemon from the person's other machines.
//!
//! The first transport is the tailnet: when `[remote] enabled = true` the
//! daemon also listens on this machine's tailnet addresses (never on every
//! interface) and asks tailscaled who each caller is. Only the logins in
//! `[remote] allow`, or by default the login that owns this machine, get in.
//! A later Sekka account and relay will be another [`Tailnet`]-like
//! identity source behind the same gate.
//!
//! A remote caller gets a narrower daemon than the local socket gives:
//! conversations, turns, approvals and the event stream, but no voice,
//! screen capture or shutdown ([`permitted`]). Its turns can never gain
//! administrator rights, use the desktop, the screen or the clipboard, or
//! skip approvals entirely ([`restrict_overrides`], [`restrict_options`]).

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tasuke_agent::Options;
use tasuke_models::{Config, Paths, PermissionMode};

use crate::protocol::{Request, TurnOverrides, TurnSource};

/// The port the daemon listens on across the tailnet (the model server is 8737).
pub const DEFAULT_PORT: u16 = 8739;

/// The port the daemon's Gate-protected model proxy listens on across the tailnet
/// when `[remote] share_models = true`.
pub const DEFAULT_MODELS_PORT: u16 = 8738;

/// How long an address keeps the identity tailscaled gave it.
const WHOIS_TTL: Duration = Duration::from_secs(60);

/// `[remote]` in `~/.config/tasuke/config.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct RemoteSettings {
    /// Listen on the tailnet at all. Off unless the person turns it on.
    pub enabled: bool,
    /// The port; [`DEFAULT_PORT`] when unset.
    pub port: Option<u16>,
    /// Share this machine's local `llama-server` models with admitted tailnet
    /// peers through `tasuke-daemon`'s Gate-protected HTTP proxy. Opt-in.
    pub share_models: bool,
    /// The shared-model proxy port; [`DEFAULT_MODELS_PORT`] when unset.
    pub models_port: Option<u16>,
    /// Tailnet logins allowed in. Empty means only this machine's owner.
    pub allow: Vec<String>,
    /// Optional explicit peer entries (`name = "host"` or `"host:port"`),
    /// merged with or used when tailscale discovery isn't available.
    #[serde(default)]
    pub machines: HashMap<String, String>,
    /// The `tailscale` program, when it isn't on `PATH` or in the system profile.
    pub tailscale: Option<PathBuf>,
}

impl RemoteSettings {
    pub fn load(paths: &Paths) -> RemoteSettings {
        Config::load(paths)
            .ok()
            .and_then(|c| c.other.get("remote").cloned())
            .and_then(|v| v.try_into().ok())
            .unwrap_or_default()
    }

    pub fn port(&self) -> u16 {
        self.port.unwrap_or(DEFAULT_PORT)
    }

    pub fn models_port(&self) -> u16 {
        self.models_port.unwrap_or(DEFAULT_MODELS_PORT)
    }

    /// Update `[remote] enabled` in `config.toml`, preserving all existing keys and tables.
    pub fn set_enabled(paths: &Paths, enabled: bool) -> Result<RemoteSettings, String> {
        let mut config = Config::load(paths)
            .map_err(|e| format!("refusing to overwrite malformed {}: {e}", paths.config_file().display()))?;
        let remote_val = config
            .other
            .entry("remote".to_owned())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        let remote_tbl = remote_val
            .as_table_mut()
            .ok_or_else(|| "invalid [remote] section in config.toml (expected a table)".to_owned())?;
        remote_tbl.insert("enabled".to_owned(), toml::Value::Boolean(enabled));
        config.save(paths).map_err(|e| format!("saving {}: {e}", paths.config_file().display()))?;
        Ok(RemoteSettings::load(paths))
    }

    /// Add or update an explicit peer entry under `[remote.machines]` in `config.toml`.
    /// When `previous_name` is set, any case-insensitive match for it is removed so renames
    /// don't leave a stale duplicate behind.
    pub fn upsert_machine(
        paths: &Paths,
        name: &str,
        address: &str,
        previous_name: Option<&str>,
    ) -> Result<RemoteSettings, String> {
        let clean_name = validate_machine_name(name)?;
        let clean_addr = validate_machine_address(address)?;
        let mut config = Config::load(paths)
            .map_err(|e| format!("refusing to overwrite malformed {}: {e}", paths.config_file().display()))?;
        let remote_val = config
            .other
            .entry("remote".to_owned())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        let remote_tbl = remote_val
            .as_table_mut()
            .ok_or_else(|| "invalid [remote] section in config.toml (expected a table)".to_owned())?;
        let machines_val = remote_tbl
            .entry("machines".to_owned())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        let machines_tbl = machines_val
            .as_table_mut()
            .ok_or_else(|| "invalid [remote.machines] section in config.toml (expected a table)".to_owned())?;

        if let Some(prev) = previous_name.map(str::trim).filter(|s| !s.is_empty()) {
            let stale: Vec<String> = machines_tbl
                .keys()
                .filter(|k| k.eq_ignore_ascii_case(prev))
                .cloned()
                .collect();
            for k in stale {
                machines_tbl.remove(&k);
            }
        }
        let dupes: Vec<String> = machines_tbl
            .keys()
            .filter(|k| k.eq_ignore_ascii_case(&clean_name))
            .cloned()
            .collect();
        for k in dupes {
            machines_tbl.remove(&k);
        }
        machines_tbl.insert(clean_name, toml::Value::String(clean_addr));
        config.save(paths).map_err(|e| format!("saving {}: {e}", paths.config_file().display()))?;
        Ok(RemoteSettings::load(paths))
    }

    /// Remove an explicit peer entry from `[remote.machines]` in `config.toml`.
    /// Returns `(updated_settings, removed)`.
    pub fn remove_machine(paths: &Paths, name: &str) -> Result<(RemoteSettings, bool), String> {
        let target = name.trim();
        if target.is_empty() {
            return Err("Machine name can't be empty.".to_owned());
        }
        let mut config = Config::load(paths)
            .map_err(|e| format!("refusing to overwrite malformed {}: {e}", paths.config_file().display()))?;
        let mut removed = false;
        if let Some(remote_tbl) = config.other.get_mut("remote").and_then(toml::Value::as_table_mut) {
            let mut drop_machines_tbl = false;
            if let Some(machines_tbl) = remote_tbl.get_mut("machines").and_then(toml::Value::as_table_mut) {
                let matching: Vec<String> = machines_tbl
                    .keys()
                    .filter(|k| k.eq_ignore_ascii_case(target))
                    .cloned()
                    .collect();
                for k in matching {
                    machines_tbl.remove(&k);
                    removed = true;
                }
                drop_machines_tbl = machines_tbl.is_empty();
            }
            if removed && drop_machines_tbl {
                remote_tbl.remove("machines");
            }
        }
        if removed {
            config.save(paths).map_err(|e| format!("saving {}: {e}", paths.config_file().display()))?;
        }
        Ok((RemoteSettings::load(paths), removed))
    }

    /// Update `[remote] share_models` (and optionally `enabled` / `models_port`)
    /// in `config.toml`, preserving all existing keys and tables.
    pub fn set_share_models(
        paths: &Paths,
        enabled: bool,
        enable_remote: bool,
        port: Option<u16>,
    ) -> Result<RemoteSettings, String> {
        let mut config = Config::load(paths)
            .map_err(|e| format!("refusing to overwrite malformed {}: {e}", paths.config_file().display()))?;
        let remote_val = config
            .other
            .entry("remote".to_owned())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        let remote_tbl = remote_val
            .as_table_mut()
            .ok_or_else(|| "invalid [remote] section in config.toml (expected a table)".to_owned())?;
        remote_tbl.insert("share_models".to_owned(), toml::Value::Boolean(enabled));
        if enable_remote {
            remote_tbl.insert("enabled".to_owned(), toml::Value::Boolean(true));
        }
        if let Some(p) = port {
            remote_tbl.insert("models_port".to_owned(), toml::Value::Integer(i64::from(p)));
        }
        config.save(paths).map_err(|e| format!("saving {}: {e}", paths.config_file().display()))?;
        Ok(RemoteSettings::load(paths))
    }
}

/// Validate a `[remote.machines]` alias name.
pub fn validate_machine_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Machine name can't be empty.".to_owned());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("Machine name can't contain spaces.".to_owned());
    }
    if !trimmed.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
        return Err("Use letters, numbers, hyphens, underscores, or dots for the machine name.".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// Validate a `[remote.machines]` host or `host:port` address.
pub fn validate_machine_address(address: &str) -> Result<String, String> {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return Err("Host or IP address can't be empty.".to_owned());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Address can't contain spaces.".to_owned());
    }
    if trimmed.contains("://") || trimmed.contains('/') {
        return Err("Enter a hostname or IP (with optional :port), not a URL.".to_owned());
    }
    // Bare IPv6 address (e.g. `fd7a:115c:a1e0::1`) is valid as-is.
    if trimmed.parse::<IpAddr>().is_ok() {
        return Ok(trimmed.to_owned());
    }
    // Bracketed IPv6 (`[fd7a::1]` or `[fd7a::1]:8739`).
    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return Err("Unclosed '[' in IPv6 address.".to_owned());
        };
        if host.parse::<IpAddr>().is_err() {
            return Err("Invalid IPv6 address inside brackets.".to_owned());
        }
        if after.is_empty() {
            return Ok(trimmed.to_owned());
        }
        let Some(port_str) = after.strip_prefix(':') else {
            return Err("Unexpected characters after ']' in IPv6 address.".to_owned());
        };
        let port = port_str
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| "Port must be a number between 1 and 65535.".to_owned())?;
        let _ = port;
        return Ok(trimmed.to_owned());
    }
    // Hostname or IPv4 with optional `:port`.
    if let Some((host, port_str)) = trimmed.rsplit_once(':') {
        if host.is_empty() || host.contains(':') {
            return Err("Enter a valid hostname, IPv4, or bracketed IPv6 address.".to_owned());
        }
        port_str
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| "Port must be a number between 1 and 65535.".to_owned())?;
    }
    Ok(trimmed.to_owned())
}

/// Who a tailnet address belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// The tailnet login, e.g. `someone@example.com`.
    pub login: String,
    /// The machine's short name, e.g. `sekka-5090`.
    pub machine: String,
    /// Tagged devices act for a tag, not a person, and are never let in.
    pub tagged: bool,
}

/// A peer machine reported by the tailnet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerNode {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_name: Option<String>,
    pub addrs: Vec<IpAddr>,
    pub login: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    pub online: bool,
    pub tagged: bool,
}

/// What the network says about addresses. Tailscale today; tests use a fake.
pub trait Tailnet: Send + Sync + fmt::Debug {
    /// This machine's own addresses on the network.
    fn own_addresses(&self) -> io::Result<Vec<IpAddr>>;
    /// The login that owns this machine.
    fn owner(&self) -> io::Result<String>;
    /// Who `ip` is, or `None` when it isn't on the network.
    fn whois(&self, ip: IpAddr) -> io::Result<Option<Identity>>;
    /// Known peer machines on the network.
    fn peers(&self) -> io::Result<Vec<PeerNode>>;
}

/// The `tailscale` command line, talking to the local tailscaled.
#[derive(Clone, Debug)]
pub struct TailscaleCli {
    program: PathBuf,
}

impl TailscaleCli {
    /// Find `tailscale`: the configured path, then `PATH`, then NixOS's system profile.
    pub fn find(configured: Option<&Path>) -> Option<TailscaleCli> {
        if let Some(p) = configured {
            return p.is_file().then(|| TailscaleCli { program: p.to_owned() });
        }
        let on_path = std::env::var_os("PATH")
            .into_iter()
            .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
            .map(|dir| dir.join("tailscale"));
        on_path
            .chain([PathBuf::from("/run/current-system/sw/bin/tailscale")])
            .find(|p| p.is_file())
            .map(|program| TailscaleCli { program })
    }

    fn run(&self, args: &[&str]) -> io::Result<String> {
        let out = Command::new(&self.program).args(args).output()?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(io::Error::other(format!("tailscale {}: {}", args.join(" "), err.trim())));
        }
        String::from_utf8(out.stdout).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    fn json(&self, args: &[&str]) -> io::Result<Value> {
        serde_json::from_str(&self.run(args)?).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }
}

impl Tailnet for TailscaleCli {
    fn own_addresses(&self) -> io::Result<Vec<IpAddr>> {
        let ips: Vec<IpAddr> = self.run(&["ip"])?.lines().filter_map(|l| l.trim().parse().ok()).collect();
        if ips.is_empty() {
            return Err(io::Error::other("this machine has no tailnet address yet"));
        }
        Ok(ips)
    }

    fn owner(&self) -> io::Result<String> {
        owner_from_status(&self.json(&["status", "--json"])?)
            .ok_or_else(|| io::Error::other("tailscale status doesn't say who owns this machine"))
    }

    fn whois(&self, ip: IpAddr) -> io::Result<Option<Identity>> {
        match self.json(&["whois", "--json", &ip.to_string()]) {
            Ok(v) => Ok(identity_from_whois(&v)),
            // tailscale exits non-zero for an address that isn't on the tailnet.
            Err(e) if e.kind() == io::ErrorKind::Other => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn peers(&self) -> io::Result<Vec<PeerNode>> {
        Ok(peers_from_status(&self.json(&["status", "--json"])?))
    }
}

fn peers_from_status(v: &Value) -> Vec<PeerNode> {
    let users: HashMap<String, String> = v
        .get("User")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(id, u)| {
                    let login = u.get("LoginName").and_then(Value::as_str)?.trim();
                    (!login.is_empty()).then(|| (id.clone(), login.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default();

    let Some(peer_map) = v.get("Peer").and_then(Value::as_object) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for node in peer_map.values() {
        let user_id = node.get("UserID").and_then(|u| {
            u.as_u64()
                .map(|n| n.to_string())
                .or_else(|| u.as_str().map(str::to_owned))
        });
        let login = user_id.and_then(|id| users.get(&id).cloned()).unwrap_or_default();
        let tagged = node.get("Tags").and_then(Value::as_array).is_some_and(|t| !t.is_empty());

        let mut addrs: Vec<IpAddr> = node
            .get("TailscaleIPs")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .filter_map(|s| s.trim().parse::<IpAddr>().ok())
                    .collect()
            })
            .unwrap_or_default();
        addrs.sort_by_key(|ip| ip.is_ipv6());

        let dns_name = node
            .get("DNSName")
            .and_then(Value::as_str)
            .map(|s| s.trim().trim_end_matches('.').to_owned())
            .filter(|s| !s.is_empty());

        let name = node
            .get("HostName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                dns_name
                    .as_deref()
                    .and_then(|d| d.split('.').next())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_default();

        if name.is_empty() || addrs.is_empty() {
            continue;
        }

        let os = node
            .get("OS")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let online = node.get("Online").and_then(Value::as_bool).unwrap_or(false);

        out.push(PeerNode { name, dns_name, addrs, login, os, online, tagged });
    }
    out
}

fn owner_from_status(v: &Value) -> Option<String> {
    let id = v.pointer("/Self/UserID")?.as_u64()?;
    let login = v.get("User")?.get(id.to_string())?.get("LoginName")?.as_str()?;
    (!login.is_empty()).then(|| login.to_owned())
}

fn identity_from_whois(v: &Value) -> Option<Identity> {
    let login = v.pointer("/UserProfile/LoginName")?.as_str()?.to_owned();
    let node = v.get("Node")?;
    let machine = ["/ComputedName", "/Hostinfo/Hostname", "/Name"]
        .iter()
        .find_map(|p| node.pointer(p).and_then(Value::as_str).filter(|s| !s.is_empty()))
        .map(|s| s.split('.').next().unwrap_or(s).to_owned())
        .unwrap_or_default();
    let tagged = node.get("Tags").and_then(Value::as_array).is_some_and(|t| !t.is_empty());
    Some(Identity { login, machine, tagged })
}

/// Who is on the other end of an admitted remote connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub login: String,
    pub machine: String,
    pub addr: SocketAddr,
}

/// Where a request came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// The user's own Unix socket (0600) on this machine.
    Local,
    /// Another machine, admitted by the [`Gate`].
    Remote(Peer),
}

impl Origin {
    pub fn is_remote(&self) -> bool {
        matches!(self, Origin::Remote(_))
    }
}

/// Decides which tailnet connections get in.
pub struct Gate {
    tailnet: Arc<dyn Tailnet>,
    allow: Vec<String>,
    own: Vec<IpAddr>,
    cache: Mutex<HashMap<IpAddr, (Instant, Option<Identity>)>>,
}

impl fmt::Debug for Gate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Gate").field("allow", &self.allow).field("own", &self.own).finish_non_exhaustive()
    }
}

impl Gate {
    /// A gate letting in `allow`, or this machine's owner when it's empty.
    pub fn new(tailnet: Arc<dyn Tailnet>, allow: &[String]) -> io::Result<Gate> {
        let allow: Vec<String> = allow.iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
        let allow = if allow.is_empty() { vec![tailnet.owner()?] } else { allow };
        let own = tailnet.own_addresses()?;
        Ok(Gate { tailnet, allow, own, cache: Mutex::new(HashMap::new()) })
    }

    pub fn own_addresses(&self) -> &[IpAddr] {
        &self.own
    }

    /// Let `addr` in, or say why not.
    pub fn admit(&self, addr: SocketAddr) -> Result<Peer, String> {
        let ip = canonical(addr.ip());
        // A process on this machine connecting to its own tailnet address
        // would look like the owner. Local clients use the 0600 Unix socket,
        // which keeps out the machine's other users.
        // (The daemon never listens on loopback outside tests, so only its
        // own tailnet addresses need checking.)
        if self.own.iter().any(|o| canonical(*o) == ip) {
            return Err("connections from this machine use the local socket".into());
        }
        let identity = self.identity(ip)?;
        let Some(id) = identity else { return Err(format!("{ip} isn't on the tailnet")) };
        if id.tagged {
            return Err(format!("{} is a tagged device, not a person's machine", id.machine));
        }
        if !self.allow.iter().any(|a| a.eq_ignore_ascii_case(&id.login)) {
            return Err(format!("{} on {} isn't allowed here", id.login, id.machine));
        }
        Ok(Peer { login: id.login, machine: id.machine, addr })
    }

    fn identity(&self, ip: IpAddr) -> Result<Option<Identity>, String> {
        let now = Instant::now();
        if let Some((at, id)) = self.cache.lock().unwrap_or_else(|e| e.into_inner()).get(&ip)
            && now.duration_since(*at) < WHOIS_TTL
        {
            return Ok(id.clone());
        }
        let id = self.tailnet.whois(ip).map_err(|e| format!("asking the tailnet who {ip} is: {e}"))?;
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, (at, _)| now.duration_since(*at) < WHOIS_TTL);
        cache.insert(ip, (now, id.clone()));
        Ok(id)
    }
}

fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

/// How the daemon listens across the network.
#[derive(Clone, Debug)]
pub struct RemoteListen {
    pub settings: RemoteSettings,
    pub tailnet: Arc<dyn Tailnet>,
    /// Exact addresses to bind (tests); otherwise each of this machine's
    /// tailnet addresses on [`RemoteSettings::port`].
    pub bind: Option<Vec<SocketAddr>>,
    /// Exact addresses to bind for the shared-model proxy (tests); otherwise
    /// each tailnet address on [`RemoteSettings::models_port`] when `share_models` is true.
    pub bind_models: Option<Vec<SocketAddr>>,
    /// Upstream `llama-server` socket address (tests); otherwise `127.0.0.1:<server.port>`.
    pub models_upstream: Option<SocketAddr>,
}

impl RemoteListen {
    /// From `[remote]`: `None` when it's off, or when tailscale can't be found.
    pub fn from_settings(settings: RemoteSettings) -> Option<RemoteListen> {
        if !settings.enabled {
            return None;
        }
        let Some(cli) = TailscaleCli::find(settings.tailscale.as_deref()) else {
            log::warn!("[remote] is enabled but the tailscale command wasn't found; not listening on the tailnet");
            return None;
        };
        Some(RemoteListen {
            settings,
            tailnet: Arc::new(cli),
            bind: None,
            bind_models: None,
            models_upstream: None,
        })
    }
}

/// Whether a remote caller may make `req`.
pub fn permitted(req: &Request) -> Result<(), String> {
    let refuse = |what: &str| Err(format!("{what} can only be done on this machine"));
    match req {
        Request::Ping
        | Request::Status
        | Request::ListSessions
        | Request::CreateSession
        | Request::GetTranscript { .. }
        | Request::Decide { .. }
        | Request::SetTurnMode { .. }
        | Request::Cancel { .. }
        | Request::SetSessionProject { .. }
        | Request::RunTool { .. }
        | Request::ApproveTool { .. }
        | Request::GetUsage { .. }
        | Request::GetLimits { .. }
        | Request::GetTelemetry { .. }
        | Request::Subscribe { .. } => Ok(()),
        Request::StartTurn { source: TurnSource::Chat, preflight_frame_id: None, .. } => Ok(()),
        Request::StartTurn { .. } => refuse("Voice, routine and screen-capture turns"),
        Request::PreflightVision { .. } => refuse("Capturing the screen"),
        Request::VoiceStart
        | Request::VoiceStop
        | Request::VoiceToggle
        | Request::VoiceInterrupt
        | Request::VoiceSpeak { .. }
        | Request::VoiceChime { .. }
        | Request::SetVoiceSession { .. } => refuse("Voice"),
        Request::ReloadConfig => refuse("Reloading settings"),
        Request::Notify { .. } => refuse("Showing alerts"),
        Request::Shutdown => refuse("Stopping the daemon"),
    }
}

/// Drop the overrides a remote caller may not make: the model's endpoint and
/// key stay this machine's, and the desktop, screen and clipboard stay off.
pub fn restrict_overrides(o: &mut TurnOverrides) {
    o.base_url = None;
    o.api_key = None;
    o.model_host = None;
    o.attachments.clear();
    o.desktop_control = Some(false);
    o.screen_vision = Some(false);
    o.clipboard = Some(false);
    o.tts_output = Some(false);
}

/// The last word on a remote turn's options, after every default and override.
pub fn restrict_options(o: &mut Options) {
    o.tools.generic.run_as_root = false;
    o.tools.generic.desktop_control = false;
    o.tools.generic.screen_vision = false;
    o.tools.generic.clipboard = false;
    o.desktop_control = false;
    o.screen_vision = false;
    o.clipboard = false;
    o.tts_output = false;
    o.vision_buffer = None;
    o.preflight_frame = None;
    o.fleet = None;
    o.model_host = None;
    if o.effective_permission_mode() == PermissionMode::Bypass {
        o.set_permission_mode(PermissionMode::Auto);
    }
    o.no_new_privs = true;
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A tailnet whose answers are fixed: `peers` maps addresses to identities.
    #[derive(Debug)]
    pub(crate) struct FakeTailnet {
        pub own: Vec<IpAddr>,
        pub owner: String,
        pub peers: Vec<(IpAddr, Identity)>,
    }

    impl Tailnet for FakeTailnet {
        fn own_addresses(&self) -> io::Result<Vec<IpAddr>> {
            Ok(self.own.clone())
        }
        fn owner(&self) -> io::Result<String> {
            Ok(self.owner.clone())
        }
        fn whois(&self, ip: IpAddr) -> io::Result<Option<Identity>> {
            Ok(self.peers.iter().find(|(a, _)| *a == ip).map(|(_, id)| id.clone()))
        }
        fn peers(&self) -> io::Result<Vec<PeerNode>> {
            Ok(self
                .peers
                .iter()
                .filter(|(ip, _)| !self.own.contains(ip))
                .map(|(ip, id)| PeerNode {
                    name: id.machine.clone(),
                    dns_name: None,
                    addrs: vec![*ip],
                    login: id.login.clone(),
                    os: Some("linux".into()),
                    online: true,
                    tagged: id.tagged,
                })
                .collect())
        }
    }

    fn person(login: &str, machine: &str) -> Identity {
        Identity { login: login.into(), machine: machine.into(), tagged: false }
    }

    fn gate(allow: &[&str]) -> Gate {
        let tailnet = FakeTailnet {
            own: vec!["100.64.0.1".parse().unwrap()],
            owner: "me@example.com".into(),
            peers: vec![
                ("100.64.0.2".parse().unwrap(), person("me@example.com", "tower")),
                ("100.64.0.3".parse().unwrap(), person("guest@example.com", "laptop")),
                (
                    "100.64.0.4".parse().unwrap(),
                    Identity { login: "tagged-devices".into(), machine: "ci".into(), tagged: true },
                ),
                ("100.64.0.1".parse().unwrap(), person("me@example.com", "self")),
            ],
        };
        let allow: Vec<String> = allow.iter().map(|s| (*s).to_owned()).collect();
        Gate::new(Arc::new(tailnet), &allow).unwrap()
    }

    fn at(ip: &str) -> SocketAddr {
        SocketAddr::new(ip.parse().unwrap(), 40000)
    }

    #[test]
    fn gate_lets_in_only_the_owner_by_default() {
        let g = gate(&[]);
        let peer = g.admit(at("100.64.0.2")).unwrap();
        assert_eq!((peer.login.as_str(), peer.machine.as_str()), ("me@example.com", "tower"));
        assert!(g.admit(at("100.64.0.3")).unwrap_err().contains("isn't allowed"));
        assert!(g.admit(at("100.64.0.4")).unwrap_err().contains("tagged"));
        assert!(g.admit(at("100.64.0.9")).unwrap_err().contains("isn't on the tailnet"));
    }

    #[test]
    fn gate_refuses_this_machines_own_addresses() {
        let g = gate(&[]);
        assert!(g.admit(at("100.64.0.1")).unwrap_err().contains("local socket"));
        assert!(g.admit(at("::ffff:100.64.0.1")).unwrap_err().contains("local socket"));
    }

    #[test]
    fn an_allow_list_replaces_the_owner() {
        let g = gate(&["Guest@Example.com"]);
        assert!(g.admit(at("100.64.0.3")).is_ok());
        assert!(g.admit(at("100.64.0.2")).is_err());
    }

    #[test]
    fn whois_and_status_parse_tailscales_json() {
        let whois = serde_json::json!({
            "Node": {"Name": "sekka-5090.tail0.ts.net.", "ComputedName": "sekka-5090", "Tags": null},
            "UserProfile": {"LoginName": "me@example.com"}
        });
        assert_eq!(identity_from_whois(&whois), Some(person("me@example.com", "sekka-5090")));
        let tagged = serde_json::json!({
            "Node": {"Name": "ci.tail0.ts.net.", "Tags": ["tag:ci"]},
            "UserProfile": {"LoginName": "tagged-devices"}
        });
        assert!(identity_from_whois(&tagged).unwrap().tagged);
        let status = serde_json::json!({
            "Self": {"UserID": 42},
            "User": {"42": {"LoginName": "me@example.com"}, "7": {"LoginName": "other@example.com"}}
        });
        assert_eq!(owner_from_status(&status).as_deref(), Some("me@example.com"));
    }

    #[test]
    fn remote_callers_get_conversations_and_turns_but_not_voice_or_shutdown() {
        let chat = Request::StartTurn {
            session_id: None,
            text: "hi".into(),
            source: TurnSource::Chat,
            overrides: TurnOverrides::default(),
            preflight_frame_id: None,
        };
        assert!(permitted(&chat).is_ok());
        assert!(permitted(&Request::Subscribe { session_id: None }).is_ok());
        let voice = Request::StartTurn {
            session_id: None,
            text: "hi".into(),
            source: TurnSource::Voice,
            overrides: TurnOverrides::default(),
            preflight_frame_id: None,
        };
        assert!(permitted(&voice).is_err());
        let with_frame = Request::StartTurn {
            session_id: None,
            text: "hi".into(),
            source: TurnSource::Chat,
            overrides: TurnOverrides::default(),
            preflight_frame_id: Some(1),
        };
        assert!(permitted(&with_frame).is_err());
        for req in [Request::Shutdown, Request::VoiceStart, Request::ReloadConfig] {
            assert!(permitted(&req).is_err(), "{req:?}");
        }
    }

    #[test]
    fn remote_turns_lose_root_desktop_and_bypass() {
        let mut o = Options::new("http://127.0.0.1:8737/v1", "test");
        o.tools.generic.run_as_root = true;
        o.desktop_control = true;
        o.screen_vision = true;
        o.clipboard = true;
        o.act = true;
        o.set_permission_mode(PermissionMode::Bypass);
        restrict_options(&mut o);
        assert!(!o.tools.generic.run_as_root);
        assert!(!(o.desktop_control || o.screen_vision || o.clipboard));
        assert_eq!(o.effective_permission_mode(), PermissionMode::Auto);
        assert!(o.no_new_privs);
        assert!(o.fleet.is_none());

        let mut ov = TurnOverrides {
            base_url: Some("http://elsewhere/v1".into()),
            api_key: Some("k".into()),
            desktop_control: Some(true),
            ..TurnOverrides::default()
        };
        restrict_overrides(&mut ov);
        assert_eq!((ov.base_url, ov.api_key, ov.desktop_control), (None, None, Some(false)));
    }

    #[test]
    fn peers_from_status_parses_online_ipv4_first_tagged_and_users() {
        let status = serde_json::json!({
            "User": {
                "42": { "LoginName": "me@example.com" },
                "99": { "LoginName": "other@example.com" }
            },
            "Peer": {
                "node-1": {
                    "HostName": "sekka-5090",
                    "DNSName": "sekka-5090.tail0.ts.net.",
                    "TailscaleIPs": ["fd7a:115c:a1e0::1", "100.64.0.2"],
                    "UserID": 42,
                    "OS": "linux",
                    "Online": true
                },
                "node-2": {
                    "HostName": "",
                    "DNSName": "mini8600.tail0.ts.net.",
                    "TailscaleIPs": ["100.64.0.3"],
                    "UserID": 42,
                    "OS": "linux",
                    "Online": false
                },
                "node-3": {
                    "HostName": "ci-runner",
                    "DNSName": "ci-runner.tail0.ts.net.",
                    "TailscaleIPs": ["100.64.0.4"],
                    "UserID": 99,
                    "Tags": ["tag:ci"],
                    "Online": true
                },
                "node-empty": {
                    "HostName": "no-ips",
                    "TailscaleIPs": [],
                    "UserID": 42,
                    "Online": true
                }
            }
        });

        let mut peers = peers_from_status(&status);
        peers.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(peers.len(), 3, "{peers:?}");

        let ci = peers.iter().find(|p| p.name == "ci-runner").unwrap();
        assert!(ci.tagged);
        assert_eq!(ci.login, "other@example.com");

        let mini = peers.iter().find(|p| p.name == "mini8600").unwrap();
        assert!(!mini.online);
        assert_eq!(mini.dns_name.as_deref(), Some("mini8600.tail0.ts.net"));
        assert_eq!(mini.login, "me@example.com");

        let gpu = peers.iter().find(|p| p.name == "sekka-5090").unwrap();
        assert!(gpu.online);
        assert!(!gpu.tagged);
        assert_eq!(gpu.os.as_deref(), Some("linux"));
        assert_eq!(
            gpu.addrs,
            vec![
                "100.64.0.2".parse::<IpAddr>().unwrap(),
                "fd7a:115c:a1e0::1".parse::<IpAddr>().unwrap(),
            ]
        );
    }

    #[test]
    fn remote_callers_may_run_and_approve_single_tools() {
        let run = Request::RunTool {
            name: "run_command".into(),
            arguments: serde_json::json!({"command": "uname -a", "purpose": "check"}),
            act: Some(false),
            permission_mode: None,
            project: None,
        };
        assert!(permitted(&run).is_ok());

        let approve = Request::ApproveTool {
            approval_id: "rt_1234".into(),
            decision: tasuke_agent::Decision::Allow,
        };
        assert!(permitted(&approve).is_ok());

        assert!(permitted(&Request::GetTelemetry { refresh: false }).is_ok());
        assert!(permitted(&Request::GetTelemetry { refresh: true }).is_ok());
    }

    #[test]
    fn remote_settings_set_enabled_and_manage_machines() {
        let dir = std::env::temp_dir().join(format!(
            "tasuke-remote-cfg-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::under(&dir);

        assert!(!RemoteSettings::load(&paths).enabled);

        let after_on = RemoteSettings::set_enabled(&paths, true).unwrap();
        assert!(after_on.enabled);

        let after_add = RemoteSettings::upsert_machine(&paths, "workstation", "100.64.0.10", None).unwrap();
        assert!(after_add.enabled);
        assert_eq!(after_add.machines.get("workstation").map(String::as_str), Some("100.64.0.10"));

        // Case-insensitive rename replaces the old key without duplicates.
        let after_edit =
            RemoteSettings::upsert_machine(&paths, "gpu-box", "100.64.0.10:8741", Some("WORKSTATION")).unwrap();
        assert_eq!(after_edit.machines.len(), 1);
        assert_eq!(after_edit.machines.get("gpu-box").map(String::as_str), Some("100.64.0.10:8741"));

        // Validation catches bad inputs.
        assert!(RemoteSettings::upsert_machine(&paths, "bad name", "100.64.0.1", None).is_err());
        assert!(RemoteSettings::upsert_machine(&paths, "box", "http://100.64.0.1:8739", None).is_err());
        assert!(RemoteSettings::upsert_machine(&paths, "box", "100.64.0.1:0", None).is_err());
        assert!(RemoteSettings::upsert_machine(&paths, "box", "100.64.0.1:notaport", None).is_err());
        assert!(RemoteSettings::upsert_machine(&paths, "v6", "[fd7a:115c:a1e0::1]:8739", None).is_ok());

        let (after_rm, removed) = RemoteSettings::remove_machine(&paths, "GPU-BOX").unwrap();
        assert!(removed);
        assert!(!after_rm.machines.contains_key("gpu-box"));
        let (_, removed_again) = RemoteSettings::remove_machine(&paths, "gpu-box").unwrap();
        assert!(!removed_again);

        let after_off = RemoteSettings::set_enabled(&paths, false).unwrap();
        assert!(!after_off.enabled);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

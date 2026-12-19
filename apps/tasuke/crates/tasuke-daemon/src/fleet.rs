//! Multi-machine fleet discovery, probing, and name resolution.
//!
//! Combines Tailscale peer discovery (when `tailscale` is available) with
//! optional static `[remote.machines]` entries from `~/.config/tasuke/config.toml`.
//! Works even when `[remote] enabled = false` locally so a client machine (such
//! as a laptop) can discover and talk to peer daemons without exposing itself.

use std::collections::HashSet;
use std::io;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tasuke_agent::{
    Decision, Event, FinishReason, FleetBridge, FleetDispatchOptions, FleetDispatchResult, FleetMachineSummary,
    FleetSessionDetail, FleetSessionSummary, FleetTelemetryEntry, FleetToolOutcome, SessionId, ToolOutput,
};
use tasuke_models::Paths;

use crate::client::DaemonClient;
use crate::protocol::{DaemonEvent, DaemonStatus, RemoteToolResult, TranscriptEntry, TurnOverrides, TurnSource};
use crate::remote::{PeerNode, RemoteSettings, Tailnet, TailscaleCli};

const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Discovery and daemon status summary for one peer machine.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MachineInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns_name: Option<String>,
    pub address: String,
    pub online: bool,
    pub reachable: bool,
    pub configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<DaemonStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Discovers, probes, and resolves peer `tasuke-daemon` instances.
#[derive(Clone, Debug)]
pub struct Fleet {
    settings: RemoteSettings,
    tailnet: Option<Arc<dyn Tailnet>>,
    probe_timeout: Duration,
}

impl Fleet {
    /// Build a fleet view from user settings. Outbound discovery works even if
    /// `[remote] enabled = false` on this machine.
    pub fn from_paths(paths: &Paths) -> Fleet {
        let settings = RemoteSettings::load(paths);
        let tailnet = TailscaleCli::find(settings.tailscale.as_deref())
            .map(|cli| Arc::new(cli) as Arc<dyn Tailnet>);
        Fleet { settings, tailnet, probe_timeout: DEFAULT_PROBE_TIMEOUT }
    }

    pub fn with_tailnet(settings: RemoteSettings, tailnet: Option<Arc<dyn Tailnet>>) -> Fleet {
        Fleet { settings, tailnet, probe_timeout: DEFAULT_PROBE_TIMEOUT }
    }

    pub fn with_probe_timeout(mut self, timeout: Duration) -> Fleet {
        self.probe_timeout = timeout;
        self
    }

    /// Discover allowed peer machines and probe online nodes' `Status` in parallel.
    pub fn discover(&self) -> io::Result<Vec<MachineInfo>> {
        let port = self.settings.port();
        let tailnet_peers = match self.discover_tailnet_peers() {
            Ok(peers) => peers,
            Err(e) => {
                if self.settings.machines.is_empty() {
                    if self.tailnet.is_none() {
                        return Ok(Vec::new());
                    }
                    return Err(e);
                }
                Vec::new()
            }
        };

        struct Candidate {
            name: String,
            dns_name: Option<String>,
            address: String,
            online: bool,
            configured: bool,
        }

        let mut seen = HashSet::new();
        let mut candidates = Vec::new();

        for peer in tailnet_peers {
            let key = peer.name.to_ascii_lowercase();
            let override_entry = self
                .settings
                .machines
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&peer.name));

            let (address, online, configured) = if let Some((_, raw_addr)) = override_entry {
                seen.insert(key);
                (format_machine_addr(raw_addr, port), true, true)
            } else {
                seen.insert(key);
                let Some(ip) = peer.addrs.first().copied() else {
                    continue;
                };
                (format_ip_addr(ip, port), peer.online, false)
            };

            candidates.push(Candidate {
                name: peer.name,
                dns_name: peer.dns_name,
                address,
                online,
                configured,
            });
        }

        for (name, raw_addr) in &self.settings.machines {
            let key = name.to_ascii_lowercase();
            if seen.insert(key) {
                candidates.push(Candidate {
                    name: name.clone(),
                    dns_name: None,
                    address: format_machine_addr(raw_addr, port),
                    online: true,
                    configured: true,
                });
            }
        }

        let mut results = std::thread::scope(|scope| {
            let handles: Vec<_> = candidates
                .into_iter()
                .map(|c| {
                    scope.spawn(move || {
                        if !c.online {
                            return MachineInfo {
                                name: c.name,
                                dns_name: c.dns_name,
                                address: c.address,
                                online: false,
                                reachable: false,
                                configured: c.configured,
                                status: None,
                                error: None,
                            };
                        }
                        let client = DaemonClient::machine(&c.address).with_timeout(self.probe_timeout);
                        match client.status() {
                            Ok(status) => MachineInfo {
                                name: c.name,
                                dns_name: c.dns_name,
                                address: c.address,
                                online: true,
                                reachable: true,
                                configured: c.configured,
                                status: Some(status),
                                error: None,
                            },
                            Err(e) => MachineInfo {
                                name: c.name,
                                dns_name: c.dns_name,
                                address: c.address,
                                online: true,
                                reachable: false,
                                configured: c.configured,
                                status: None,
                                error: Some(e.to_string()),
                            },
                        }
                    })
                })
                .collect();

            handles.into_iter().filter_map(|h| h.join().ok()).collect::<Vec<_>>()
        });

        results.sort_by(|a, b| {
            let rank = |m: &MachineInfo| {
                if m.reachable {
                    0_u8
                } else if m.online {
                    1
                } else {
                    2
                }
            };
            rank(a)
                .cmp(&rank(b))
                .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });

        Ok(results)
    }

    /// Resolve a machine name, alias in `[remote.machines]`, DNS name, or
    /// host/address into a [`DaemonClient`].
    pub fn resolve(&self, target: &str) -> DaemonClient {
        let trimmed = target.trim();
        let port = self.settings.port();

        if let Some((_, raw_addr)) = self
            .settings
            .machines
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(trimmed))
        {
            return DaemonClient::machine(&format_machine_addr(raw_addr, port));
        }

        if trimmed.parse::<IpAddr>().is_err() && !trimmed.contains(':')
            && let Ok(peers) = self.discover_tailnet_peers()
        {
            let trimmed_dns = trimmed.trim_end_matches('.');
            if let Some(peer) = peers.into_iter().find(|p| {
                p.name.eq_ignore_ascii_case(trimmed)
                    || p.dns_name
                        .as_deref()
                        .is_some_and(|d| d.eq_ignore_ascii_case(trimmed_dns))
            }) && let Some(ip) = peer.addrs.first().copied()
            {
                return DaemonClient::machine(&format_ip_addr(ip, port));
            }
        }

        DaemonClient::machine(&format_machine_addr(trimmed, port))
    }

    /// Resolve a peer machine's Gate-protected shared-model HTTP proxy URL
    /// (`http://<addr>:<shared_models_port>/v1`) via its daemon `Status`.
    pub fn resolve_shared_model_base_url(&self, target: &str) -> Result<String, String> {
        let client = self.resolve(target).with_timeout(Duration::from_secs(3));
        let addr = client
            .machine_addr()
            .ok_or_else(|| format!("could not resolve tailnet address for {target:?}"))?;
        let status = client.status().map_err(|e| format!("connecting to {target}: {e}"))?;
        let port = status
            .capabilities
            .as_ref()
            .and_then(|c| c.shared_models_port)
            .ok_or_else(|| {
                format!(
                    "{target} isn't sharing local models yet. Run `tasuke machines share-models on` on {target} and try again."
                )
            })?;
        Ok(format!("http://{}/v1", replace_addr_port(addr, port)))
    }

    fn discover_tailnet_peers(&self) -> io::Result<Vec<PeerNode>> {
        let Some(tailnet) = &self.tailnet else {
            return Err(io::Error::new(io::ErrorKind::NotFound, "tailscale command not found"));
        };
        let allow: Vec<String> = self
            .settings
            .allow
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let allowed = if allow.is_empty() {
            vec![tailnet.owner()?]
        } else {
            allow
        };
        let own = tailnet.own_addresses().unwrap_or_default();
        let peers = tailnet.peers()?;
        Ok(peers
            .into_iter()
            .filter(|p| !p.tagged)
            .filter(|p| allowed.iter().any(|a| a.eq_ignore_ascii_case(&p.login)))
            .filter(|p| p.addrs.iter().any(|ip| !own.contains(ip)))
            .collect())
    }
}

fn format_ip_addr(ip: IpAddr, port: u16) -> String {
    match ip {
        IpAddr::V4(v4) => format!("{v4}:{port}"),
        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
    }
}

fn replace_addr_port(addr: &str, new_port: u16) -> String {
    let trimmed = addr.trim();
    if let Some((host, port)) = trimmed.rsplit_once(':')
        && port.parse::<u16>().is_ok()
        && (!host.contains(':') || (host.starts_with('[') && host.ends_with(']')))
    {
        return format!("{host}:{new_port}");
    }
    if trimmed.contains(':') && !trimmed.starts_with('[') {
        format!("[{trimmed}]:{new_port}")
    } else {
        format!("{trimmed}:{new_port}")
    }
}

fn format_machine_addr(host: &str, default_port: u16) -> String {
    let host = host.trim();
    let has_port = host.rsplit_once(':').is_some_and(|(h, p)| {
        p.parse::<u16>().is_ok() && (!h.contains(':') || (h.starts_with('[') && h.ends_with(']')))
    });
    if has_port {
        host.to_owned()
    } else if host.contains(':') {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        format!("[{bare}]:{default_port}")
    } else {
        format!("{host}:{default_port}")
    }
}

/// [`FleetBridge`] implementation backed by [`Fleet`] and [`DaemonClient`].
#[derive(Clone, Debug)]
pub struct DaemonFleetBridge {
    fleet: Fleet,
}

impl DaemonFleetBridge {
    pub fn new(fleet: Fleet) -> DaemonFleetBridge {
        DaemonFleetBridge { fleet }
    }

    pub fn from_paths(paths: &Paths) -> DaemonFleetBridge {
        DaemonFleetBridge { fleet: Fleet::from_paths(paths) }
    }
}

fn local_hostname() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn is_local_target(target: &str, local_name: &str) -> bool {
    target.eq_ignore_ascii_case("local")
        || target.eq_ignore_ascii_case("this")
        || target.eq_ignore_ascii_case("this computer")
        || target.eq_ignore_ascii_case("localhost")
        || target.eq_ignore_ascii_case(local_name)
}

fn collect_local_telemetry(refresh: bool) -> tasuke_models::MachineTelemetry {
    match DaemonClient::default_user()
        .with_timeout(Duration::from_secs(4))
        .get_telemetry(refresh)
    {
        Ok(t) => t,
        Err(_) => {
            static FALLBACK: std::sync::OnceLock<crate::telemetry::TelemetryCollector> = std::sync::OnceLock::new();
            FALLBACK
                .get_or_init(crate::telemetry::TelemetryCollector::new)
                .collect(refresh)
        }
    }
}

fn is_connect_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::TimedOut
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::NotFound
            | io::ErrorKind::HostUnreachable
            | io::ErrorKind::NetworkUnreachable
    )
}

fn format_telemetry_peer_error(err: &io::Error) -> String {
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("unknown variant") || lower.contains("get_telemetry") || lower.contains("invalid request") {
        "peer daemon does not support GetTelemetry yet (update tasuke-daemon)".into()
    } else {
        msg
    }
}

impl FleetBridge for DaemonFleetBridge {
    fn list_machines(&self) -> Result<Vec<FleetMachineSummary>, String> {
        let found = self.fleet.discover().map_err(|e| e.to_string())?;
        Ok(found
            .into_iter()
            .map(|m| {
                let model = m
                    .status
                    .as_ref()
                    .and_then(|s| s.model.as_deref().filter(|id| !id.is_empty()).map(|id| match s.provider {
                        Some(p) => format!("{}/{id}", p.as_str()),
                        None => id.to_owned(),
                    }));
                let caps = m.status.as_ref().and_then(|s| s.capabilities.as_ref());
                FleetMachineSummary {
                    name: m.name,
                    dns_name: m.dns_name,
                    address: m.address,
                    online: m.online,
                    reachable: m.reachable,
                    has_model: caps.is_some_and(|c| c.has_model),
                    remote_tools: caps.is_some_and(|c| c.remote_tools),
                    model,
                    hardware: caps.and_then(|c| c.hardware.clone()),
                    projects: caps.map(|c| c.projects.clone()).unwrap_or_default(),
                    shared_models_port: caps.and_then(|c| c.shared_models_port),
                    shared_models: caps.map(|c| c.shared_models.clone()).unwrap_or_default(),
                    active_turns: m.status.as_ref().map_or(0, |s| s.active_turns),
                    error: m.error,
                }
            })
            .collect())
    }

    fn resolve_shared_model_base_url(&self, machine: &str) -> Result<String, String> {
        self.fleet.resolve_shared_model_base_url(machine)
    }

    fn machine_telemetry(
        &self,
        machine: Option<&str>,
        refresh: bool,
    ) -> Result<Vec<FleetTelemetryEntry>, String> {
        let local_name = local_hostname().unwrap_or_else(|| "this-computer".to_owned());
        if let Some(target) = machine.map(str::trim).filter(|s| !s.is_empty()) {
            if is_local_target(target, &local_name) {
                let tel = collect_local_telemetry(refresh);
                return Ok(vec![FleetTelemetryEntry {
                    name: local_name,
                    is_local: true,
                    reachable: true,
                    telemetry: Some(tel),
                    error: None,
                }]);
            }
            let client = self.fleet.resolve(target).with_timeout(Duration::from_secs(5));
            return match client.get_telemetry(refresh) {
                Ok(tel) => Ok(vec![FleetTelemetryEntry {
                    name: target.to_owned(),
                    is_local: false,
                    reachable: true,
                    telemetry: Some(tel),
                    error: None,
                }]),
                Err(e) => Ok(vec![FleetTelemetryEntry {
                    name: target.to_owned(),
                    is_local: false,
                    reachable: !is_connect_error(&e),
                    telemetry: None,
                    error: Some(format_telemetry_peer_error(&e)),
                }]),
            };
        }

        let discovered = self.fleet.discover().unwrap_or_default();
        let mut entries: Vec<FleetTelemetryEntry> = Vec::with_capacity(1 + discovered.len());

        std::thread::scope(|scope| {
            let local_handle = scope.spawn(move || collect_local_telemetry(refresh));
            let peer_handles: Vec<_> = discovered
                .into_iter()
                .map(|m| {
                    scope.spawn(move || {
                        if !m.reachable {
                            return FleetTelemetryEntry {
                                name: m.name,
                                is_local: false,
                                reachable: false,
                                telemetry: None,
                                error: m.error.or_else(|| {
                                    Some(if m.online {
                                        "tasuke-daemon unreachable".into()
                                    } else {
                                        "offline on tailnet".into()
                                    })
                                }),
                            };
                        }
                        let client = DaemonClient::machine(&m.address).with_timeout(Duration::from_secs(5));
                        match client.get_telemetry(refresh) {
                            Ok(tel) => FleetTelemetryEntry {
                                name: m.name,
                                is_local: false,
                                reachable: true,
                                telemetry: Some(tel),
                                error: None,
                            },
                            Err(e) => FleetTelemetryEntry {
                                name: m.name,
                                is_local: false,
                                reachable: true,
                                telemetry: None,
                                error: Some(format_telemetry_peer_error(&e)),
                            },
                        }
                    })
                })
                .collect();

            if let Ok(tel) = local_handle.join() {
                entries.push(FleetTelemetryEntry {
                    name: local_name,
                    is_local: true,
                    reachable: true,
                    telemetry: Some(tel),
                    error: None,
                });
            }
            for h in peer_handles {
                if let Ok(entry) = h.join() {
                    entries.push(entry);
                }
            }
        });

        Ok(entries)
    }

    fn run_tool(
        &self,
        machine: &str,
        tool: &str,
        arguments: serde_json::Value,
        act: bool,
        permission_mode: tasuke_models::PermissionMode,
        project: Option<&str>,
    ) -> Result<FleetToolOutcome, String> {
        let client = self.fleet.resolve(machine);
        match client
            .run_tool(tool, arguments, Some(act), Some(permission_mode), project.map(str::to_owned))
            .map_err(|e| format!("{machine}: {e}"))?
        {
            RemoteToolResult::Completed { call, output } => Ok(FleetToolOutcome::Completed { call, output }),
            RemoteToolResult::NeedsApproval { approval_id, call, reason } => {
                Ok(FleetToolOutcome::NeedsApproval { approval_id, call, reason })
            }
        }
    }

    fn approve_tool(&self, machine: &str, approval_id: &str, decision: Decision) -> Result<ToolOutput, String> {
        let client = self.fleet.resolve(machine);
        match client
            .approve_tool(approval_id, decision)
            .map_err(|e| format!("{machine}: {e}"))?
        {
            RemoteToolResult::Completed { output, .. } => Ok(output),
            RemoteToolResult::NeedsApproval { .. } => {
                Err(format!("{machine}: unexpected pending state after approval"))
            }
        }
    }

    fn dispatch_turn(
        &self,
        machine: &str,
        request: &str,
        opts: &FleetDispatchOptions,
        cancel: &AtomicBool,
    ) -> Result<FleetDispatchResult, String> {
        let client = self.fleet.resolve(machine);
        let status = client.status().map_err(|e| format!("connecting to {machine}: {e}"))?;
        if status.capabilities.as_ref().is_some_and(|c| !c.has_model) {
            return Err(format!(
                "{machine} has no model configured (tools-only). Use machine_run, machine_read_file, machine_write_file, or machine_edit_file instead."
            ));
        }

        let overrides = TurnOverrides {
            act: Some(opts.act),
            permission_mode: Some(opts.permission_mode),
            project: opts.project.clone(),
            ..TurnOverrides::default()
        };

        if !opts.wait {
            let (sid, tid) = client
                .start_turn(opts.session_id.clone(), request, TurnSource::Chat, overrides, None)
                .map_err(|e| format!("starting turn on {machine}: {e}"))?;
            return Ok(FleetDispatchResult {
                machine: machine.to_owned(),
                session_id: sid.clone(),
                turn_id: tid,
                status: "running".into(),
                summary: format!("Started turn {tid} on {machine} in session {sid}."),
            });
        }

        let sid = match &opts.session_id {
            Some(id) => id.clone(),
            None => client
                .create_session()
                .map_err(|e| format!("creating session on {machine}: {e}"))?,
        };
        let mut sub = client
            .subscribe(Some(sid.clone()))
            .map_err(|e| format!("subscribing to {machine}: {e}"))?;
        sub.set_read_timeout(Some(Duration::from_millis(200)))
            .map_err(|e| format!("configuring stream timeout on {machine}: {e}"))?;

        let (started_sid, tid) = client
            .start_turn(Some(sid), request, TurnSource::Chat, overrides, None)
            .map_err(|e| format!("starting turn on {machine}: {e}"))?;

        let wait_secs = opts.wait_timeout_seconds.clamp(5, 300);
        let deadline = Instant::now() + Duration::from_secs(u64::from(wait_secs));
        let mut answer = String::new();
        let mut errors = Vec::new();
        let mut notices = Vec::new();

        loop {
            if cancel.load(Ordering::SeqCst) {
                let _ = client.cancel(started_sid.clone());
                return Err(format!("cancelled dispatched turn on {machine} (session {started_sid})"));
            }
            if Instant::now() >= deadline {
                let mut summary = format!(
                    "Turn {tid} on {machine} (session {started_sid}) is still running after {wait_secs}s. Use machine_session to inspect it later."
                );
                if !answer.trim().is_empty() {
                    summary.push_str("\n\nPartial response:\n");
                    summary.push_str(answer.trim());
                }
                return Ok(FleetDispatchResult {
                    machine: machine.to_owned(),
                    session_id: started_sid,
                    turn_id: tid,
                    status: "running".into(),
                    summary,
                });
            }

            let ev = match sub.next_event() {
                Ok(Some(ev)) => ev,
                Ok(None) => {
                    return Ok(FleetDispatchResult {
                        machine: machine.to_owned(),
                        session_id: started_sid,
                        turn_id: tid,
                        status: "ended".into(),
                        summary: answer.trim().to_owned(),
                    });
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => continue,
                Err(e) => return Err(format!("reading events from {machine} (session {started_sid}): {e}")),
            };

            let DaemonEvent::TurnEvent { session_id, turn_id, event } = ev else {
                continue;
            };
            if session_id != started_sid || turn_id != tid {
                continue;
            }
            match event {
                Event::TextDelta { text } => answer.push_str(&text),
                Event::Error { text, .. } => errors.push(text),
                Event::Notice { text, .. } => notices.push(text),
                Event::ToolCall { call, needs, .. } if needs.asks() => {
                    return Ok(FleetDispatchResult {
                        machine: machine.to_owned(),
                        session_id: started_sid.clone(),
                        turn_id: tid,
                        status: "waiting_for_approval".into(),
                        summary: format!(
                            "Turn {tid} on {machine} (session {started_sid}) is waiting for approval for: {}. Approve it on {machine} and inspect progress with machine_session.",
                            call.summary()
                        ),
                    });
                }
                Event::TurnFinished { reason, .. } => {
                    let status = match reason {
                        FinishReason::Answered => "answered",
                        FinishReason::Length => "length",
                        FinishReason::StepBudget => "step_budget",
                        FinishReason::TimeLimit => "time_limit",
                        FinishReason::Cancelled => "cancelled",
                        FinishReason::Failed => "failed",
                    };
                    let summary = if !answer.trim().is_empty() {
                        answer.trim().to_owned()
                    } else if !errors.is_empty() {
                        errors.join("\n")
                    } else if !notices.is_empty() {
                        notices.join("\n")
                    } else {
                        format!("Turn finished with status {status}.")
                    };
                    return Ok(FleetDispatchResult {
                        machine: machine.to_owned(),
                        session_id: started_sid,
                        turn_id: tid,
                        status: status.into(),
                        summary,
                    });
                }
                _ => {}
            }
        }
    }

    fn list_sessions(&self, machine: &str) -> Result<Vec<FleetSessionSummary>, String> {
        let client = self.fleet.resolve(machine);
        let sessions = client.list_sessions().map_err(|e| format!("{machine}: {e}"))?;
        Ok(sessions
            .into_iter()
            .map(|s| FleetSessionSummary {
                id: s.id,
                title: s.title,
                project: s.project,
                running: s.running,
            })
            .collect())
    }

    fn read_session(&self, machine: &str, session_id: &SessionId) -> Result<FleetSessionDetail, String> {
        let client = self.fleet.resolve(machine);
        let sessions = client.list_sessions().map_err(|e| format!("{machine}: {e}"))?;
        let running = sessions.iter().any(|s| &s.id == session_id && s.running);
        let entries = client
            .get_transcript(session_id.clone())
            .map_err(|e| format!("{machine}: {e}"))?;
        Ok(FleetSessionDetail {
            machine: machine.to_owned(),
            session_id: session_id.clone(),
            running,
            transcript_summary: format_transcript_summary(&entries),
        })
    }
}

fn format_transcript_summary(entries: &[TranscriptEntry]) -> String {
    const MAX_BYTES: usize = 12 * 1024;
    let mut out = String::new();
    let mut assistant = String::new();
    let flush_assistant = |buf: &mut String, dst: &mut String| {
        let trimmed = buf.trim();
        if !trimmed.is_empty() {
            dst.push_str("Assistant: ");
            dst.push_str(trimmed);
            dst.push('\n');
        }
        buf.clear();
    };

    for entry in entries {
        match entry {
            TranscriptEntry::User { turn, text, .. } => {
                flush_assistant(&mut assistant, &mut out);
                out.push_str(&format!("\n[Turn {} User] {}\n", turn.0, text.trim()));
            }
            TranscriptEntry::Event { event, .. } => match event {
                Event::TextDelta { text } => assistant.push_str(text),
                Event::ReasoningDelta { .. } => {}
                Event::ToolCall { call, needs, .. } => {
                    flush_assistant(&mut assistant, &mut out);
                    let note = if needs.asks() { " (needs approval)" } else { "" };
                    out.push_str(&format!("  -> {}{note}\n", call.summary()));
                }
                Event::ToolOutput { output, .. } => {
                    flush_assistant(&mut assistant, &mut out);
                    let snippet: String = output.text.trim().chars().take(320).collect();
                    if snippet.is_empty() {
                        out.push_str(&format!("  <- {:?}\n", output.status));
                    } else {
                        out.push_str(&format!("  <- {:?}: {snippet}\n", output.status));
                    }
                }
                Event::Notice { text, .. } => {
                    flush_assistant(&mut assistant, &mut out);
                    out.push_str(&format!("  [notice] {text}\n"));
                }
                Event::Error { text, .. } => {
                    flush_assistant(&mut assistant, &mut out);
                    out.push_str(&format!("  [error] {text}\n"));
                }
                Event::TurnFinished { reason, .. } => {
                    flush_assistant(&mut assistant, &mut out);
                    out.push_str(&format!("[Turn finished: {reason:?}]\n"));
                }
                _ => {}
            },
        }
    }
    flush_assistant(&mut assistant, &mut out);

    if out.is_empty() {
        return "No transcript entries yet.".into();
    }
    if out.len() <= MAX_BYTES {
        return out;
    }
    let mut start = out.len() - MAX_BYTES;
    while !out.is_char_boundary(start) {
        start += 1;
    }
    format!("...(earlier transcript truncated)\n{}", &out[start..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::thread;

    use tasuke_agent::{DataDir, Options};

    use crate::remote::{Identity, RemoteListen};
    use crate::server::{DaemonConfig, DaemonHandle};
    use crate::tts::TtsBackend;
    use crate::voice::VoiceConfig;

    #[derive(Debug)]
    struct MockTailnet {
        own: Vec<IpAddr>,
        owner: String,
        nodes: Vec<PeerNode>,
    }

    impl Tailnet for MockTailnet {
        fn own_addresses(&self) -> io::Result<Vec<IpAddr>> {
            Ok(self.own.clone())
        }
        fn owner(&self) -> io::Result<String> {
            Ok(self.owner.clone())
        }
        fn whois(&self, ip: IpAddr) -> io::Result<Option<Identity>> {
            Ok(self
                .nodes
                .iter()
                .find(|n| n.addrs.contains(&ip))
                .map(|n| Identity { login: n.login.clone(), machine: n.name.clone(), tagged: n.tagged }))
        }
        fn peers(&self) -> io::Result<Vec<PeerNode>> {
            Ok(self.nodes.clone())
        }
    }

    fn temp_root(label: &str) -> PathBuf {
        let base = std::env::temp_dir();
        let base = if base.as_os_str().len() > 40 && std::path::Path::new("/tmp").is_dir() {
            PathBuf::from("/tmp")
        } else {
            base
        };
        let p = base.join(format!("tf-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn discover_probes_in_parallel_sorts_and_resolves_aliases() {
        let root = temp_root("discover");
        let opts = Options::new("", "gemma4:26b-a4b");
        let mut voice = VoiceConfig::default();
        voice.tts.backend = TtsBackend::Disabled;

        let fake_remote_tailnet = crate::remote::tests::FakeTailnet {
            own: vec!["100.64.0.1".parse().unwrap()],
            owner: "me@example.com".into(),
            peers: vec![(
                "127.0.0.1".parse().unwrap(),
                Identity { login: "me@example.com".into(), machine: "laptop".into(), tagged: false },
            )],
        };

        let cfg = DaemonConfig {
            socket: root.join("agent.sock"),
            paths: Paths::under(&root),
            data_dir: DataDir::new(root.join("data")),
            default_options: Some(opts),
            voice: Some(voice),
            enable_voice_monitor: false,
            remote: Some(RemoteListen {
                settings: RemoteSettings { enabled: true, ..RemoteSettings::default() },
                tailnet: Arc::new(fake_remote_tailnet),
                bind: Some(vec!["127.0.0.1:0".parse().unwrap()]),
                bind_models: None,
                models_upstream: None,
            }),
        };
        let daemon = DaemonHandle::start(cfg).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while daemon.remote_addrs().is_empty() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let live_addr = daemon.remote_addrs()[0];

        // Reserve a closed port so probing fails cleanly with ConnectionRefused.
        let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_addr = closed_listener.local_addr().unwrap();
        drop(closed_listener);

        let mut machines = HashMap::new();
        machines.insert("sekka-5090".into(), live_addr.to_string());
        machines.insert("unreachable-box".into(), closed_addr.to_string());

        let mock_tailnet = MockTailnet {
            own: vec!["100.64.0.1".parse().unwrap()],
            owner: "me@example.com".into(),
            nodes: vec![
                PeerNode {
                    name: "sekka-5090".into(),
                    dns_name: Some("sekka-5090.tail0.ts.net".into()),
                    addrs: vec!["100.64.0.2".parse().unwrap()],
                    login: "me@example.com".into(),
                    os: Some("linux".into()),
                    online: true,
                    tagged: false,
                },
                PeerNode {
                    name: "mini8600".into(),
                    dns_name: Some("mini8600.tail0.ts.net".into()),
                    addrs: vec!["100.64.0.3".parse().unwrap()],
                    login: "me@example.com".into(),
                    os: Some("linux".into()),
                    online: false,
                    tagged: false,
                },
                PeerNode {
                    name: "guest-box".into(),
                    dns_name: None,
                    addrs: vec!["100.64.0.4".parse().unwrap()],
                    login: "guest@example.com".into(),
                    os: Some("linux".into()),
                    online: true,
                    tagged: false,
                },
                PeerNode {
                    name: "tagged-ci".into(),
                    dns_name: None,
                    addrs: vec!["100.64.0.5".parse().unwrap()],
                    login: "me@example.com".into(),
                    os: Some("linux".into()),
                    online: true,
                    tagged: true,
                },
            ],
        };

        let settings = RemoteSettings { enabled: false, port: None, share_models: false, models_port: None, allow: Vec::new(), machines, tailscale: None };
        let fleet = Fleet::with_tailnet(settings, Some(Arc::new(mock_tailnet)))
            .with_probe_timeout(Duration::from_millis(500));

        let found = fleet.discover().unwrap();
        let names: Vec<&str> = found.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, vec!["sekka-5090", "unreachable-box", "mini8600"], "{found:?}");

        let gpu = &found[0];
        assert!(gpu.reachable);
        assert!(gpu.configured);
        let caps = gpu.status.as_ref().unwrap().capabilities.as_ref().unwrap();
        assert!(caps.has_model);
        assert!(caps.remote_tools);

        let down = &found[1];
        assert!(down.online);
        assert!(!down.reachable);
        assert!(down.error.is_some());

        let offline = &found[2];
        assert!(!offline.online);
        assert!(!offline.reachable);
        assert!(offline.error.is_none());

        // `resolve` handles static alias (case-insensitive) and tailnet short/DNS names.
        assert_eq!(fleet.resolve("SEKKA-5090").machine_addr(), Some(live_addr.to_string().as_str()));
        assert_eq!(fleet.resolve("mini8600").machine_addr(), Some("100.64.0.3:8739"));
        assert_eq!(fleet.resolve("mini8600.tail0.ts.net").machine_addr(), Some("100.64.0.3:8739"));

        daemon.client().shutdown().unwrap();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }

    fn spawn_test_llm(
        replies: Vec<serde_json::Value>,
    ) -> (String, Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        use std::io::{Read, Write};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_bg = seen.clone();

        thread::spawn(move || {
            let mut queue = std::collections::VecDeque::from(replies);
            while let Ok((mut stream, _)) = listener.accept() {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let Ok(n) = stream.read(&mut tmp) else { break };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&buf[..pos]);
                        for line in headers.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(he) = header_end
                        && buf.len() >= he + content_len
                    {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf[..header_end.unwrap_or(buf.len())]);
                if head.starts_with("GET /health") {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
                    continue;
                }
                if head.starts_with("GET /props") {
                    let props = r#"{"default_generation_settings":{"n_ctx":32768}}"#;
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{props}", props.len());
                    let _ = stream.write_all(resp.as_bytes());
                    continue;
                }
                if let Some(he) = header_end
                    && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&buf[he..])
                {
                    seen_bg.lock().unwrap().push(val);
                }
                let next = queue.pop_front().unwrap_or_else(|| serde_json::json!({"text": "done"}));
                let sse = if let Some(text) = next.get("text").and_then(|v| v.as_str()) {
                    let c = serde_json::json!({"choices": [{"delta": {"content": text}, "finish_reason": null}]});
                    let e = serde_json::json!({"choices": [{"delta": {}, "finish_reason": "stop"}]});
                    format!("data: {c}\n\ndata: {e}\n\ndata: [DONE]\n\n")
                } else {
                    let name = next["name"].as_str().unwrap();
                    let args = next["arguments"].to_string();
                    let c = serde_json::json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call_1", "type": "function", "function": {"name": name, "arguments": args}}]}, "finish_reason": null}]});
                    let e = serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]});
                    format!("data: {c}\n\ndata: {e}\n\ndata: [DONE]\n\n")
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{sse}",
                    sse.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                if queue.is_empty() {
                    break;
                }
            }
        });

        (format!("http://{addr}/v1"), seen)
    }

    #[test]
    fn agent_orchestrates_model_less_and_autonomous_peers_without_transitive_hops() {
        let root = temp_root("3node");
        let root_b = root.join("node-b");
        let root_c = root.join("node-c");
        let root_a = root.join("node-a");
        fs::create_dir_all(&root_b).unwrap();
        fs::create_dir_all(&root_c).unwrap();
        fs::create_dir_all(&root_a).unwrap();

        let make_tailnet = || crate::remote::tests::FakeTailnet {
            own: vec!["100.64.0.1".parse().unwrap()],
            owner: "me@example.com".into(),
            peers: vec![(
                "127.0.0.1".parse().unwrap(),
                Identity { login: "me@example.com".into(), machine: "laptop".into(), tagged: false },
            )],
        };

        // Node B: model-less daemon (`Options::new("", "")`).
        let mut voice_b = VoiceConfig::default();
        voice_b.tts.backend = TtsBackend::Disabled;
        let cfg_b = DaemonConfig {
            socket: root_b.join("agent.sock"),
            paths: Paths::under(&root_b),
            data_dir: DataDir::new(root_b.join("data")),
            default_options: Some(Options::new("", "")),
            voice: Some(voice_b),
            enable_voice_monitor: false,
            remote: Some(RemoteListen {
                settings: RemoteSettings { enabled: true, ..RemoteSettings::default() },
                tailnet: Arc::new(make_tailnet()),
                bind: Some(vec!["127.0.0.1:0".parse().unwrap()]),
                bind_models: None,
                models_upstream: None,
            }),
        };
        let daemon_b = DaemonHandle::start(cfg_b).unwrap();

        // Node C: autonomous daemon with a fake LLM. Notice we intentionally set
        // `o_c.fleet = Some(...)` on base options to verify `remote::restrict_options`
        // strips it on incoming remote turns (blocking transitive hops).
        let (llm_c_url, seen_c) = spawn_test_llm(vec![serde_json::json!({"text": "Node C reporting ready."})]);
        let mut opts_c = Options::new(llm_c_url, "qwen4");
        opts_c.data_dir = DataDir::new(root_c.join("data"));
        opts_c.act = true;
        opts_c.set_permission_mode(tasuke_models::PermissionMode::Auto);
        let dummy_fleet = Arc::new(DaemonFleetBridge::new(Fleet::with_tailnet(
            RemoteSettings::default(),
            None,
        )));
        opts_c.fleet = Some(dummy_fleet);

        let mut voice_c = VoiceConfig::default();
        voice_c.tts.backend = TtsBackend::Disabled;
        let cfg_c = DaemonConfig {
            socket: root_c.join("agent.sock"),
            paths: Paths::under(&root_c),
            data_dir: DataDir::new(root_c.join("data")),
            default_options: Some(opts_c),
            voice: Some(voice_c),
            enable_voice_monitor: false,
            remote: Some(RemoteListen {
                settings: RemoteSettings { enabled: true, ..RemoteSettings::default() },
                tailnet: Arc::new(make_tailnet()),
                bind: Some(vec!["127.0.0.1:0".parse().unwrap()]),
                bind_models: None,
                models_upstream: None,
            }),
        };
        let daemon_c = DaemonHandle::start(cfg_c).unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while (daemon_b.remote_addrs().is_empty() || daemon_c.remote_addrs().is_empty())
            && std::time::Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(10));
        }
        let addr_b = daemon_b.remote_addrs()[0];
        let addr_c = daemon_c.remote_addrs()[0];

        let target_file = root_b.join("written_from_a.txt");
        let (llm_a_url, seen_a) = spawn_test_llm(vec![
            serde_json::json!({"name": "list_machines", "arguments": {}}),
            serde_json::json!({
                "name": "machine_run",
                "arguments": {
                    "machine": "mini8600",
                    "command": "grep NoNewPrivs /proc/self/status",
                    "purpose": "verify sandbox"
                }
            }),
            serde_json::json!({
                "name": "machine_write_file",
                "arguments": {
                    "machine": "mini8600",
                    "path": target_file.to_string_lossy(),
                    "content": "hello from laptop\n"
                }
            }),
            serde_json::json!({
                "name": "machine_dispatch",
                "arguments": {
                    "machine": "sekka-5090",
                    "request": "report status",
                    "act": false,
                    "wait": true
                }
            }),
            serde_json::json!({"text": "Fleet work complete."}),
        ]);

        let mut machines = HashMap::new();
        machines.insert("mini8600".into(), addr_b.to_string());
        machines.insert("sekka-5090".into(), addr_c.to_string());
        let fleet_a = Fleet::with_tailnet(
            RemoteSettings { enabled: false, port: None, share_models: false, models_port: None, allow: Vec::new(), machines, tailscale: None },
            None,
        )
        .with_probe_timeout(Duration::from_secs(2));
        let bridge_a = Arc::new(DaemonFleetBridge::new(fleet_a));

        let data_a = DataDir::new(root_a.join("data"));
        let session_a = tasuke_agent::Session::create(&data_a).unwrap();
        let mut opts_a = Options::new(llm_a_url, "local-orchestrator");
        opts_a.data_dir = data_a;
        opts_a.act = true;
        opts_a.set_permission_mode(tasuke_models::PermissionMode::Manual);
        opts_a.fleet = Some(bridge_a);

        let turn = tasuke_agent::Agent::start(&session_a, "check the fleet", opts_a);
        let mut events = Vec::new();
        let mut approved_write = false;
        for ev in turn.events() {
            if let Event::ToolCall { id, call, needs } = &ev
                && needs.asks()
            {
                match call {
                    tasuke_agent::ToolCall::MachineWriteFile { machine, diff, .. } => {
                        assert_eq!(machine, "mini8600");
                        assert!(diff.contains("+hello from laptop"), "{diff}");
                        assert!(
                            matches!(needs, tasuke_agent::Approval::Ask { reason } if reason.contains("[mini8600]")),
                            "{needs:?}"
                        );
                        approved_write = true;
                        turn.decide(id, Decision::Allow);
                    }
                    other => panic!("unexpected approval card: {other:?}"),
                }
            }
            events.push(ev);
        }
        turn.join();

        assert!(approved_write, "expected interactive approval for machine_write_file");
        assert!(matches!(
            events.last(),
            Some(Event::TurnFinished { reason: FinishReason::Answered, .. })
        ));
        assert_eq!(fs::read_to_string(&target_file).unwrap(), "hello from laptop\n");

        // Verify Node A's LLM observed all 4 tool outputs (discovery, sandboxed NoNewPrivs, write, dispatch).
        let reqs_a = seen_a.lock().unwrap();
        let last_a = reqs_a.last().unwrap().to_string();
        assert!(last_a.contains("tools-only (no model)"), "{last_a}");
        assert!(last_a.contains("model=qwen4"), "{last_a}");
        assert!(last_a.contains("NoNewPrivs:\\t1"), "{last_a}");
        assert!(last_a.contains("Node C reporting ready."), "{last_a}");

        // Verify Node C's LLM NEVER received any fleet tools (no transitive hopping).
        let reqs_c = seen_c.lock().unwrap();
        assert_eq!(reqs_c.len(), 1);
        let offered_c: Vec<&str> = reqs_c[0]["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t.pointer("/function/name").and_then(|n| n.as_str()))
            .collect();
        for forbidden in [
            "list_machines",
            "machine_telemetry",
            "machine_run",
            "machine_read_file",
            "machine_write_file",
            "machine_edit_file",
            "machine_dispatch",
            "machine_session",
        ] {
            assert!(!offered_c.contains(&forbidden), "{forbidden} leaked to remote turn: {offered_c:?}");
        }

        daemon_b.client().shutdown().unwrap();
        daemon_b.join();
        daemon_c.client().shutdown().unwrap();
        daemon_c.join();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn daemon_fleet_bridge_fetches_local_and_peer_telemetry() {
        let root = temp_root("fleet-telemetry");
        let paths = Paths::under(&root);
        fs::create_dir_all(&paths.config_dir).unwrap();
        let data_dir = DataDir::new(root.join("data"));
        let socket = root.join("peer.sock");

        let mut voice = VoiceConfig::default();
        voice.tts.backend = TtsBackend::Disabled;
        let fake_tailnet = crate::remote::tests::FakeTailnet {
            own: vec!["100.64.0.1".parse().unwrap()],
            owner: "me@example.com".into(),
            peers: vec![(
                "127.0.0.1".parse().unwrap(),
                Identity { login: "me@example.com".into(), machine: "peer-1".into(), tagged: false },
            )],
        };
        let daemon = DaemonHandle::start(DaemonConfig {
            socket,
            paths,
            data_dir,
            default_options: None,
            voice: Some(voice),
            enable_voice_monitor: false,
            remote: Some(RemoteListen {
                settings: RemoteSettings { enabled: true, ..RemoteSettings::default() },
                tailnet: Arc::new(fake_tailnet),
                bind: Some(vec!["127.0.0.1:0".parse().unwrap()]),
                bind_models: None,
                models_upstream: None,
            }),
        })
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while daemon.remote_addrs().is_empty() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let addr = daemon.remote_addrs()[0];

        let mut settings = RemoteSettings::default();
        settings.machines.insert("peer-box".into(), addr.to_string());
        let bridge = DaemonFleetBridge::new(Fleet::with_tailnet(settings, None));

        // Local-only query returns this computer.
        let local = bridge.machine_telemetry(Some("local"), false).unwrap();
        assert_eq!(local.len(), 1);
        assert!(local[0].is_local);
        assert!(local[0].telemetry.as_ref().is_some_and(|t| t.cpu.threads > 0));

        // All-machines query returns both this computer and the live peer daemon in parallel.
        let all = bridge.machine_telemetry(None, false).unwrap();
        assert_eq!(all.len(), 2, "{all:?}");
        assert!(all.iter().any(|e| e.is_local && e.telemetry.is_some()));
        assert!(all.iter().any(|e| !e.is_local && e.name == "peer-box" && e.reachable && e.telemetry.is_some()));

        daemon.stop();
        daemon.join();
        let _ = fs::remove_dir_all(root);
    }
}

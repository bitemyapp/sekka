//! Safe-by-default X11 client lifecycle instrumentation and stderr forwarding.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::time::Instant;

use smithay::xwayland::X11Wm;
use tracing::{debug, warn};

struct AuditedX11Client {
    pid: Option<u32>,
    comm: String,
    unit: Option<String>,
    connected_at: Instant,
}

#[derive(Debug, PartialEq, Eq)]
enum AuditEvent {
    Connected { client_id: u32, pid: Option<u32> },
    Disconnected { client_id: u32 },
}

pub(super) fn spawn_stderr_reader(reader: std::io::PipeReader, audit_clients: bool) {
    let own_pid = std::process::id();
    let _ = std::thread::Builder::new().name("xwayland-stderr".into()).spawn(move || {
        let mut active: HashMap<u32, AuditedX11Client> = HashMap::new();
        let mut saw_first_external = false;
        for line in BufReader::new(reader).lines().map_while(Result::ok) {
            let line = line.trim_end();
            if line.is_empty() {
                continue;
            }
            if audit_clients && line.starts_with("AUDIT:") {
                handle_xwayland_audit_line(line, own_pid, &mut active, &mut saw_first_external);
                continue;
            }
            let is_err = line.contains("(EE)")
                || line.contains("Fatal server error")
                || line.contains("fatal IO error")
                || line.contains("error:");
            if is_err {
                warn!(target: "aizome::xwayland::stderr", "{line}");
            } else {
                debug!(target: "aizome::xwayland::stderr", "{line}");
            }
        }
    });
}

fn parse_xwayland_audit_line(line: &str) -> Option<AuditEvent> {
    let rest = line.strip_prefix("AUDIT:")?;
    let after_client = rest.split_once(" client ")?.1;
    let mut parts = after_client.split_whitespace();
    let client_id: u32 = parts.next()?.parse().ok()?;
    match parts.next()? {
        "connected" => {
            let pid = parts.find_map(|tok| {
                let tok = tok.trim_matches(|c: char| c == '(' || c == ')' || c == ',');
                tok.strip_prefix("pid=").and_then(|v| v.parse::<u32>().ok())
            });
            Some(AuditEvent::Connected { client_id, pid })
        }
        "disconnected" => Some(AuditEvent::Disconnected { client_id }),
        _ => None,
    }
}

fn proc_comm(pid: u32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

fn systemd_unit_from_cgroup(cgroup_text: &str) -> Option<String> {
    for line in cgroup_text.lines() {
        let path = line.rsplit_once(':').map(|(_, p)| p).unwrap_or(line);
        for seg in path.rsplit('/') {
            if seg.ends_with(".service") || seg.ends_with(".scope") {
                return Some(seg.to_string());
            }
        }
    }
    None
}

fn proc_systemd_unit(pid: u32) -> Option<String> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    systemd_unit_from_cgroup(&text)
}

pub(super) fn describe_connected_clients(wm: &X11Wm) -> Vec<String> {
    let own_pid = std::process::id();
    let Ok(pids) = wm.connected_client_pids() else { return Vec::new() };
    pids.into_iter()
        .filter(|&pid| pid != own_pid)
        .filter_map(|pid| {
            let comm = proc_comm(pid);
            (comm != "Xwayland").then(|| format!("{comm}({pid})"))
        })
        .collect()
}

fn handle_xwayland_audit_line(
    line: &str,
    own_pid: u32,
    active: &mut HashMap<u32, AuditedX11Client>,
    saw_first_external: &mut bool,
) {
    match parse_xwayland_audit_line(line) {
        Some(AuditEvent::Connected { client_id, pid }) => {
            if pid == Some(own_pid) {
                return;
            }
            let first = !*saw_first_external;
            *saw_first_external = true;
            let comm = pid.map(proc_comm).unwrap_or_else(|| "unknown".to_string());
            let unit = pid.and_then(proc_systemd_unit);
            active.insert(
                client_id,
                AuditedX11Client { pid, comm: comm.clone(), unit: unit.clone(), connected_at: Instant::now() },
            );
            debug!(
                target: "aizome::xwayland::clients",
                event = "connect",
                first,
                client_id,
                pid,
                comm,
                unit = unit.as_deref().unwrap_or(""),
                active_clients = active.len(),
                "X11 client connected"
            );
        }
        Some(AuditEvent::Disconnected { client_id }) => {
            if let Some(info) = active.remove(&client_id) {
                let duration_ms = info.connected_at.elapsed().as_millis() as u64;
                debug!(
                    target: "aizome::xwayland::clients",
                    event = "disconnect",
                    client_id,
                    pid = info.pid,
                    comm = info.comm,
                    unit = info.unit.as_deref().unwrap_or(""),
                    duration_ms,
                    active_clients = active.len(),
                    "X11 client disconnected"
                );
            }
        }
        None => {
            debug!(target: "aizome::xwayland::clients", "{line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_xwayland_audit_connect_and_disconnect() {
        let conn = "AUDIT: Sat Dec  5 14:28:39 2026: 576279: client 1 connected from local host ( uid=1000 gid=1000 pid=576286 )";
        assert_eq!(parse_xwayland_audit_line(conn), Some(AuditEvent::Connected { client_id: 1, pid: Some(576286) }));

        let disc = "AUDIT: Sat Dec  5 14:28:39 2026: 576279: client 1 disconnected";
        assert_eq!(parse_xwayland_audit_line(disc), Some(AuditEvent::Disconnected { client_id: 1 }));

        assert_eq!(parse_xwayland_audit_line("Xwayland glamor: not available"), None);
    }

    #[test]
    fn extracts_systemd_unit_from_cgroup_v2() {
        let cg = "0::/user.slice/user-1000.slice/user@1000.service/session.slice/pipewire-pulse.service\n";
        assert_eq!(systemd_unit_from_cgroup(cg).as_deref(), Some("pipewire-pulse.service"));

        let scope = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-vlc-123.scope\n";
        assert_eq!(systemd_unit_from_cgroup(scope).as_deref(), Some("app-vlc-123.scope"));

        assert_eq!(systemd_unit_from_cgroup("0::/init.scope\n").as_deref(), Some("init.scope"));
        assert_eq!(systemd_unit_from_cgroup("0::/\n"), None);
    }
}

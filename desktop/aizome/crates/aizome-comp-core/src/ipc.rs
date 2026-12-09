//! The IPC server: newline-delimited JSON on
//! `$XDG_RUNTIME_DIR/aizome.$WAYLAND_DISPLAY.sock`, one response per
//! request, and a stream of events after `subscribe`.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

use aizome_ipc::{Event, Request, Response};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, Mode, PostAction};
use tracing::{debug, info, warn};

use crate::state::State;

/// A client's output beyond this is dropped with the client.
const MAX_BACKLOG: usize = 16 << 20;

struct Conn {
    stream: UnixStream,
    inbuf: Vec<u8>,
    outbuf: Vec<u8>,
    subscribed: bool,
    /// It asked to hold idleness off as Keep Awake (`keep-awake`), which
    /// it does until it closes.
    keep_awake: Option<KeepAwake>,
    /// The socket's authenticated process keeps native command keys for
    /// as long as this connection stays open.
    native_command_keys: Option<i32>,
    /// This connection extended systemd's watchdog for sleep; if it closes
    /// before sending `sleeping: false`, the watchdog restores automatically.
    sleep_hold: bool,
}

/// A connection's hold as Keep Awake.
#[derive(Clone, Copy, Debug)]
struct KeepAwake {
    /// The process that asked, as the socket says.
    pid: Option<i32>,
}

impl KeepAwake {
    /// Who asked, for the log: any program of the session may, not only
    /// Keep Awake's service.
    fn who(self) -> String {
        self.pid.map_or_else(|| "a process the socket doesn't name".to_owned(), |pid| format!("process {pid}"))
    }
}

#[derive(Default)]
pub struct IpcServer {
    pub path: Option<PathBuf>,
    conns: HashMap<u64, Conn>,
    next: u64,
    events_sent: u64,
    /// A connection holding as Keep Awake closed, and idleness hasn't
    /// heard yet.
    keep_awake_changed: bool,
    /// Processes whose native-command-key policy changed; their window
    /// descriptions need to be sent to IPC subscribers again.
    native_command_keys_changed: HashSet<i32>,
}

impl IpcServer {
    pub fn new() -> IpcServer {
        IpcServer::default()
    }

    /// Whether connection `id` is still open and listening for events.
    pub fn is_subscribed(&self, id: u64) -> bool {
        self.conns.get(&id).is_some_and(|c| c.subscribed)
    }

    /// Whether a connection holds idleness off as Keep Awake.
    pub fn keeps_awake(&self) -> bool {
        self.conns.values().any(|c| c.keep_awake.is_some())
    }

    /// The processes of the connections holding as Keep Awake, the
    /// connection made first first.
    pub fn keep_awake_pids(&self) -> impl Iterator<Item = Option<i32>> {
        let mut held: Vec<(u64, Option<i32>)> =
            self.conns.iter().filter_map(|(id, c)| c.keep_awake.map(|k| (*id, k.pid))).collect();
        held.sort_unstable_by_key(|(id, _)| *id);
        held.into_iter().map(|(_, pid)| pid)
    }

    /// Whether a connection holding as Keep Awake has closed since this
    /// was last asked.
    pub fn take_keep_awake_changed(&mut self) -> bool {
        std::mem::take(&mut self.keep_awake_changed)
    }

    /// Whether this process has a live connection asking to receive
    /// native command keys. An unknown PID cannot inherit another app's
    /// registration, even when their desktop IDs are the same.
    pub fn uses_native_command_keys(&self, pid: Option<i32>) -> bool {
        pid.is_some_and(|pid| self.conns.values().any(|c| c.native_command_keys == Some(pid)))
    }

    /// Processes whose window metadata changed since the last event flush.
    pub fn take_native_command_keys_changed(&mut self) -> HashSet<i32> {
        std::mem::take(&mut self.native_command_keys_changed)
    }

    fn register_native_command_keys(&mut self, id: u64) -> Result<(), &'static str> {
        let conn = self.conns.get(&id).ok_or("the native-command-key connection is closed")?;
        let pid = peer_pid(&conn.stream).ok_or("the socket did not identify the calling process")?;
        let changed = !self.uses_native_command_keys(Some(pid));
        self.conns.get_mut(&id).unwrap().native_command_keys = Some(pid);
        if changed {
            self.native_command_keys_changed.insert(pid);
        }
        Ok(())
    }

    /// Whether any connection holds the sleep watchdog extension.
    pub fn has_sleep_hold(&self) -> bool {
        self.conns.values().any(|c| c.sleep_hold)
    }

    /// Forgets connection `id`, and what it held.
    fn close(&mut self, id: u64) -> Option<Conn> {
        let conn = self.conns.remove(&id)?;
        if let Some(hold) = conn.keep_awake {
            info!("the keep-awake connection of {} closed: its hold on idleness goes with it", hold.who());
            self.keep_awake_changed = true;
        }
        if let Some(pid) = conn.native_command_keys
            && !self.uses_native_command_keys(Some(pid))
        {
            self.native_command_keys_changed.insert(pid);
        }
        if conn.sleep_hold && !self.has_sleep_hold() {
            info!("the sleep-prepare connection closed: restoring systemd watchdog");
            let _ = crate::watchdog::prepare_for_sleep(false);
        }
        Some(conn)
    }

    /// Binds the socket and starts accepting connections.
    pub fn listen(state: &mut State) -> io::Result<PathBuf> {
        let display = state.az.socket_name.to_string_lossy().into_owned();
        let path = aizome_ipc::socket_path_for(&display);
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        state
            .az
            .lh
            .insert_source(Generic::new(listener, Interest::READ, Mode::Level), |_, listener, state: &mut State| {
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => state.ipc_accept(stream),
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(e) => {
                            warn!("IPC accept: {e}");
                            break;
                        }
                    }
                }
                Ok(PostAction::Continue)
            })
            .map_err(|e| io::Error::other(e.to_string()))?;
        info!("IPC on {}", path.display());
        state.az.ipc.path = Some(path.clone());
        Ok(path)
    }

    /// Connections listening for events (the shell's, among them).
    pub fn subscribers(&self) -> usize {
        self.conns.values().filter(|c| c.subscribed).count()
    }

    /// Sends an event to every subscriber.
    pub fn emit(&mut self, event: &Event) {
        if !self.conns.values().any(|c| c.subscribed) {
            return;
        }
        let mut line = match serde_json::to_string(event) {
            Ok(l) => l,
            Err(e) => {
                warn!("IPC event: {e}");
                return;
            }
        };
        line.push('\n');
        self.events_sent += 1;
        for c in self.conns.values_mut().filter(|c| c.subscribed) {
            c.outbuf.extend_from_slice(line.as_bytes());
        }
        self.flush();
    }

    /// Sends an event to subscriber `id` alone: what it asked for, which
    /// no other connection hears.
    pub fn emit_to(&mut self, id: u64, event: &Event) {
        let mut line = match serde_json::to_string(event) {
            Ok(l) => l,
            Err(e) => {
                warn!("IPC event: {e}");
                return;
            }
        };
        line.push('\n');
        let Some(c) = self.conns.get_mut(&id).filter(|c| c.subscribed) else { return };
        c.outbuf.extend_from_slice(line.as_bytes());
        self.events_sent += 1;
        self.flush();
    }

    /// Writes what the sockets take now; drops clients that fall too far
    /// behind or went away.
    pub fn flush(&mut self) {
        let mut dead = Vec::new();
        for (id, c) in self.conns.iter_mut() {
            if c.outbuf.is_empty() {
                continue;
            }
            match c.stream.write(&c.outbuf) {
                Ok(n) => {
                    c.outbuf.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => dead.push(*id),
            }
            if c.outbuf.len() > MAX_BACKLOG {
                dead.push(*id);
            }
        }
        for id in dead {
            if let Some(c) = self.close(id) {
                let _ = c.stream.shutdown(std::net::Shutdown::Both);
            }
        }
    }
}

/// The process at the other end of a connection (`SO_PEERCRED`).
fn peer_pid(stream: &UnixStream) -> Option<i32> {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // Safety: an open socket, and a `ucred` of the length given for the
    // kernel to fill.
    let status = unsafe {
        libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &raw mut len)
    };
    (status == 0 && cred.pid > 0).then_some(cred.pid)
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        if let Some(p) = &self.path {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl State {
    fn ipc_accept(&mut self, stream: UnixStream) {
        if stream.set_nonblocking(true).is_err() {
            return;
        }
        let Ok(reader) = stream.try_clone() else { return };
        let id = self.az.ipc.next;
        self.az.ipc.next += 1;
        let conn = Conn {
            stream,
            inbuf: Vec::new(),
            outbuf: Vec::new(),
            subscribed: false,
            keep_awake: None,
            native_command_keys: None,
            sleep_hold: false,
        };
        self.az.ipc.conns.insert(id, conn);
        let res = self.az.lh.insert_source(
            Generic::new(reader, Interest::READ, Mode::Level),
            move |_, stream, state: &mut State| {
                // Safety: we only read through this handle.
                let stream = unsafe { stream.get_mut() };
                Ok(state.ipc_readable(id, stream))
            },
        );
        if let Err(e) = res {
            warn!("IPC connection: {e}");
            self.az.ipc.close(id);
        }
    }

    fn ipc_readable(&mut self, id: u64, stream: &mut UnixStream) -> PostAction {
        let action = self.ipc_read(id, stream);
        // Keep Awake's connection closed (its service stopped, or died):
        // idleness comes again.
        if self.az.ipc.take_keep_awake_changed() {
            self.idle_holds_changed();
        }
        action
    }

    fn ipc_read(&mut self, id: u64, stream: &mut UnixStream) -> PostAction {
        let mut buf = [0u8; 8192];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => {
                    self.az.ipc.close(id);
                    return PostAction::Remove;
                }
                Ok(n) => {
                    let Some(c) = self.az.ipc.conns.get_mut(&id) else { return PostAction::Remove };
                    c.inbuf.extend_from_slice(&buf[..n]);
                    if c.inbuf.len() > MAX_BACKLOG {
                        self.az.ipc.close(id);
                        return PostAction::Remove;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.az.ipc.close(id);
                    return PostAction::Remove;
                }
            }
        }
        loop {
            let Some(c) = self.az.ipc.conns.get_mut(&id) else { return PostAction::Remove };
            let Some(nl) = c.inbuf.iter().position(|b| *b == b'\n') else { break };
            let line: Vec<u8> = c.inbuf.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&line[..line.len() - 1]).trim().to_string();
            if line.is_empty() {
                continue;
            }
            let response = match serde_json::from_str::<Request>(&line) {
                Ok(Request::Subscribe) => {
                    if let Some(c) = self.az.ipc.conns.get_mut(&id) {
                        c.subscribed = true;
                    }
                    Response::Ok
                }
                // The connection's: the key comes to it alone, and the
                // wait ends with it (Settei gone) or when it says so;
                // another connection's word without a tag changes nothing.
                Ok(Request::CatchKey { tag: Some(tag) }) => {
                    if self.az.ipc.is_subscribed(id) {
                        self.az.keyboards.catch = Some((tag, id));
                        Response::Ok
                    } else {
                        Response::error("subscribe first: the key caught comes to the connection that asks")
                    }
                }
                Ok(Request::CatchKey { tag: None }) => {
                    if self.az.keyboards.catch.as_ref().is_some_and(|(_, c)| *c == id) {
                        self.az.keyboards.catch = None;
                    }
                    Response::Ok
                }
                // The connection's as well: Keep Awake holds idleness off
                // for as long as this one stays open, so the hold goes
                // with its service however that ends.
                Ok(Request::KeepAwake) => {
                    if let Some(c) = self.az.ipc.conns.get_mut(&id)
                        && c.keep_awake.is_none()
                    {
                        let hold = KeepAwake { pid: peer_pid(&c.stream) };
                        c.keep_awake = Some(hold);
                        info!("{} asked for keep-awake: idleness is held off, locked or not", hold.who());
                        self.idle_holds_changed();
                    }
                    Response::Ok
                }
                // The connection's too, kept while it stays open; asked
                // again, in place of what it asked before.
                Ok(Request::CatchKeys { tag, keys, windows }) => {
                    let codes: Result<Vec<u32>, String> = keys.iter().map(|k| crate::requests::key_code(k)).collect();
                    match codes {
                        _ if !self.az.ipc.is_subscribed(id) => {
                            Response::error("subscribe first: the keys caught come to the connection that asks")
                        }
                        Err(e) => Response::error(e),
                        Ok(keys) if keys.is_empty() || windows.is_empty() => {
                            self.az.keyboards.catch_over.remove(&id);
                            Response::Ok
                        }
                        Ok(keys) => {
                            let over = crate::keyboards::CatchOver { tag, keys, windows };
                            self.az.keyboards.catch_over.insert(id, over);
                            Response::Ok
                        }
                    }
                }
                Ok(Request::NativeCommandKeys) => match self.az.ipc.register_native_command_keys(id) {
                    Ok(()) => Response::Ok,
                    Err(message) => Response::error(message),
                },
                Ok(Request::PrepareForSleep { sleeping }) => self.handle_prepare_for_sleep(id, sleeping),
                Ok(req) => {
                    debug!("IPC {req:?}");
                    self.handle_request(req)
                }
                Err(e) => Response::error(format!("bad request: {e}")),
            };
            let mut out = serde_json::to_string(&response)
                .unwrap_or_else(|e| format!("{{\"response\":\"error\",\"message\":\"{e}\"}}"));
            out.push('\n');
            if let Some(c) = self.az.ipc.conns.get_mut(&id) {
                c.outbuf.extend_from_slice(out.as_bytes());
            }
        }
        self.az.ipc.flush();
        if self.az.ipc.conns.contains_key(&id) { PostAction::Continue } else { PostAction::Remove }
    }

    fn handle_prepare_for_sleep(&mut self, id: u64, sleeping: bool) -> Response {
        let Some(conn) = self.az.ipc.conns.get(&id) else {
            return Response::error("the sleep-prepare connection is closed");
        };
        if self.az.children.has_supervised("aizome-shell") {
            let allowed = peer_pid(&conn.stream)
                .and_then(|p| u32::try_from(p).ok())
                .is_some_and(|pid| self.az.children.matches_supervised_pid("aizome-shell", pid));
            if !allowed {
                return Response::error("only aizome-shell may prepare the compositor for sleep");
            }
        }
        if sleeping {
            match crate::watchdog::prepare_for_sleep(true) {
                Ok(()) => {
                    if let Some(c) = self.az.ipc.conns.get_mut(&id) {
                        c.sleep_hold = true;
                    }
                    Response::Ok
                }
                Err(message) => Response::error(message),
            }
        } else {
            if let Some(c) = self.az.ipc.conns.get_mut(&id) {
                c.sleep_hold = false;
            }
            if !self.az.ipc.has_sleep_hold() {
                match crate::watchdog::prepare_for_sleep(false) {
                    Ok(()) => Response::Ok,
                    Err(message) => Response::error(message),
                }
            } else {
                Response::Ok
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection(server: &mut IpcServer, id: u64) -> UnixStream {
        let (stream, peer) = UnixStream::pair().unwrap();
        server.conns.insert(
            id,
            Conn {
                stream,
                inbuf: Vec::new(),
                outbuf: Vec::new(),
                subscribed: false,
                keep_awake: None,
                native_command_keys: None,
                sleep_hold: false,
            },
        );
        peer
    }

    #[test]
    fn native_command_keys_follow_the_authenticated_connections() {
        let mut server = IpcServer::default();
        let _first = connection(&mut server, 1);
        let _second = connection(&mut server, 2);
        let pid = std::process::id() as i32;
        assert!(!server.uses_native_command_keys(Some(pid)));

        server.register_native_command_keys(1).unwrap();
        assert!(server.uses_native_command_keys(Some(pid)));
        assert!(!server.uses_native_command_keys(None));
        assert!(!server.uses_native_command_keys(Some(-1)));
        assert_eq!(server.take_native_command_keys_changed(), HashSet::from([pid]));

        // Repeated announcements and another connection from the same
        // process do not toggle its policy or publish a redundant change.
        server.register_native_command_keys(1).unwrap();
        server.register_native_command_keys(2).unwrap();
        assert!(server.take_native_command_keys_changed().is_empty());
        server.close(1);
        assert!(server.uses_native_command_keys(Some(pid)));
        assert!(server.take_native_command_keys_changed().is_empty());

        server.close(2);
        assert!(!server.uses_native_command_keys(Some(pid)));
        assert_eq!(server.take_native_command_keys_changed(), HashSet::from([pid]));
        assert!(server.register_native_command_keys(2).is_err());
    }

    #[test]
    fn sleep_hold_clears_when_last_holding_connection_closes() {
        let mut server = IpcServer::default();
        let _first = connection(&mut server, 1);
        let _second = connection(&mut server, 2);
        assert!(!server.has_sleep_hold());
        server.conns.get_mut(&1).unwrap().sleep_hold = true;
        server.conns.get_mut(&2).unwrap().sleep_hold = true;
        assert!(server.has_sleep_hold());
        server.close(1);
        assert!(server.has_sleep_hold());
        server.close(2);
        assert!(!server.has_sleep_hold());
    }
}

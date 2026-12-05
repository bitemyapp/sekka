use std::{
    env,
    ffi::OsStr,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    os::unix::{
        io::{AsRawFd, RawFd},
        net::UnixStream,
        process::CommandExt,
    },
    process::{Child, Command},
    sync::{Arc, Mutex},
    thread,
};

use aizome_typestate::Unsettled;
use tracing::{error, info};
use wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use wayland_server::{Client, DisplayHandle};

use crate::{utils::user_data::UserDataMap, wayland::compositor::CompositorClientState};

use super::x11_sockets::{X11Lock, XWaylandSockets, prepare_x11_sockets};

/// Typestate startup machine for `-displayfd` readiness.
///
/// Enforces that:
/// - the X11 WM socket can only be claimed once (in `Starting`),
/// - EOF (`Ok(0)`) on `-displayfd` transitions immediately to `Failed` rather
///   than staying in `Starting` and busy-spinning a level-triggered poll source,
/// - `Ready` and `Failed` are terminal states.
///
/// Calling `poll_readiness` on a terminal `Ready` or `Failed` state does not compile:
///
/// ```compile_fail,E0599
/// use smithay::xwayland::xserver_lifecycle::{Startup, StartupAny};
/// fn illegal(s: smithay::xwayland::xserver_lifecycle::Ready<'_>) {
///     let _ = s.poll_displayfd();
/// }
/// ```
#[allow(missing_docs)]
pub mod xserver_lifecycle {
    #![deny(clippy::wildcard_enum_match_arm)]

    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    use tracing::trace;

    #[derive(Debug)]
    pub struct StartupCtx {
        pub(super) display_number: u32,
        pub(super) display_fd: OwnedFd,
    }

    #[derive(Debug)]
    pub struct StartingData {
        pub(super) x11_socket: UnixStream,
    }

    aizome_typestate::machine! {
        #[derive(Debug)]
        pub struct Startup over StartupCtx {
            #[derive(Debug)]
            stored StartupState;
            typed StartupAny;
            states {
                Init,
                Starting(StartingData),
                Ready,
                Failed,
            }
            branches {
                PollOutcome = Starting | Ready | Failed;
            }
            with_typed(pub);
        }
    }

    /// Result of one non-blocking readiness check on `-displayfd`.
    #[derive(Debug)]
    pub enum PollResult {
        Pending,
        Ready(UnixStream),
        Failed(std::io::Error),
    }

    impl<'s> Init<'s> {
        pub fn arm(self, x11_socket: UnixStream) -> Starting<'s> {
            Starting::enter(self.ctx, StartingData { x11_socket })
        }
    }

    impl<'s> Starting<'s> {
        /// Poll `-displayfd` once. EOF (`Ok(0)`) transitions immediately to `Failed`.
        pub fn poll_displayfd(self) -> (PollOutcome<'s>, PollResult) {
            trace!("checking for XWayland readiness");
            let mut buf = [0u8; 64];
            loop {
                let res = rustix::io::read(&self.ctx.display_fd, &mut buf);
                trace!(?res, "read from XWayland displayfd");
                match res {
                    Ok(0) => {
                        let err = std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "Xwayland closed displayfd before signaling readiness",
                        );
                        return (PollOutcome::Failed(Failed::enter(self.ctx, ())), PollResult::Failed(err));
                    }
                    Ok(len) if buf[..len].contains(&b'\n') => {
                        let sock = self.data.x11_socket;
                        return (PollOutcome::Ready(Ready::enter(self.ctx, ())), PollResult::Ready(sock));
                    }
                    Ok(_) => continue,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        return (PollOutcome::Starting(self), PollResult::Pending);
                    }
                    Err(err) => {
                        return (
                            PollOutcome::Failed(Failed::enter(self.ctx, ())),
                            PollResult::Failed(err.into()),
                        );
                    }
                }
            }
        }
    }

    impl Startup {
        pub(super) fn new_starting(display_number: u32, display_fd: OwnedFd, x11_socket: UnixStream) -> Self {
            let mut m = Self::new(StartupCtx {
                display_number,
                display_fd,
            });
            m.with_typed(|st| match st {
                StartupAny::Init(s) => (s.arm(x11_socket).into(), ()),
                StartupAny::Starting(s) => (s.into(), ()),
                StartupAny::Ready(s) => (s.into(), ()),
                StartupAny::Failed(s) => (s.into(), ()),
            });
            m
        }

        pub(super) fn take_socket(&mut self) -> std::io::Result<Option<UnixStream>> {
            self.with_typed(|st| match st {
                StartupAny::Starting(s) => match s.poll_displayfd() {
                    (next, PollResult::Pending) => (next.into(), Ok(None)),
                    (next, PollResult::Ready(sock)) => (next.into(), Ok(Some(sock))),
                    (next, PollResult::Failed(err)) => (next.into(), Err(err)),
                },
                StartupAny::Init(s) => (s.into(), Ok(None)),
                StartupAny::Ready(s) => (s.into(), Ok(None)),
                StartupAny::Failed(s) => (s.into(), Ok(None)),
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn eof_before_newline_transitions_to_failed_without_spinning() {
            let (recv, send) =
                rustix::pipe::pipe_with(rustix::pipe::PipeFlags::NONBLOCK | rustix::pipe::PipeFlags::CLOEXEC)
                    .unwrap();
            let (s1, _s2) = UnixStream::pair().unwrap();
            drop(send); // simulate early Xwayland exit before writing display number

            let mut startup = Startup::new_starting(99, recv, s1);
            let err = startup.take_socket().unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
            assert!(matches!(startup.stored(), StartupState::Failed(())));
            // Subsequent polls are terminal no-ops.
            assert!(startup.take_socket().unwrap().is_none());
        }

        #[test]
        fn newline_transitions_to_ready_once() {
            let (recv, send) =
                rustix::pipe::pipe_with(rustix::pipe::PipeFlags::NONBLOCK | rustix::pipe::PipeFlags::CLOEXEC)
                    .unwrap();
            let (s1, _s2) = UnixStream::pair().unwrap();
            let mut startup = Startup::new_starting(99, recv, s1);
            assert!(startup.take_socket().unwrap().is_none());
            rustix::io::write(&send, b"99\n").unwrap();
            assert!(startup.take_socket().unwrap().is_some());
            assert!(matches!(startup.stored(), StartupState::Ready(())));
            assert!(startup.take_socket().unwrap().is_none());
        }
    }
}

use self::xserver_lifecycle::Startup;

/// A handle to a running XWayland process.
#[derive(Debug)]
pub struct XWayland {
    inner: Arc<Mutex<Startup>>,
    source: calloop::generic::Generic<calloop::generic::FdWrapper<RawFd>>,

    // So we can disconnect the client on drop.
    dh: DisplayHandle,
    client: Client,
}

/// Events generated by an [XWayland] instance.
#[derive(Debug)]
pub enum XWaylandEvent {
    /// The XWayland server is ready
    Ready {
        /// A privileged X11 connection to XWayland.
        x11_socket: UnixStream,

        /// The display number the XWayland server is using.
        display_number: u32,
    },

    /// The XWayland server exited unexpectedly during startup.
    Error,
}

impl XWayland {
    /// Spawns an XWayland server instance. `Xwayland` must be on the `PATH` and
    /// executable.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn<K, V, I, A, AI, F>(
        dh: &DisplayHandle,
        display: impl Into<Option<u32>>,
        envs: I,
        extra_args: AI,
        open_abstract_socket: bool,
        stdout: impl Into<std::process::Stdio>,
        stderr: impl Into<std::process::Stdio>,
        user_data: F,
    ) -> std::io::Result<(Self, Client)>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<OsStr>,
        V: AsRef<OsStr>,
        AI: IntoIterator<Item = A>,
        A: AsRef<OsStr>,
        F: FnOnce(&UserDataMap),
    {
        let (lock, listen_sockets) = prepare_x11_sockets(display.into(), open_abstract_socket)?;
        Self::spawn_with_parts(dh, lock, listen_sockets, envs, extra_args, stdout, stderr, user_data, true)
    }

    /// Spawns an `Xwayland` server instance that inherits the compositor's
    /// whole environment.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_with_inherited_env<K, V, I, A, AI, F>(
        dh: &DisplayHandle,
        display: impl Into<Option<u32>>,
        envs: I,
        extra_args: AI,
        open_abstract_socket: bool,
        stdout: impl Into<std::process::Stdio>,
        stderr: impl Into<std::process::Stdio>,
        user_data: F,
    ) -> std::io::Result<(Self, Client)>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<OsStr>,
        V: AsRef<OsStr>,
        AI: IntoIterator<Item = A>,
        A: AsRef<OsStr>,
        F: FnOnce(&UserDataMap),
    {
        let (lock, listen_sockets) = prepare_x11_sockets(display.into(), open_abstract_socket)?;
        Self::spawn_with_parts(
            dh,
            lock,
            listen_sockets,
            envs,
            extra_args,
            stdout,
            stderr,
            user_data,
            false,
        )
    }

    /// Spawns `Xwayland` using pre-bound [`XWaylandSockets`] (for lazy socket activation).
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_with_sockets<K, V, I, A, AI, F>(
        dh: &DisplayHandle,
        sockets: XWaylandSockets,
        envs: I,
        extra_args: AI,
        stdout: impl Into<std::process::Stdio>,
        stderr: impl Into<std::process::Stdio>,
        user_data: F,
        clear_env: bool,
    ) -> std::io::Result<(Self, Client)>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<OsStr>,
        V: AsRef<OsStr>,
        AI: IntoIterator<Item = A>,
        A: AsRef<OsStr>,
        F: FnOnce(&UserDataMap),
    {
        let (lock, listen_sockets) = sockets.into_parts();
        Self::spawn_with_parts(
            dh,
            lock,
            listen_sockets,
            envs,
            extra_args,
            stdout,
            stderr,
            user_data,
            clear_env,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_with_parts<K, V, I, A, AI, F>(
        dh: &DisplayHandle,
        lock: X11Lock,
        listen_sockets: Vec<UnixStream>,
        envs: I,
        extra_args: AI,
        stdout: impl Into<std::process::Stdio>,
        stderr: impl Into<std::process::Stdio>,
        user_data: F,
        clear_env: bool,
    ) -> std::io::Result<(Self, Client)>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<OsStr>,
        V: AsRef<OsStr>,
        AI: IntoIterator<Item = A>,
        A: AsRef<OsStr>,
        F: FnOnce(&UserDataMap),
    {
        let (x_wm_x11, x_wm_me) = UnixStream::pair()?;
        let (wl_x11, wl_me) = UnixStream::pair()?;
        let display_number = lock.display_number();

        // XWayland writes the display number and a newline to this pipe when it's ready.
        let (displayfd_recv, displayfd_send) =
            rustix::pipe::pipe_with(rustix::pipe::PipeFlags::NONBLOCK | rustix::pipe::PipeFlags::CLOEXEC)?;

        let mut command = Command::new("Xwayland");

        command
            .stdout(stdout)
            .stderr(stderr)
            .arg(format!(":{display_number}"))
            .arg("-verbose")
            .arg("-rootless")
            .arg("-terminate")
            .arg("-wm")
            .arg(x_wm_x11.as_raw_fd().to_string())
            .arg("-displayfd")
            .arg(displayfd_send.as_raw_fd().to_string());

        for socket in &listen_sockets {
            command.arg("-listenfd").arg(socket.as_raw_fd().to_string());
        }

        for arg in extra_args {
            command.arg(arg);
        }

        if clear_env {
            // Setup the environment; clear everything except PATH and XDG_RUNTIME_DIR.
            command.env_clear();
            for (key, value) in env::vars_os() {
                if key.to_str() == Some("PATH") || key.to_str() == Some("XDG_RUNTIME_DIR") {
                    command.env(key, value);
                }
            }
        }

        command.env("WAYLAND_SOCKET", format!("{}", wl_x11.as_raw_fd()));
        command.envs(envs);

        unsafe {
            let wayland_socket_fd = wl_x11.as_raw_fd();
            let wm_socket_fd = x_wm_x11.as_raw_fd();
            let pipe_fd = displayfd_send.as_raw_fd();
            let socket_fds: Vec<_> = listen_sockets.iter().map(|socket| socket.as_raw_fd()).collect();

            command.pre_exec(move || {
                // unset the CLOEXEC flag from the sockets we need to pass
                // to xwayland.
                unset_cloexec(wayland_socket_fd)?;
                unset_cloexec(wm_socket_fd)?;
                unset_cloexec(pipe_fd)?;
                for &socket in socket_fds.iter() {
                    unset_cloexec(socket)?;
                }

                Ok(())
            });
        }

        info!(display = display_number, "spawning XWayland instance");

        let child = command.spawn()?;
        // Unsettled guard ensures the child is killed and reaped (and the X11 lock
        // released only afterwards) if `dh.insert_client` fails.
        let child_guard = Unsettled::new((child, lock), |(mut c, lock)| {
            let _ = c.kill();
            let _ = c.wait();
            drop(lock);
        });

        let pidfd = rustix::process::pidfd_open(
            rustix::process::Pid::from_child(&child_guard.get().0),
            rustix::process::PidfdFlags::empty(),
        )
        .map_err(|err| tracing::warn!(?err, "Failed to open a pidfd for Xwayland"))
        .ok();

        // SAFETY: RawFd's AsRawFd impl is infallible.
        let wrapper = unsafe { calloop::generic::FdWrapper::new(displayfd_recv.as_raw_fd()) };
        let source = calloop::generic::Generic::new(wrapper, calloop::Interest::READ, calloop::Mode::Level);
        let inner = Arc::new(Mutex::new(Startup::new_starting(
            display_number,
            displayfd_recv,
            x_wm_me,
        )));

        let data_map = UserDataMap::new();
        user_data(&data_map);

        let mut dh = dh.clone();
        // Settle the child+lock pair into XWaylandClientData right before insert_client;
        // if insert_client returns Err, `client_data` drops and its Drop kills & reaps cleanly.
        let (child, lock) = child_guard.settle();
        let client_data = Arc::new(XWaylandClientData {
            #[cfg(feature = "wayland_frontend")]
            compositor_state: CompositorClientState::default(),
            data_map,
            child_and_lock: Mutex::new(Some((child, lock))),
            pidfd,
        });
        let client = dh.insert_client(wl_me, client_data)?;

        Ok((
            Self {
                inner,
                source,
                dh,
                client: client.clone(),
            },
            client,
        ))
    }

    /// Returns the X11 display used by the instance, suitable for setting the
    /// `DISPLAY` environment variable.
    pub fn display_number(&self) -> u32 {
        self.inner.lock().unwrap().ctx().display_number
    }

    /// Returns a file descriptor which can be polled for readiness.
    pub fn poll_fd(&self) -> BorrowedFd<'_> {
        let guard = self.inner.lock().unwrap();
        // SAFETY: we never mutate display_fd, and it lives as long as the instance.
        unsafe { BorrowedFd::borrow_raw(guard.ctx().display_fd.as_raw_fd()) }
    }

    /// Checks if the XWayland instance is ready.
    pub fn take_socket(&mut self) -> std::io::Result<Option<UnixStream>> {
        self.inner.lock().unwrap().take_socket()
    }
}

impl calloop::EventSource for XWayland {
    type Event = XWaylandEvent;
    type Metadata = ();
    type Ret = ();
    type Error = std::io::Error;

    #[profiling::function]
    fn process_events<F>(
        &mut self,
        readiness: calloop::Readiness,
        token: calloop::Token,
        mut callback: F,
    ) -> std::io::Result<calloop::PostAction>
    where
        F: FnMut(Self::Event, &mut Self::Metadata) -> Self::Ret,
    {
        let mut guard = self.inner.lock().unwrap();

        self.source.process_events(readiness, token, |_, _| {
            let x11_socket = match guard.take_socket() {
                Ok(Some(sockets)) => sockets,
                Ok(None) => return Ok(calloop::PostAction::Continue),
                Err(_) => {
                    callback(XWaylandEvent::Error, &mut ());
                    return Ok(calloop::PostAction::Disable);
                }
            };

            callback(
                XWaylandEvent::Ready {
                    x11_socket,
                    display_number: guard.ctx().display_number,
                },
                &mut (),
            );

            Ok(calloop::PostAction::Disable)
        })
    }

    fn register(
        &mut self,
        poll: &mut calloop::Poll,
        factory: &mut calloop::TokenFactory,
    ) -> calloop::Result<()> {
        self.source.register(poll, factory)
    }

    fn reregister(
        &mut self,
        poll: &mut calloop::Poll,
        factory: &mut calloop::TokenFactory,
    ) -> calloop::Result<()> {
        self.source.reregister(poll, factory)
    }

    fn unregister(&mut self, poll: &mut calloop::Poll) -> calloop::Result<()> {
        self.source.unregister(poll)
    }
}

impl Drop for XWayland {
    fn drop(&mut self) {
        self.dh
            .backend_handle()
            .kill_client(self.client.id(), DisconnectReason::ConnectionClosed);
    }
}

/// Inner `ClientData`-type of an xwayland client.
#[derive(Debug)]
pub struct XWaylandClientData {
    /// client state of the [`crate::wayland::compositor`] module
    #[cfg(feature = "wayland_frontend")]
    pub compositor_state: CompositorClientState,
    data_map: UserDataMap,
    /// Child process and its X11 lockfile: the lockfile is dropped strictly
    /// *after* `child.wait()` finishes so restarts never race lockfile removal.
    child_and_lock: Mutex<Option<(Child, X11Lock)>>,
    pidfd: Option<OwnedFd>,
}

impl Drop for XWaylandClientData {
    fn drop(&mut self) {
        if let Some((mut child, lock)) = self.child_and_lock.get_mut().ok().and_then(|g| g.take()) {
            let _ = child.kill();
            let _ = child.wait();
            drop(lock);
        }
    }
}

impl ClientData for XWaylandClientData {
    fn disconnected(&self, _client_id: ClientId, reason: DisconnectReason) {
        if let DisconnectReason::ProtocolError(err) = reason {
            error!("Xwayland disconnected: {}", err);
        }

        if let Some((mut child, lock)) = self.child_and_lock.lock().unwrap().take() {
            // Fast path: if Xwayland has already exited (e.g. SIGKILL), reap and
            // release `/tmp/.X{n}-lock` synchronously so lazy socket re-arming
            // does not race a background reaper thread.
            if let Ok(Some(status)) = child.try_wait() {
                if !status.success() {
                    error!("Xwayland terminated: {}", status);
                }
                drop(lock);
                return;
            }
            thread::spawn(move || {
                // Wait briefly for graceful exit, then force-kill if wedged so
                // `/tmp/.X{n}-lock` is released promptly for crash recovery.
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
                let status = loop {
                    match child.try_wait() {
                        Ok(Some(st)) => break Ok(st),
                        Ok(None) if std::time::Instant::now() < deadline => {
                            thread::sleep(std::time::Duration::from_millis(20));
                        }
                        _ => {
                            let _ = child.kill();
                            break child.wait();
                        }
                    }
                };
                if let Ok(status) = status {
                    if !status.success() {
                        error!("Xwayland terminated: {}", status);
                    }
                }
                // Only unlink /tmp/.X{n}-lock and socket AFTER Xwayland has exited.
                drop(lock);
            });
        }
    }
}

impl XWaylandClientData {
    /// Synchronously terminate and reap the `Xwayland` child process and drop its
    /// X11 lockfile/sockets. Intended for clean compositor shutdown or teardown so
    /// `/tmp/.X{n}-lock` and `/tmp/.X11-unix/X{n}` are never left behind.
    pub fn terminate_and_wait(&self) {
        if let Some((mut child, lock)) = self.child_and_lock.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
            drop(lock);
        }
    }

    /// Access user_data map for a xwayland client
    pub fn user_data(&self) -> &UserDataMap {
        &self.data_map
    }

    /// pidfd of the Xwayland process
    pub fn pidfd(&self) -> Option<BorrowedFd<'_>> {
        self.pidfd.as_ref().map(|fd| fd.as_fd())
    }
}

/// Removes the `O_CLOEXEC` flag from a `RawFd`, causing it to leak when we
/// `exec` XWayland
unsafe fn unset_cloexec(fd: RawFd) -> std::io::Result<()> {
    let fd = unsafe { BorrowedFd::borrow_raw(fd) };
    rustix::io::fcntl_setfd(fd, rustix::io::FdFlags::empty())?;
    Ok(())
}

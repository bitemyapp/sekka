//! Native XWayland & X11 Window Manager (`X11Wm`) integration.
//!
//! Replaces external `xwayland-satellite` with Smithay's in-compositor
//! XWayland/XWM stack, supporting both:
//! - **Lazy socket activation (default):** pre-binds `/tmp/.X11-unix/X<N>`
//!   (and abstract socket) via [`XWaylandSockets::prepare`] at startup,
//!   exports `DISPLAY=:<N>` immediately to the session, and spawns `Xwayland`
//!   only on the first X11 client connection (zero Xwayland RAM/CPU until the
//!   first X11 client connects; once started, Xwayland stays resident for the
//!   rest of the session because `X11Wm` holds the `-wm` connection).
//! - **Eager startup (`--eager-xwayland`):** spawns `Xwayland` immediately at
//!   compositor startup (for latency comparison and compatibility benchmarking).
//!
//! All XWayland state lives inside [`crate::state::Aizome`] so live X11 windows
//! survive `aizome-comp-logic` hot-reloads cleanly.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::os::fd::{FromRawFd, OwnedFd};
use std::process::Stdio;
use std::time::{Duration, Instant};

use smithay::desktop::Window;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, Mode, PostAction, RegistrationToken};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_protocols::xwayland::keyboard_grab::zv1::server::zwp_xwayland_keyboard_grab_v1::ZwpXwaylandKeyboardGrabV1;
use smithay::reexports::wayland_server::protocol::wl_pointer::WlPointer;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Client;
use smithay::utils::{Logical, Point, Rectangle, SERIAL_COUNTER, Serial, Size};
use smithay::wayland::compositor::get_parent;
use smithay::wayland::pointer_warp::PointerWarpHandler;
use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::selection::data_device::{
    clear_data_device_selection, current_data_device_selection_mime_types, current_data_device_selection_userdata,
    request_data_device_client_selection, set_data_device_selection,
};
use smithay::wayland::selection::primary_selection::{
    clear_primary_selection, current_primary_selection_mime_types, current_primary_selection_userdata,
    request_primary_client_selection, set_primary_selection,
};
use smithay::wayland::xwayland_keyboard_grab::{XWaylandKeyboardGrab, XWaylandKeyboardGrabHandler};
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::xwm::{
    Reorder, ResizeEdge, WmWindowProperty, WmWindowType, X11Window, XwmId, settings::Value as XSettingValue,
};
use smithay::xwayland::{X11Surface, X11Wm, XWayland, XWaylandEvent, XWaylandSockets, XwmHandler};
use tracing::{debug, info, warn};

use crate::WinId;
use crate::focus::Focus;
use crate::handlers::SelectionData;
use crate::logic::{MapInfo, ToplevelRequest};
use crate::state::{Mapped, State, from_rect, to_rect};
use crate::view::WinView;

/// Startup mode for native XWayland.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum XWaylandMode {
    #[default]
    Disabled,
    Lazy,
    Eager,
}

/// Snapshot of X11 settings last pushed to `RESOURCE_MANAGER` and `XSETTINGS`
/// so we skip redundant root-property updates when nothing changed.
#[derive(Clone, Debug, PartialEq)]
struct SyncedX11Settings {
    scale: f64,
    cursor_theme: String,
    cursor_size: u32,
    dark: bool,
}

/// Core-owned XWayland & XWM state (persists across logic reloads).
#[derive(Default)]
pub struct XWaylandManager {
    pub mode: XWaylandMode,
    pub display_number: Option<u32>,
    sockets: Option<XWaylandSockets>,
    socket_tokens: Vec<RegistrationToken>,
    xwayland_source: Option<RegistrationToken>,
    restart_timer: Option<RegistrationToken>,
    pub client: Option<Client>,
    pub wm: Option<X11Wm>,
    /// Managed X11 windows waiting for either `map_window_request` or
    /// `wl_surface` association via `xwayland-shell-v1`.
    pending_map: Vec<X11Surface>,
    /// Lookup from X11 window ID to Aizome `WinId` for mapped managed windows.
    by_x11_window: HashMap<X11Window, WinId>,
    /// Pending `_NET_WM_PING` timestamps per X11 window (for recovery overlay).
    pings: HashMap<X11Window, Instant>,
    /// Monotonic non-zero `_NET_WM_PING` identifier generator.
    next_ping_id: u32,
    /// Cached authoritative PID per mapped X11 window (resolved once at map time
    /// so recovery refreshes never block the compositor main loop on X11).
    cached_pids: HashMap<X11Window, i32>,
    /// Last known logical rectangle per override-redirect window so moves and
    /// shrinks damage both old and new rectangles.
    or_rects: HashMap<X11Window, crate::Rect>,
    /// Active `XWaylandKeyboardGrab` ownership: the exact grab serial passed to
    /// `keyboard.set_grab`, the grabbing surface, and the protocol object so we
    /// never unset another grab (such as IBus's `InputMethodKeyboardGrab`).
    pub kb_grab: Option<(Serial, WlSurface, ZwpXwaylandKeyboardGrabV1)>,
    /// When the last `Xwayland` process was spawned (for crash backoff reset).
    last_spawn: Option<Instant>,
    /// Earliest instant the next lazy `Xwayland` spawn is permitted (crash-loop
    /// backoff applied to spawning while keeping the lazy listen socket armed).
    next_allowed_spawn: Option<Instant>,
    backoff: Duration,
    /// Last applied scale/cursor/theme snapshot so we don't spam XSETTINGS/RESOURCE_MANAGER.
    last_settings: Option<SyncedX11Settings>,
    last_primary: Option<String>,
    /// Last synced bottom-to-top X11 stacking order so Wayland-only focus
    /// changes skip redundant `X11Wm::update_stacking_order_upwards` calls.
    last_stacking: Vec<X11Window>,
}

impl XWaylandManager {
    pub fn win_id_for_x11(&self, xid: X11Window) -> Option<WinId> {
        self.by_x11_window.get(&xid).copied()
    }

    pub fn cached_pid(&self, xid: X11Window) -> Option<i32> {
        self.cached_pids.get(&xid).copied()
    }

    pub fn next_ping_timestamp(&mut self) -> u32 {
        self.next_ping_id = self.next_ping_id.wrapping_add(1);
        if self.next_ping_id == 0 {
            self.next_ping_id = 1;
        }
        self.next_ping_id
    }

    pub fn is_xwayland_client(&self, client: &Client) -> bool {
        self.client.as_ref().is_some_and(|c| c.id() == client.id())
    }

    pub fn record_ping_sent(&mut self, xid: X11Window) {
        self.pings.entry(xid).or_insert_with(Instant::now);
    }

    pub fn record_pong(&mut self, xid: X11Window) {
        self.pings.remove(&xid);
    }

    pub fn ping_waiting(&self, xid: X11Window) -> Option<Duration> {
        self.pings.get(&xid).map(Instant::elapsed)
    }

    pub fn forget_window(&mut self, id: WinId) {
        self.by_x11_window.retain(|xid, w| {
            let keep = *w != id;
            if !keep {
                self.pings.remove(xid);
                self.cached_pids.remove(xid);
            }
            keep
        });
        self.last_stacking.clear();
    }
}

/// Starts native XWayland (lazy socket-activated by default, or eager with
/// `--eager-xwayland`), populating `state.az.children.x_display` immediately so
/// session environment exports include `DISPLAY=:<N>`.
pub fn start(state: &mut State) {
    if state.az.options.no_xwayland {
        state.az.xwayland.mode = XWaylandMode::Disabled;
        return;
    }
    if crate::session::which("Xwayland").is_none() {
        info!("Xwayland isn't installed; X11 apps won't run");
        state.az.xwayland.mode = XWaylandMode::Disabled;
        return;
    }
    let mode = if state.az.options.eager_xwayland { XWaylandMode::Eager } else { XWaylandMode::Lazy };
    state.az.xwayland.mode = mode;
    state.az.xwayland.backoff = Duration::from_secs(1);

    let sockets = match XWaylandSockets::prepare(None, true) {
        Ok(s) => s,
        Err(e) => {
            warn!("failed to prepare XWayland listening sockets: {e}");
            state.az.xwayland.mode = XWaylandMode::Disabled;
            return;
        }
    };
    let display_num = sockets.display_number();
    let display_str = format!(":{display_num}");
    state.az.xwayland.display_number = Some(display_num);
    state.az.children.x_display = Some(display_str.clone());

    match mode {
        XWaylandMode::Lazy => {
            info!(display = %display_str, "prepared lazy socket-activated XWayland");
            arm_lazy_sockets(state, sockets);
        }
        XWaylandMode::Eager => {
            info!(display = %display_str, "starting eager XWayland");
            spawn_xwayland(state, sockets);
        }
        XWaylandMode::Disabled => {}
    }
}

/// Registers calloop readiness watchers on pre-bound X11 listen sockets so the
/// first X11 client connection triggers `Xwayland` spawn without losing the
/// pending connection in the kernel listen queue.
fn arm_lazy_sockets(state: &mut State, sockets: XWaylandSockets) {
    clear_socket_watchers(state);
    let mut tokens = Vec::new();
    for fd in sockets.listen_fds() {
        let Ok(dup_fd) = fd.try_clone_to_owned() else {
            warn!("failed to duplicate XWayland listen fd for socket activation");
            continue;
        };
        let source = Generic::new(dup_fd, Interest::READ, Mode::Level);
        match state.az.lh.insert_source(source, |_, _, state: &mut State| {
            let now = Instant::now();
            if let Some(deadline) = state.az.xwayland.next_allowed_spawn
                && deadline > now
            {
                // Crash-loop backoff: keep `state.az.xwayland.sockets` alive so
                // the client stays queued in the kernel listen backlog instead of
                // getting ECONNREFUSED, and spawn once the backoff window elapses.
                let wait = deadline.saturating_duration_since(now);
                clear_socket_watchers(state);
                if state.az.xwayland.restart_timer.is_none() {
                    info!(?wait, "delaying lazy Xwayland respawn for crash backoff (socket remains armed)");
                    if let Ok(token) =
                        state.az.lh.insert_source(Timer::from_duration(wait), move |_, _, state: &mut State| {
                            state.az.xwayland.restart_timer = None;
                            state.az.xwayland.next_allowed_spawn = None;
                            if state.az.xwayland.wm.is_none()
                                && let Some(sockets) = state.az.xwayland.sockets.take()
                            {
                                spawn_xwayland(state, sockets);
                            }
                            TimeoutAction::Drop
                        })
                    {
                        state.az.xwayland.restart_timer = Some(token);
                    }
                }
                return Ok(PostAction::Remove);
            }
            if let Some(sockets) = state.az.xwayland.sockets.take() {
                let display_num = sockets.display_number();
                info!(display = format!(":{display_num}"), "first X11 client connected; spawning Xwayland lazily");
                clear_socket_watchers(state);
                state.az.xwayland.next_allowed_spawn = None;
                spawn_xwayland(state, sockets);
            }
            Ok(PostAction::Remove)
        }) {
            Ok(token) => tokens.push(token),
            Err(e) => warn!("failed to register XWayland socket watcher: {e}"),
        }
    }
    state.az.xwayland.sockets = Some(sockets);
    state.az.xwayland.socket_tokens = tokens;
}

fn clear_socket_watchers(state: &mut State) {
    for token in state.az.xwayland.socket_tokens.drain(..) {
        state.az.lh.remove(token);
    }
}

fn desired_scale(state: &State) -> f64 {
    state
        .az
        .primary_output()
        .as_ref()
        .or_else(|| state.az.outputs.first())
        .map(|o| o.current_scale().fractional_scale())
        .unwrap_or(1.0)
        .max(1.0)
}

fn make_stderr_pipe() -> (Stdio, Option<std::fs::File>) {
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return (Stdio::null(), None);
    }
    let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    (Stdio::from(write_fd), Some(std::fs::File::from(read_fd)))
}

fn spawn_xwayland(state: &mut State, sockets: XWaylandSockets) {
    if let Some(token) = state.az.xwayland.xwayland_source.take() {
        state.az.lh.remove(token);
    }
    state.az.xwayland.last_spawn = Some(Instant::now());
    let initial_scale = desired_scale(state);
    let dh = state.az.dh.clone();
    let (stderr_stdio, stderr_reader) = make_stderr_pipe();
    // Safe-by-default X11 client lifecycle auditing: pass `-audit 4` to Xwayland
    // ONLY when the dedicated `aizome::xwayland::clients` tracing target is
    // explicitly enabled (e.g. `AIZOME_LOG=info,smithay=warn,aizome::xwayland::clients=debug`),
    // so regular user sessions pay zero Xwayland audit / `/proc` / log overhead.
    let audit_clients = tracing::enabled!(target: "aizome::xwayland::clients", tracing::Level::DEBUG);
    let mut xwayland_args: Vec<&str> = vec!["-force-xrandr-emulation"];
    if audit_clients {
        xwayland_args.push("-audit");
        xwayland_args.push("4");
    }
    let res = XWayland::spawn_with_sockets(
        &dh,
        sockets,
        std::iter::empty::<(String, String)>(),
        xwayland_args,
        Stdio::null(),
        stderr_stdio,
        |_| {},
        false,
    );
    let (xwayland, client) = match res {
        Ok(pair) => pair,
        Err(e) => {
            warn!("failed to spawn Xwayland: {e}");
            schedule_restart(state);
            return;
        }
    };
    if let Some(reader) = stderr_reader {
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
    // Set XWayland's client coordinate scale BEFORE Xwayland binds wl_output /
    // xdg_output globals so its initial RandR screen matches HiDPI outputs.
    if let Some(data) = client.get_data::<smithay::xwayland::XWaylandClientData>() {
        data.compositor_state.set_client_scale(initial_scale);
    }
    state.az.xwayland.client = Some(client);
    match state.az.lh.insert_source(xwayland, |event, _, state: &mut State| match event {
        XWaylandEvent::Ready { x11_socket, display_number } => {
            info!(display = format!(":{display_number}"), "Xwayland ready");
            let Some(client) = state.az.xwayland.client.clone() else {
                warn!("Xwayland Ready event without client");
                return;
            };
            let dh = state.az.dh.clone();
            let lh = state.az.lh.clone();
            match X11Wm::start_wm(lh, &dh, x11_socket, client) {
                Ok(wm) => {
                    let initial_clients = describe_connected_clients(&wm);
                    state.az.xwayland.wm = Some(wm);
                    state.az.xwayland.last_settings = None;
                    state.az.xwayland.last_primary = None;
                    state.az.xwayland.last_stacking.clear();
                    sync_outputs(state);
                    sync_stacking(state);
                    sync_initial_selections(state);
                    info!(
                        display = format!(":{display_number}"),
                        ?initial_clients,
                        "X11 window manager started"
                    );
                }
                Err(e) => {
                    warn!("failed to start X11Wm: {e}");
                    teardown_xwayland(state);
                    schedule_restart(state);
                }
            }
        }
        XWaylandEvent::Error => {
            warn!("Xwayland exited unexpectedly");
            teardown_xwayland(state);
            schedule_restart(state);
        }
    }) {
        Ok(token) => state.az.xwayland.xwayland_source = Some(token),
        Err(e) => {
            warn!("failed to insert XWayland event source: {e}");
            teardown_xwayland(state);
            schedule_restart(state);
        }
    }
}

/// Synchronously stops XWayland and cleans up `/tmp/.X{n}-lock` and listen
/// sockets on compositor exit.
pub fn shutdown(state: &mut State) {
    state.az.xwayland.mode = XWaylandMode::Disabled;
    clear_socket_watchers(state);
    state.az.xwayland.sockets = None;
    if let Some(token) = state.az.xwayland.restart_timer.take() {
        state.az.lh.remove(token);
    }
    teardown_xwayland(state);
}

/// Releases an active `XWaylandKeyboardGrab` ONLY if our grab serial is still
/// the active grab on the seat's keyboard, so a lazily self-cleared or already
/// replaced XWayland grab can never kill another grab (e.g. IBus).
pub fn release_keyboard_grab_if_ours(state: &mut State) {
    let Some((serial, _, _)) = state.az.xwayland.kb_grab.take() else { return };
    if let Some(keyboard) = state.az.seat.get_keyboard()
        && keyboard.has_grab(serial)
    {
        keyboard.unset_grab(state);
    }
}

/// Announces a compositor-owned selection (e.g. a screenshot copied as
/// `SelectionData::Bytes`) to XWayland if `X11Wm` is currently running.
/// (If XWayland starts lazily later, `sync_initial_selections` reads the live
/// seat selection directly.)
pub fn notify_compositor_selection(state: &mut State, ty: SelectionTarget, mime_types: Vec<String>) {
    if let Some(wm) = state.az.xwayland.wm.as_mut()
        && let Err(e) = wm.new_selection(ty, Some(mime_types))
    {
        debug!(?ty, "forwarding compositor selection to X11: {e}");
    }
}

/// Tears down a dead/disconnected `X11Wm` and unmaps all X11 windows cleanly
/// without disturbing Wayland clients or crashing the compositor.
fn teardown_xwayland(state: &mut State) {
    release_keyboard_grab_if_ours(state);
    // Cancel any active pointer/touch grab involving X11 (e.g. a Wayland→X11
    // or X11→Wayland DnD grab) BEFORE dropping `wm`, so `DnDGrab::cancel` /
    // `leave` runs cleanly and never hits a missing `X11Wm`.
    let has_x11_dnd = state.az.xwayland.wm.as_ref().is_some_and(|w| w.is_xdnd_active() || w.has_active_offer());
    let itime = smithay::backend::input::InputTime::from_millis(state.az.start.elapsed().as_millis() as u32);
    if let Some(pointer) = state.az.seat.get_pointer() {
        let on_x11 = pointer.current_focus().is_some_and(|f| matches!(f, Focus::X11(_)));
        if pointer.is_grabbed() && (has_x11_dnd || on_x11) {
            pointer.unset_grab(state, SERIAL_COUNTER.next_serial(), itime);
        }
        if pointer.current_focus().is_some_and(|f| matches!(f, Focus::X11(_))) {
            let location = pointer.current_location();
            pointer.motion(
                state,
                None,
                &smithay::input::pointer::MotionEvent { location, serial: SERIAL_COUNTER.next_serial(), time: itime },
            );
            pointer.frame(state);
        }
    }
    if let Some(touch) = state.az.seat.get_touch()
        && touch.is_grabbed()
        && has_x11_dnd
    {
        touch.unset_grab(state);
    }
    if let Some(mut wm) = state.az.xwayland.wm.take() {
        wm.unregister(&state.az.lh);
    }
    if let Some(token) = state.az.xwayland.xwayland_source.take() {
        state.az.lh.remove(token);
    }
    if let Some(client) = state.az.xwayland.client.take()
        && let Some(data) = client.get_data::<smithay::xwayland::XWaylandClientData>()
    {
        data.terminate_and_wait();
    }
    state.az.xwayland_shell.clear();
    // Clear any Wayland clipboard/primary offers that originated from the dead X11 server.
    let dh = state.az.dh.clone();
    let seat = state.az.seat.clone();
    if current_data_device_selection_userdata(&seat).is_some_and(|d| matches!(*d, SelectionData::X11)) {
        clear_data_device_selection(&dh, &seat);
    }
    if current_primary_selection_userdata(&seat).is_some_and(|d| matches!(*d, SelectionData::X11)) {
        clear_primary_selection(&dh, &seat);
    }
    state.az.xwayland.pending_map.clear();
    state.az.xwayland.pings.clear();
    state.az.xwayland.cached_pids.clear();
    state.az.xwayland.or_rects.clear();
    state.az.xwayland.last_settings = None;
    state.az.xwayland.last_primary = None;
    state.az.xwayland.last_stacking.clear();

    let or_windows: Vec<_> = state.az.x11_override_redirect.drain(..).collect();
    for s in or_windows {
        if let Some(wl) = s.wl_surface() {
            state.az.leave_surface_tree(&wl);
        }
        state.az.queue_redraw_rect(to_rect(s.last_configure()));
    }

    let x11_ids: Vec<WinId> = state.az.xwayland.by_x11_window.values().copied().collect();
    state.az.xwayland.by_x11_window.clear();
    for id in x11_ids {
        state.unmap_window(id);
    }
    crate::recovery::windows_changed(state);
}

fn schedule_restart(state: &mut State) {
    if state.az.xwayland.mode == XWaylandMode::Disabled {
        return;
    }
    if state.az.xwayland.restart_timer.is_some() {
        return;
    }
    let alive_long = state.az.xwayland.last_spawn.is_some_and(|t| t.elapsed() >= Duration::from_secs(30));
    if alive_long {
        state.az.xwayland.backoff = Duration::from_secs(1);
    }
    let wait = state.az.xwayland.backoff;
    state.az.xwayland.backoff = (wait * 2).min(Duration::from_secs(30));
    let display_num = state.az.xwayland.display_number;

    // In lazy mode, re-arm the listening socket IMMEDIATELY so new X11 clients
    // queue cleanly instead of getting ECONNREFUSED ("cannot open display")
    // during the backoff window; backoff applies only to spawning Xwayland.
    if state.az.xwayland.mode == XWaylandMode::Lazy {
        let spawn_deadline = Instant::now() + wait;
        state.az.xwayland.next_allowed_spawn = Some(spawn_deadline);
        match XWaylandSockets::prepare(display_num, true) {
            Ok(sockets) => {
                let n = sockets.display_number();
                state.az.xwayland.display_number = Some(n);
                state.az.children.x_display = Some(format!(":{n}"));
                info!(?wait, display = format!(":{n}"), "re-armed lazy XWayland socket immediately after exit");
                arm_lazy_sockets(state, sockets);
                return;
            }
            Err(e) => {
                // On a sudden crash (e.g. SIGKILL), X11Wm disconnect can beat
                // the child reaper thread dropping `/tmp/.X{n}-lock` by ~10-30 ms.
                // Retry re-arming the listen socket quickly (25 ms ticks) instead
                // of sleeping through the entire multi-second spawn backoff.
                debug!(display = ?display_num, "immediate lazy XWayland socket re-arm deferred while lock clears: {e}");
                schedule_lazy_socket_rearm(state, display_num, 40);
                return;
            }
        }
    }

    info!(?wait, display = ?display_num, "scheduling XWayland recovery");
    if let Ok(token) = state.az.lh.insert_source(Timer::from_duration(wait), move |_, _, state: &mut State| {
        state.az.xwayland.restart_timer = None;
        if state.az.xwayland.wm.is_some() || state.az.xwayland.sockets.is_some() {
            return TimeoutAction::Drop;
        }
        // Keep the originally exported DISPLAY stable across restarts so
        // systemd --user / D-Bus activation / shell environments never diverge.
        let sockets = match XWaylandSockets::prepare(display_num, true) {
            Ok(s) => s,
            Err(e) => {
                warn!(display = ?display_num, "XWayland restart socket prepare failed (will retry same display): {e}");
                schedule_restart(state);
                return TimeoutAction::Drop;
            }
        };
        let n = sockets.display_number();
        state.az.xwayland.display_number = Some(n);
        state.az.children.x_display = Some(format!(":{n}"));
        match state.az.xwayland.mode {
            XWaylandMode::Lazy => arm_lazy_sockets(state, sockets),
            XWaylandMode::Eager => spawn_xwayland(state, sockets),
            XWaylandMode::Disabled => {}
        }
        TimeoutAction::Drop
    }) {
        state.az.xwayland.restart_timer = Some(token);
    }
}

/// Rapidly retries binding the lazy XWayland listen socket while a dying
/// `Xwayland` process finishes releasing `/tmp/.X{n}-lock`, without shortening
/// the `next_allowed_spawn` crash-loop backoff.
fn schedule_lazy_socket_rearm(state: &mut State, display_num: Option<u32>, remaining: u32) {
    if state.az.xwayland.mode != XWaylandMode::Lazy
        || state.az.xwayland.wm.is_some()
        || state.az.xwayland.sockets.is_some()
        || state.az.xwayland.restart_timer.is_some()
    {
        return;
    }
    let delay = Duration::from_millis(25);
    if let Ok(token) = state.az.lh.insert_source(Timer::from_duration(delay), move |_, _, state: &mut State| {
        state.az.xwayland.restart_timer = None;
        if state.az.xwayland.mode != XWaylandMode::Lazy
            || state.az.xwayland.wm.is_some()
            || state.az.xwayland.sockets.is_some()
        {
            return TimeoutAction::Drop;
        }
        match XWaylandSockets::prepare(display_num, true) {
            Ok(sockets) => {
                let n = sockets.display_number();
                state.az.xwayland.display_number = Some(n);
                state.az.children.x_display = Some(format!(":{n}"));
                info!(display = format!(":{n}"), "re-armed lazy XWayland socket after lock cleared");
                arm_lazy_sockets(state, sockets);
            }
            Err(e) if remaining > 1 => {
                debug!(display = ?display_num, remaining = remaining - 1, "waiting for XWayland lock to clear: {e}");
                schedule_lazy_socket_rearm(state, display_num, remaining - 1);
            }
            Err(e) => {
                warn!(display = ?display_num, "lazy XWayland socket re-arm failed after retries (will retry): {e}");
                schedule_restart(state);
            }
        }
        TimeoutAction::Drop
    }) {
        state.az.xwayland.restart_timer = Some(token);
    }
}

/// Syncs XWayland client scale, `RESOURCE_MANAGER` (`Xft.dpi`, `Xcursor.*`),
/// `XSETTINGS` (scale, cursor theme/size, GTK theme/font, Xft), and RandR
/// primary output whenever outputs, settings, or `X11Wm` change.
pub fn sync_outputs(state: &mut State) {
    if state.az.xwayland.wm.is_none() {
        return;
    }
    let primary = state.az.primary_output();
    let scale = desired_scale(state);
    let primary_name = primary.as_ref().map(|o| o.name());
    let desired = SyncedX11Settings {
        scale,
        cursor_theme: state.az.settings.appearance.cursor_theme.clone(),
        cursor_size: state.az.settings.appearance.cursor_size,
        dark: !matches!(state.az.settings.theme_now(), aizome_theme::ThemeName::Day),
    };

    let Some(wm) = state.az.xwayland.wm.as_mut() else { return };

    if state.az.xwayland.last_settings.as_ref() != Some(&desired) {
        let prev = state.az.xwayland.last_settings.replace(desired.clone());
        let had_prev_scale = prev.is_some();
        let scale_updated = prev.as_ref().is_none_or(|p| (p.scale - scale).abs() > 1e-6);
        let cursor_updated = prev.as_ref().is_none_or(|p| {
            (p.scale - scale).abs() > 1e-6
                || p.cursor_theme != desired.cursor_theme
                || p.cursor_size != desired.cursor_size
        });

        let dpi = (96.0 * scale).round() as u32;
        let dpi_str = dpi.to_string();
        let xcursor_size = (desired.cursor_size as f64 * scale).round().max(1.0) as u32;
        let xcursor_size_str = xcursor_size.to_string();
        let xft_dpi_scaled = (96.0 * scale * 1024.0).round() as i32;
        let gdk_scale = scale.floor().max(1.0) as i32;
        let gdk_unscaled = (96.0 * (scale / gdk_scale as f64) * 1024.0).round() as i32;
        let double_click_distance = (5.0 * scale).round().max(5.0) as i32;
        let dnd_drag_threshold = (8.0 * scale).round().max(8.0) as i32;
        let gtk_theme = if desired.dark { "Adwaita-dark" } else { "Adwaita" };

        if let Err(e) = wm.set_xresources(&[
            ("Xft.dpi", &dpi_str),
            ("Xcursor.theme", &desired.cursor_theme),
            ("Xcursor.size", &xcursor_size_str),
        ]) {
            debug!("setting RESOURCE_MANAGER (dpi={dpi}, cursor={}): {e}", desired.cursor_theme);
        }
        if let Err(e) = wm.set_xsettings(
            [
                ("Xft/DPI".to_string(), XSettingValue::Integer(xft_dpi_scaled)),
                ("Xft/Antialias".to_string(), XSettingValue::Integer(1)),
                ("Xft/Hinting".to_string(), XSettingValue::Integer(1)),
                ("Xft/HintStyle".to_string(), XSettingValue::String("hintslight".to_string())),
                ("Xft/RGBA".to_string(), XSettingValue::String("rgb".to_string())),
                ("Gdk/WindowScalingFactor".to_string(), XSettingValue::Integer(gdk_scale)),
                ("Gdk/UnscaledDPI".to_string(), XSettingValue::Integer(gdk_unscaled)),
                ("Gtk/CursorThemeName".to_string(), XSettingValue::String(desired.cursor_theme.clone())),
                ("Gtk/CursorThemeSize".to_string(), XSettingValue::Integer(xcursor_size as i32)),
                ("Net/ThemeName".to_string(), XSettingValue::String(gtk_theme.to_string())),
                ("Net/IconThemeName".to_string(), XSettingValue::String("Adwaita".to_string())),
                ("Net/DoubleClickTime".to_string(), XSettingValue::Integer(400)),
                ("Net/DoubleClickDistance".to_string(), XSettingValue::Integer(double_click_distance)),
                ("Net/DndDragThreshold".to_string(), XSettingValue::Integer(dnd_drag_threshold)),
                ("Gtk/FontName".to_string(), XSettingValue::String("Archivo 11".to_string())),
            ]
            .into_iter(),
        ) {
            debug!("setting XSETTINGS: {e}");
        }

        if scale_updated {
            let mut scale_changed = false;
            if let Some(client) = state.az.xwayland.client.as_ref()
                && let Some(data) = client.get_data::<smithay::xwayland::XWaylandClientData>()
            {
                let prev_client_scale = data.compositor_state.client_scale();
                if (prev_client_scale - scale).abs() > 1e-6 {
                    data.compositor_state.set_client_scale(scale);
                    scale_changed = true;
                }
            }
            if scale_changed || had_prev_scale {
                // Re-emit wl_output / xdg_output events at the new client_scale so
                // Xwayland updates its RandR screen, then reconfigure existing X11
                // windows so their client-pixel dimensions track the new scale.
                let outputs = state.az.outputs.clone();
                for o in &outputs {
                    o.change_current_state(None, None, None, None);
                }
                let x11_wins: Vec<(X11Surface, crate::Rect)> = state
                    .az
                    .windows
                    .values()
                    .filter_map(|m| m.x11().map(|x| (x.clone(), m.view.rect)))
                    .collect();
                for (x11, rect) in x11_wins {
                    let target = if rect.w > 0 && rect.h > 0 { from_rect(rect) } else { x11.last_configure() };
                    let _ = x11.configure(target);
                }
            }
        }
        if cursor_updated {
            sync_cursor(state);
        }
    }

    if state.az.xwayland.last_primary != primary_name
        && let Some(wm) = state.az.xwayland.wm.as_mut()
    {
        match wm.set_randr_primary_output(primary.as_ref()) {
            Ok(()) => state.az.xwayland.last_primary = primary_name,
            Err(e) => debug!("setting XWayland RandR primary output: {e}"),
        }
    }
}

/// Pushes Aizome's cursor theme's default arrow into X11's root window cursor.
pub fn sync_cursor(state: &mut State) {
    let scale = state
        .az
        .primary_output()
        .or_else(|| state.az.outputs.first().cloned())
        .map(|o| o.current_scale().fractional_scale().ceil().max(1.0) as u32)
        .unwrap_or(1);
    let Some((pixels, w, h, xhot, yhot)) = state.az.cursor_theme.raw_argb("default", scale) else { return };
    if let Some(wm) = state.az.xwayland.wm.as_mut()
        && let Err(e) = wm.set_cursor(&pixels, Size::from((w, h)), Point::from((xhot, yhot)))
    {
        debug!("setting X11 root cursor: {e}");
    }
}

/// Syncs Aizome's bottom-to-top window stacking order into `X11Wm`.
/// `update_stacking_order_upwards` expects bottom -> top (`downwards` expects
/// top -> bottom).
///
/// `view.stacking` contains only currently shown windows. Unshown X11 windows
/// (other Desks, minimised, inactive tabs) remain mapped in Xwayland, so they
/// are placed strictly beneath every shown X11 window so X11 pointer routing
/// never delivers a click to a hidden window.
pub fn sync_stacking(state: &mut State) {
    if state.az.xwayland.wm.is_none() {
        return;
    }
    let shown = &state.az.view.stacking;
    let mut unshown: Vec<(WinId, &X11Surface)> = state
        .az
        .windows
        .iter()
        .filter(|(id, _)| !shown.contains(id))
        .filter_map(|(id, m)| m.x11().map(|x| (*id, x)))
        .collect();
    unshown.sort_by_key(|(id, _)| *id);
    let order: Vec<X11Surface> = unshown
        .into_iter()
        .map(|(_, x)| x.clone())
        .chain(shown.iter().filter_map(|id| state.az.windows.get(id).and_then(|m| m.x11()).cloned()))
        .collect();
    let xids: Vec<X11Window> = order.iter().map(X11Surface::window_id).collect();
    if xids == state.az.xwayland.last_stacking {
        return;
    }
    if !order.is_empty() {
        let Some(wm) = state.az.xwayland.wm.as_mut() else { return };
        if let Err(e) = wm.update_stacking_order_upwards(order.iter()) {
            debug!("syncing X11 stacking order: {e}");
            return;
        }
    }
    state.az.xwayland.last_stacking = xids;
}

/// Derives an Aizome `app_id` for an X11 window (`WM_CLASS` class, else instance).
pub fn x11_app_id(x11: &X11Surface) -> String {
    let class = x11.class();
    if !class.is_empty() { class } else { x11.instance() }
}

/// Resolves the authoritative local-client PID of an X11 window via XRes
/// (`SO_PEERCRED`), never falling back to client-spoofable `_NET_WM_PID`.
fn resolve_x11_pid(x11: &X11Surface) -> Option<i32> {
    x11.get_client_pid().ok().filter(|&p| p > 0).map(|p| p as i32)
}

/// Maps EWMH window types to Aizome's `utility` tag where appropriate.
pub fn x11_tag(x11: &X11Surface) -> Option<String> {
    match x11.window_type() {
        Some(
            WmWindowType::Utility
            | WmWindowType::Dialog
            | WmWindowType::Splash
            | WmWindowType::Toolbar
            | WmWindowType::Notification,
        ) => Some("utility".to_string()),
        _ => None,
    }
}

/// Whether an X11 window should receive Aizome's server-side decorations.
/// Smithay's `X11Surface::is_decorated()` returns `true` when the client asks
/// for NO WM decorations (client-side decorated); splash/notification/dock/
/// desktop EWMH window types are also borderless by convention.
pub fn x11_is_ssd(x11: &X11Surface) -> bool {
    !x11.is_decorated()
        && !matches!(
            x11.window_type(),
            Some(WmWindowType::Splash | WmWindowType::Notification | WmWindowType::Dock | WmWindowType::Desktop)
        )
}

/// Clamps a logical `(w, h)` size against an X11 window's `WM_NORMAL_HINTS`
/// `min_size` / `max_size` (ignoring non-positive hints; when `min == max`,
/// snaps to the fixed size as Mutter/KWin do for resized plugin editors).
fn clamp_to_normal_hints(x11: &X11Surface, (w, h): (i32, i32)) -> (i32, i32) {
    let min = x11.min_size();
    let max = x11.max_size();
    let clamp_dim = |val: i32, lo: Option<i32>, hi: Option<i32>| -> i32 {
        let lo = lo.filter(|&v| v > 0);
        let hi = hi.filter(|&v| v > 0);
        match (lo, hi) {
            (Some(l), Some(h)) => val.clamp(l, h.max(l)),
            (Some(l), None) => val.max(l),
            (None, Some(h)) => val.min(h),
            (None, None) => val,
        }
    };
    (
        clamp_dim(w.max(1), min.map(|s| s.w), max.map(|s| s.w)),
        clamp_dim(h.max(1), min.map(|s| s.h), max.map(|s| s.h)),
    )
}

/// Maps a managed X11 window into Aizome once both `map_window_request` and
/// `wl_surface` association have completed.
fn map_x11_window(state: &mut State, x11: X11Surface) {
    let xid = x11.window_id();
    if state.az.xwayland.by_x11_window.contains_key(&xid) {
        return;
    }
    let Some(surface) = x11.wl_surface() else {
        if !state.az.xwayland.pending_map.iter().any(|w| w.window_id() == xid) {
            state.az.xwayland.pending_map.push(x11);
        }
        return;
    };

    let app_id = x11_app_id(&x11);
    let title = x11.title();
    let pid = resolve_x11_pid(&x11);
    if let Some(p) = pid {
        state.az.xwayland.cached_pids.insert(xid, p);
    }
    // Retry RandR primary output if it raced Xwayland's initial wl_output creation.
    if state.az.xwayland.last_primary.is_none() {
        sync_outputs(state);
    }
    let parent = x11.is_transient_for().and_then(|pw| state.az.xwayland.win_id_for_x11(pw));
    let tag = x11_tag(&x11);
    let ssd = x11_is_ssd(&x11);
    let geo = x11.last_configure();
    let size = clamp_to_normal_hints(&x11, (geo.size.w.max(1), geo.size.h.max(1)));
    let fullscreen = x11.is_fullscreen();
    let maximized = x11.is_maximized();
    let sticky = x11.is_sticky();

    let id = state.az.next_window_id();
    let window = Window::new_x11_window(x11.clone());
    state.az.windows.insert(id, Mapped { id, window, view: WinView::default() });
    state.az.by_surface.insert(surface, id);
    state.az.xwayland.by_x11_window.insert(xid, id);

    info!(id, xid, app_id, title, ?pid, ssd, "X11 window opened");
    // Link any transient that mapped before its parent (e.g. VLC's first-run
    // modal dialog maps before VLC's main window) BEFORE logic places/focuses
    // the parent, so raising the parent lifts and focuses the modal dialog.
    let orphans: Vec<WinId> = state
        .az
        .windows
        .iter()
        .filter(|(other, _)| **other != id)
        .filter_map(|(other, m)| m.x11().filter(|o| o.is_transient_for() == Some(xid)).map(|_| *other))
        .collect();
    for other in orphans {
        state.toplevel_request(other, ToplevelRequest::ParentChanged(Some(id)));
    }
    let info = MapInfo {
        app_id,
        title,
        pid,
        parent,
        tag,
        ssd,
        size,
        fullscreen,
        fullscreen_output: None,
        maximized,
        sticky,
    };
    if state.lg.healthy() {
        state.lg_call((), |vt, st| (vt.window_mapped)(st, id, &info));
    } else {
        crate::fallback::window_mapped(state, id, &info);
    }
    state.az.window_outputs_dirty = true;
    crate::protocols::foreign_toplevel::window_opened(state, id);
    sync_stacking(state);
}

fn xdg_edge_from_x11(edge: ResizeEdge) -> xdg_toplevel::ResizeEdge {
    match edge {
        ResizeEdge::Top => xdg_toplevel::ResizeEdge::Top,
        ResizeEdge::Bottom => xdg_toplevel::ResizeEdge::Bottom,
        ResizeEdge::Left => xdg_toplevel::ResizeEdge::Left,
        ResizeEdge::Right => xdg_toplevel::ResizeEdge::Right,
        ResizeEdge::TopLeft => xdg_toplevel::ResizeEdge::TopLeft,
        ResizeEdge::TopRight => xdg_toplevel::ResizeEdge::TopRight,
        ResizeEdge::BottomLeft => xdg_toplevel::ResizeEdge::BottomLeft,
        ResizeEdge::BottomRight => xdg_toplevel::ResizeEdge::BottomRight,
    }
}

/// Finds an override-redirect X11 window under `pos` (skips all OR windows
/// while an X11-originated XDND drag is active and skips `WmWindowType::Dnd`
/// so drag-icon windows never intercept drops or clicks).
pub fn override_redirect_under(state: &State, pos: Point<f64, Logical>) -> Option<(Focus, Point<f64, Logical>)> {
    if state.az.xwayland.wm.as_ref().is_some_and(|w| w.is_xdnd_active()) {
        return None;
    }
    for x11 in state.az.x11_override_redirect.iter().rev() {
        let geo = x11.last_configure();
        let origin = geo.loc.to_f64();
        let local = pos - origin;
        if local.x < 0.0 || local.y < 0.0 || local.x >= geo.size.w as f64 || local.y >= geo.size.h as f64 {
            continue;
        }
        if x11.window_type() == Some(WmWindowType::Dnd) {
            continue;
        }
        let Some(wl_surface) = x11.wl_surface() else { continue };
        if smithay::desktop::utils::under_from_surface_tree(
            &wl_surface,
            local,
            (0, 0),
            smithay::desktop::WindowSurfaceType::ALL,
        )
        .is_some()
        {
            return Some((Focus::X11(x11.clone()), origin));
        }
    }
    None
}

// ---- Smithay trait implementations ------------------------------------------

impl XWaylandShellHandler for State {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.az.xwayland_shell
    }

    fn surface_associated(&mut self, _xwm: XwmId, wl_surface: WlSurface, surface: X11Surface) {
        let xid = surface.window_id();
        if let Some(pos) = self.az.xwayland.pending_map.iter().position(|w| w.window_id() == xid) {
            let pending = self.az.xwayland.pending_map.remove(pos);
            map_x11_window(self, pending);
            return;
        }
        if let Some(id) = self.az.xwayland.win_id_for_x11(xid) {
            self.az.by_surface.retain(|_, w| *w != id);
            self.az.by_surface.insert(wl_surface, id);
            self.redraw_window_now(id);
            return;
        }
        if surface.is_override_redirect() {
            let geo = surface.last_configure();
            if self.az.x11_override_redirect.iter().any(|w| w.window_id() == xid) {
                self.az.update_surface_tree_outputs(&wl_surface, geo.loc, true);
            }
            self.az.queue_redraw_rect(to_rect(geo));
        }
    }
}

impl XwmHandler for State {
    fn xwm_state(&mut self, xwm: XwmId) -> &mut X11Wm {
        let wm = self.az.xwayland.wm.as_mut().expect("X11Wm active while handling X11 event");
        debug_assert_eq!(wm.id(), xwm, "XwmId mismatch");
        wm
    }

    fn try_xwm_state(&mut self, xwm: XwmId) -> Option<&mut X11Wm> {
        self.az.xwayland.wm.as_mut().filter(|w| w.id() == xwm)
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn new_override_redirect_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn map_window_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Err(e) = window.set_mapped(true) {
            warn!(xid = window.window_id(), "failed to map X11 window: {e}");
            return;
        }
        if window.wl_surface().is_some() {
            map_x11_window(self, window);
        } else if !self.az.xwayland.pending_map.iter().any(|w| w.window_id() == window.window_id()) {
            self.az.xwayland.pending_map.push(window);
        }
    }

    fn map_window_notify(&mut self, _xwm: XwmId, window: X11Surface) {
        if !window.is_override_redirect()
            && window.wl_surface().is_some()
            && !self.az.xwayland.by_x11_window.contains_key(&window.window_id())
        {
            self.az.xwayland.pending_map.retain(|w| w.window_id() != window.window_id());
            map_x11_window(self, window);
        }
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        self.az.x11_override_redirect.retain(|w| w.window_id() != xid);
        let geo = window.last_configure();
        let rect = to_rect(geo);
        if let Some(old) = self.az.xwayland.or_rects.insert(xid, rect) {
            self.az.queue_redraw_rect(old);
        }
        if let Some(wl) = window.wl_surface() {
            self.az.update_surface_tree_outputs(&wl, geo.loc, true);
        }
        self.az.x11_override_redirect.push(window);
        self.az.queue_redraw_rect(rect);
    }

    fn unmapped_window(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        self.az.xwayland.pending_map.retain(|w| w.window_id() != xid);
        let was_or = self.az.x11_override_redirect.iter().any(|w| w.window_id() == xid);
        if was_or {
            self.az.x11_override_redirect.retain(|w| w.window_id() != xid);
            if let Some(old) = self.az.xwayland.or_rects.remove(&xid) {
                self.az.queue_redraw_rect(old);
            }
            self.az.queue_redraw_rect(to_rect(window.last_configure()));
            if let Some(ref surface) = window.wl_surface() {
                self.az.leave_surface_tree(surface);
                if self.az.xwayland.kb_grab.as_ref().is_some_and(|(_, s, _)| s == surface) {
                    release_keyboard_grab_if_ours(self);
                }
            }
            self.update_keyboard_focus();
        }
        if let Some(id) = self.az.xwayland.by_x11_window.remove(&xid) {
            self.az.xwayland.pings.remove(&xid);
            self.az.xwayland.cached_pids.remove(&xid);
            self.unmap_window(id);
            crate::recovery::windows_changed(self);
        }
        if !window.is_override_redirect() {
            let _ = window.set_mapped(false);
        }
    }

    fn destroyed_window(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        self.az.xwayland.pending_map.retain(|w| w.window_id() != xid);
        self.az.xwayland.pings.remove(&xid);
        self.az.xwayland.cached_pids.remove(&xid);
        let was_or = self.az.x11_override_redirect.iter().any(|w| w.window_id() == xid);
        if was_or {
            self.az.x11_override_redirect.retain(|w| w.window_id() != xid);
            if let Some(old) = self.az.xwayland.or_rects.remove(&xid) {
                self.az.queue_redraw_rect(old);
            }
            self.az.queue_redraw_rect(to_rect(window.last_configure()));
            if let Some(ref surface) = window.wl_surface() {
                self.az.leave_surface_tree(surface);
                if self.az.xwayland.kb_grab.as_ref().is_some_and(|(_, s, _)| s == surface) {
                    release_keyboard_grab_if_ours(self);
                }
            }
            self.update_keyboard_focus();
        }
        if let Some(id) = self.az.xwayland.by_x11_window.remove(&xid) {
            self.unmap_window(id);
            crate::recovery::windows_changed(self);
        }
    }

    fn configure_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        let xid = window.window_id();
        if let Some(id) = self.az.xwayland.win_id_for_x11(xid) {
            // Mapped managed window: Aizome's logic always owns placement (`x`/`y`),
            // and honors client-requested size (`w`/`h`) for Free active windows
            // (e.g. `xterm`, VST3 `onSize`, expanding dialogs) while refusing
            // Fill/Fullscreen/Split windows so WM authority stays intact.
            let prev_last = window.last_configure();
            if (w.is_some() || h.is_some())
                && let Some(m) = self.az.windows.get(&id)
            {
                let cur = m.view.rect;
                let req_w = w.map(|v| (v as i32).max(1)).unwrap_or(cur.w.max(1));
                let req_h = h.map(|v| (v as i32).max(1)).unwrap_or(cur.h.max(1));
                self.toplevel_request(id, ToplevelRequest::ClientResize { w: req_w, h: req_h });
                if window.last_configure() != prev_last {
                    self.redraw_window_now(id);
                    return;
                }
            }
            if let Some(m) = self.az.windows.get(&id) {
                let cur = m.view.rect;
                let last = window.last_configure();
                let target = if last.size.w > 0 && last.size.h > 0 {
                    Rectangle::new(Point::from((cur.x, cur.y)), last.size)
                } else {
                    from_rect(cur)
                };
                if target.size.w > 0 && target.size.h > 0 && target != last {
                    let _ = window.configure(target);
                    self.redraw_window_now(id);
                }
                return;
            }
        }
        // Unmapped or unmanaged: accept requested geometry so initial size is preserved.
        let mut geo = window.last_configure();
        if let Some(x) = x {
            geo.loc.x = x;
        }
        if let Some(y) = y {
            geo.loc.y = y;
        }
        if let Some(w) = w {
            geo.size.w = (w as i32).max(1);
        }
        if let Some(h) = h {
            geo.size.h = (h as i32).max(1);
        }
        let _ = window.configure(geo);
    }

    fn configure_notify(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        geometry: Rectangle<i32, Logical>,
        above: Option<X11Window>,
    ) {
        if window.is_override_redirect() {
            let xid = window.window_id();
            let is_mapped = if let Some(pos) = self.az.x11_override_redirect.iter().position(|w| w.window_id() == xid) {
                let w = self.az.x11_override_redirect.remove(pos);
                if let Some(above_id) = above
                    && let Some(idx) = self.az.x11_override_redirect.iter().position(|w| w.window_id() == above_id)
                {
                    self.az.x11_override_redirect.insert(idx + 1, w);
                } else {
                    self.az.x11_override_redirect.push(w);
                }
                true
            } else {
                false
            };
            if is_mapped && let Some(wl) = window.wl_surface() {
                self.az.update_surface_tree_outputs(&wl, geometry.loc, true);
            }
            let new_rect = to_rect(geometry);
            if let Some(old) = self.az.xwayland.or_rects.insert(xid, new_rect) {
                self.az.queue_redraw_rect(old);
            }
            self.az.queue_redraw_rect(new_rect);
        } else if let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) {
            self.redraw_window_now(id);
        }
    }

    fn property_notify(&mut self, _xwm: XwmId, window: X11Surface, property: WmWindowProperty) {
        let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) else { return };
        match property {
            WmWindowProperty::Title => {
                self.toplevel_request(id, ToplevelRequest::TitleChanged(window.title()));
                self.redraw_window_now(id);
            }
            WmWindowProperty::Class => {
                self.toplevel_request(id, ToplevelRequest::AppIdChanged(x11_app_id(&window)));
                self.redraw_window_now(id);
            }
            WmWindowProperty::TransientFor => {
                let parent = window.is_transient_for().and_then(|pw| self.az.xwayland.win_id_for_x11(pw));
                self.toplevel_request(id, ToplevelRequest::ParentChanged(parent));
            }
            WmWindowProperty::Hints => {
                if window.hints().is_some_and(|h| h.urgent) {
                    self.toplevel_request(id, ToplevelRequest::Activate { valid: false });
                }
            }
            WmWindowProperty::MotifHints => {
                self.toplevel_request(id, ToplevelRequest::Decorations);
            }
            WmWindowProperty::NormalHints => {
                if let Some(m) = self.az.windows.get(&id) {
                    let cur = (m.view.rect.w.max(1), m.view.rect.h.max(1));
                    let clamped = clamp_to_normal_hints(&window, cur);
                    if clamped != cur {
                        self.toplevel_request(id, ToplevelRequest::ClientResize { w: clamped.0, h: clamped.1 });
                    }
                }
            }
            _ => {}
        }
    }

    fn maximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) {
            self.toplevel_request(id, ToplevelRequest::Maximize(true));
        }
    }

    fn unmaximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) {
            self.toplevel_request(id, ToplevelRequest::Maximize(false));
        }
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) {
            self.toplevel_request(id, ToplevelRequest::Fullscreen { on: true, output: None });
        }
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) {
            self.toplevel_request(id, ToplevelRequest::Fullscreen { on: false, output: None });
        }
    }

    // Client-requested `_NET_WM_STATE_ABOVE` is intentionally ignored to match
    // Wayland and `xwayland-satellite`: only explicit user Float actions and
    // recognized auth prompts float windows above ordinary windows (outbound
    // `x11.set_above(float)` in `configure_serial` still reflects WM state).

    fn stick_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) {
            self.toplevel_request(id, ToplevelRequest::Sticky(true));
        }
    }

    fn unstick_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) {
            self.toplevel_request(id, ToplevelRequest::Sticky(false));
        }
    }

    fn minimize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) {
            self.toplevel_request(id, ToplevelRequest::Minimize);
        }
    }

    fn active_window_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        _timestamp: u32,
        currently_active_window: Option<X11Surface>,
    ) {
        let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) else { return };
        // Only grant focus change without urgency if the claimed active window
        // actually holds keyboard focus right now (prevents background focus stealing).
        let valid = currently_active_window.as_ref().is_some_and(|claimed| {
            self.az
                .seat
                .get_keyboard()
                .and_then(|k| k.current_focus())
                .is_some_and(|f| matches!(f, Focus::X11(ref cur) if cur.window_id() == claimed.window_id()))
        });
        self.toplevel_request(id, ToplevelRequest::Activate { valid });
    }

    fn move_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32) {
        if self.az.forwarded_buttons.is_empty() {
            return;
        }
        let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) else { return };
        let seat = self.az.seat.clone();
        let Some(serial) = self.az.last_button_serial else { return };
        self.toplevel_request(id, ToplevelRequest::Move { seat, serial });
    }

    fn resize_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32, resize_edge: ResizeEdge) {
        if self.az.forwarded_buttons.is_empty() {
            return;
        }
        let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) else { return };
        let seat = self.az.seat.clone();
        let Some(serial) = self.az.last_button_serial else { return };
        self.toplevel_request(id, ToplevelRequest::Resize { seat, serial, edges: xdg_edge_from_x11(resize_edge) });
    }

    fn ping_acked(&mut self, _xwm: XwmId, window: X11Surface, _timestamp: u32) {
        self.az.xwayland.record_pong(window.window_id());
    }

    fn allow_selection_access(&mut self, _xwm: XwmId, _selection: SelectionTarget) -> bool {
        // Match xwayland-satellite, Mutter, and KWin so CLI clipboard tools
        // (`xclip`/`xsel`, `tmux-yank`, editor clipboard providers) work when
        // invoked from a Wayland terminal, while still blocking reads on the
        // lock screen.
        !self.az.lock.is_locked()
    }

    fn send_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_type: String, fd: OwnedFd) {
        let seat = self.az.seat.clone();
        // Compositor-owned selections (such as screenshots stored as
        // `SelectionData::Bytes`) cannot be served by `request_*_client_selection`;
        // stream them directly on a worker thread so X11 clients can paste them.
        let compositor_bytes = match selection {
            SelectionTarget::Clipboard => current_data_device_selection_userdata(&seat).and_then(|d| match &*d {
                SelectionData::Bytes(bytes) => Some(bytes.clone()),
                SelectionData::X11 => None,
            }),
            SelectionTarget::Primary => current_primary_selection_userdata(&seat).and_then(|d| match &*d {
                SelectionData::Bytes(bytes) => Some(bytes.clone()),
                SelectionData::X11 => None,
            }),
        };
        if let Some(bytes) = compositor_bytes {
            std::thread::spawn(move || {
                use std::io::Write;
                let mut f = std::fs::File::from(fd);
                let _ = f.write_all(&bytes);
            });
            return;
        }
        match selection {
            SelectionTarget::Clipboard => {
                if let Err(e) = request_data_device_client_selection(&seat, mime_type, fd) {
                    debug!(?selection, "failed to forward Wayland clipboard to X11: {e}");
                }
            }
            SelectionTarget::Primary => {
                if let Err(e) = request_primary_client_selection(&seat, mime_type, fd) {
                    debug!(?selection, "failed to forward Wayland primary selection to X11: {e}");
                }
            }
        }
    }

    fn new_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        let dh = self.az.dh.clone();
        let seat = self.az.seat.clone();
        match selection {
            SelectionTarget::Clipboard => set_data_device_selection(&dh, &seat, mime_types, SelectionData::X11),
            SelectionTarget::Primary => set_primary_selection(&dh, &seat, mime_types, SelectionData::X11),
        }
    }

    fn cleared_selection(&mut self, _xwm: XwmId, selection: SelectionTarget) {
        let dh = self.az.dh.clone();
        let seat = self.az.seat.clone();
        match selection {
            SelectionTarget::Clipboard => {
                if current_data_device_selection_userdata(&seat).is_some_and(|d| matches!(*d, SelectionData::X11)) {
                    clear_data_device_selection(&dh, &seat);
                }
            }
            SelectionTarget::Primary => {
                if current_primary_selection_userdata(&seat).is_some_and(|d| matches!(*d, SelectionData::X11)) {
                    clear_primary_selection(&dh, &seat);
                }
            }
        }
    }

    fn disconnected(&mut self, _xwm: XwmId) {
        warn!("X11Wm disconnected from Xwayland");
        teardown_xwayland(self);
        schedule_restart(self);
    }
}

impl XWaylandKeyboardGrabHandler for State {
    fn grab(&mut self, surface: WlSurface, seat: smithay::input::Seat<Self>, grab: XWaylandKeyboardGrab<Self>) {
        // Respect session lock and Ctrl+Alt+Del recovery overlay.
        if self.az.lock.is_locked() || self.az.recovery.is_open() {
            return;
        }
        let Some(keyboard) = seat.get_keyboard() else { return };
        // Only grant keyboard grab if the requesting X11 surface currently has
        // keyboard focus (or is an OR popup while an X11 window has focus).
        let allowed = match keyboard.current_focus() {
            Some(Focus::X11(ref cur)) => {
                cur.wl_surface().as_ref() == Some(&surface)
                    || self.az.x11_override_redirect.iter().any(|w| w.wl_surface().as_ref() == Some(&surface))
            }
            _ => false,
        };
        if !allowed {
            debug!("rejecting XWaylandKeyboardGrab from unfocused surface");
            return;
        }
        let serial = SERIAL_COUNTER.next_serial();
        let grab_obj = grab.grab().clone();
        self.az.xwayland.kb_grab = Some((serial, surface, grab_obj));
        keyboard.set_grab(self, grab, serial);
    }

    fn keyboard_focus_for_xsurface(&self, surface: &WlSurface) -> Option<Self::KeyboardFocus> {
        if let Some(id) = self.az.window_for_surface(surface)
            && let Some(m) = self.az.windows.get(&id)
            && let Some(x11) = m.x11()
        {
            return Some(Focus::X11(x11.clone()));
        }
        if let Some(x11) = self.az.x11_override_redirect.iter().find(|w| w.wl_surface().as_ref() == Some(surface)) {
            return Some(Focus::X11(x11.clone()));
        }
        None
    }

    fn grab_destroyed(&mut self, grab: &ZwpXwaylandKeyboardGrabV1) {
        if self.az.xwayland.kb_grab.as_ref().is_some_and(|(_, _, g)| g == grab) {
            release_keyboard_grab_if_ours(self);
        }
    }
}

impl PointerWarpHandler for State {
    fn warp_pointer(&mut self, surface: WlSurface, _pointer: WlPointer, pos: Point<f64, Logical>, _serial: Serial) {
        if self.az.lock.is_locked() || self.az.recovery.is_open() {
            return;
        }
        let Some(pointer) = self.az.seat.get_pointer() else { return };
        // Per wp_pointer_warp_v1, honor warps while the surface has pointer
        // focus including under an implicit button-press ClickGrab (used by
        // DAWs/plugins for infinite knob drags), while still rejecting warps
        // during compositor move/resize/tab, popup, or DnD grabs.
        if pointer.is_grabbed()
            && !pointer
                .with_grab(|_, g| g.is::<smithay::input::pointer::ClickGrab<State>>())
                .unwrap_or(false)
        {
            return;
        }
        // Honor pointer warp only when the requesting surface (or its root) has
        // pointer focus, preventing background apps from hijacking the cursor.
        let mut root = surface.clone();
        while let Some(p) = get_parent(&root) {
            root = p;
        }
        let focused = pointer
            .current_focus()
            .and_then(|f| f.wl_surface_owned())
            .is_some_and(|fs| fs == surface || fs == root);
        if !focused {
            return;
        }
        // Reject out-of-bounds warp coordinates per wp_pointer_warp_v1.
        let bbox = smithay::desktop::utils::bbox_from_surface_tree(&surface, (0, 0));
        if pos.x < bbox.loc.x as f64
            || pos.y < bbox.loc.y as f64
            || pos.x > (bbox.loc.x + bbox.size.w) as f64
            || pos.y > (bbox.loc.y + bbox.size.h) as f64
        {
            return;
        }
        if let Some(origin) = self.az.surface_origin(&surface) {
            let old_pos = self.az.pointer_pos;
            let target = self.clamp_to_outputs(origin + pos);
            self.az.pointer_pos = target;
            let time = smithay::backend::input::InputTime::from_millis(self.az.start.elapsed().as_millis() as u32);
            let under = pointer.current_focus().map(|f| (f, origin));
            pointer.motion(
                self,
                under,
                &smithay::input::pointer::MotionEvent { location: target, serial: SERIAL_COUNTER.next_serial(), time },
            );
            pointer.frame(self);
            if let Some(o) = self.az.output_at(old_pos) {
                self.az.queue_redraw(&o);
            }
            if let Some(o) = self.az.output_at(target) {
                self.az.queue_redraw(&o);
            }
        }
    }
}

/// Pushes any live non-X11 seat clipboard/primary selection into a freshly
/// started `X11Wm` (essential for lazy socket-activated XWayland when the user
/// copies text or a screenshot before launching their first X11 app).
fn sync_initial_selections(state: &mut State) {
    let seat = state.az.seat.clone();
    let clipboard = if current_data_device_selection_userdata(&seat).is_some_and(|d| matches!(*d, SelectionData::X11)) {
        None
    } else {
        current_data_device_selection_mime_types(&seat)
    };
    let primary = if current_primary_selection_userdata(&seat).is_some_and(|d| matches!(*d, SelectionData::X11)) {
        None
    } else {
        current_primary_selection_mime_types(&seat)
    };
    if let Some(wm) = state.az.xwayland.wm.as_mut() {
        if let Some(mimes) = clipboard
            && !mimes.is_empty()
            && let Err(e) = wm.new_selection(SelectionTarget::Clipboard, Some(mimes))
        {
            debug!("syncing initial Wayland clipboard to X11: {e}");
        }
        if let Some(mimes) = primary
            && !mimes.is_empty()
            && let Err(e) = wm.new_selection(SelectionTarget::Primary, Some(mimes))
        {
            debug!("syncing initial Wayland primary selection to X11: {e}");
        }
    }
}

/// Syncs a mapped X11 window's position & size to X11 whenever Aizome updates
/// its geometry (`configure` or a size change in `publish_view`).
pub fn sync_x11_geometry(x11: &X11Surface, rect: crate::Rect) {
    let target = from_rect(rect);
    if x11.last_configure() != target {
        let _ = x11.configure(target);
    }
}

/// Syncs only a mapped X11 window's position while preserving `last_configure().size`
/// so position-only updates in `publish_view` never revert an in-flight `requested_size`.
pub fn sync_x11_position(x11: &X11Surface, x: i32, y: i32) {
    let cur = x11.last_configure();
    if cur.size.w <= 0 || cur.size.h <= 0 {
        return;
    }
    let target = Rectangle::new(Point::from((x, y)), cur.size);
    if cur != target {
        let _ = x11.configure(target);
    }
}

// ---- X11 client instrumentation (safe-by-default) ---------------------------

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

fn describe_connected_clients(wm: &X11Wm) -> Vec<String> {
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
            active.insert(client_id, AuditedX11Client { pid, comm: comm.clone(), unit: unit.clone(), connected_at: Instant::now() });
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

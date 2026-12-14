//! XWayland process lifecycle: lazy socket activation, spawn, teardown, and
//! crash recovery with bounded backoff.

use std::process::Stdio;
use std::time::{Duration, Instant};

use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, Mode, PostAction};
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::selection::data_device::{clear_data_device_selection, current_data_device_selection_userdata};
use smithay::wayland::selection::primary_selection::{
    clear_primary_selection, current_primary_selection_userdata,
};
use smithay::xwayland::{X11Wm, XWayland, XWaylandEvent, XWaylandSockets};
use tracing::{debug, info, warn};

use super::audit::{describe_connected_clients, spawn_stderr_reader};
use super::settings::{desired_scale, sync_outputs};
use super::wm::sync_initial_selections;
use super::{XWaylandMode, release_keyboard_grab_if_ours, sync_stacking};
use crate::WinId;
use crate::focus::Focus;
use crate::handlers::SelectionData;
use crate::state::{State, to_rect};

/// Registers calloop readiness watchers on pre-bound X11 listen sockets so the
/// first X11 client connection triggers `Xwayland` spawn without losing the
/// pending connection in the kernel listen queue.
pub(super) fn arm_lazy_sockets(state: &mut State, sockets: XWaylandSockets) {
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

pub(super) fn clear_socket_watchers(state: &mut State) {
    for token in state.az.xwayland.socket_tokens.drain(..) {
        state.az.lh.remove(token);
    }
}

fn make_stderr_pipe() -> (Stdio, Option<std::io::PipeReader>) {
    match std::io::pipe() {
        Ok((reader, writer)) => (Stdio::from(writer), Some(reader)),
        Err(_) => (Stdio::null(), None),
    }
}

pub(super) fn spawn_xwayland(state: &mut State, sockets: XWaylandSockets) {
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
        spawn_stderr_reader(reader, audit_clients);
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

/// Tears down a dead/disconnected `X11Wm` and unmaps all X11 windows cleanly
/// without disturbing Wayland clients or crashing the compositor.
pub(super) fn teardown_xwayland(state: &mut State) {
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
    state.az.xwayland.pending_states.clear();
    state.az.xwayland.last_settings = None;
    state.az.xwayland.last_primary = None;
    state.az.xwayland.last_stacking.clear();

    let or_windows: Vec<_> = state.az.x11_override_redirect.drain(..).collect();
    for or in or_windows {
        if let Some(wl) = or.surface.wl_surface() {
            state.az.leave_surface_tree(&wl);
        }
        state.az.queue_redraw_rect(or.last_rect);
        state.az.queue_redraw_rect(to_rect(or.surface.last_configure()));
    }

    let x11_ids: Vec<WinId> = state.az.xwayland.managed.values().map(|m| m.id).collect();
    state.az.xwayland.managed.clear();
    for id in x11_ids {
        state.unmap_window(id);
    }
    crate::recovery::windows_changed(state);
}

pub(super) fn schedule_restart(state: &mut State) {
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

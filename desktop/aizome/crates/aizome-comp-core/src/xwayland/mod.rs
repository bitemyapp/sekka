//! Native XWayland (`XWayland` + `X11Wm`) lifecycle, window management,
//! selections, settings, and client instrumentation.

mod audit;
mod lifecycle;
mod settings;
mod wm;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use smithay::output::Output;
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::wayland_protocols::xwayland::keyboard_grab::zv1::server::zwp_xwayland_keyboard_grab_v1::ZwpXwaylandKeyboardGrabV1;
use smithay::reexports::wayland_server::Client;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, Serial, Size};
use smithay::wayland::selection::SelectionTarget;
use smithay::xwayland::xwm::{WmWindowType, X11Window};
use smithay::xwayland::{X11Surface, X11Wm, XWaylandSockets};
use tracing::{debug, info, warn};

use crate::WinId;
use crate::focus::Focus;
use crate::state::{State, to_rect};

pub use self::settings::{sync_cursor, sync_outputs};

/// Launch policy for native XWayland.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum XWaylandMode {
    /// Disabled (`--no-xwayland` or `Xwayland` binary unavailable).
    #[default]
    Disabled,
    /// Pre-bind X11 listening sockets on startup and spawn `Xwayland` on the
    /// first connecting X11 client.
    Lazy,
    /// Spawn `Xwayland` immediately at compositor startup (`--eager-xwayland`).
    Eager,
}

/// Pre-map `_NET_WM_STATE` / `WM_CHANGE_STATE` client messages received before
/// an X11 window finishes mapping into Aizome (applied in `map_x11_window`).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PendingX11States {
    pub fullscreen: Option<bool>,
    pub maximized: Option<bool>,
    pub sticky: Option<bool>,
    pub minimized: Option<bool>,
}

/// Consolidated per-window state for a mapped managed X11 window.
#[derive(Debug)]
pub(super) struct ManagedX11 {
    pub id: WinId,
    pub pid: Option<i32>,
    pub ping_since: Option<Instant>,
}

/// Consolidated state for a mapped X11 override-redirect window (menus,
/// tooltips, dropdowns, DnD icons). Keeping `last_rect` and `last_surface_size`
/// alongside `surface` guarantees damage, output membership, and teardown stay
/// synchronized without parallel maps.
#[derive(Debug)]
pub struct OverrideRedirect {
    pub surface: X11Surface,
    pub last_rect: crate::Rect,
    pub last_surface_size: Option<Size<i32, Logical>>,
}

impl OverrideRedirect {
    pub fn new(surface: X11Surface, last_rect: crate::Rect) -> Self {
        Self { surface, last_rect, last_surface_size: None }
    }

    pub fn window_id(&self) -> X11Window {
        self.surface.window_id()
    }

    pub fn wl_surface(&self) -> Option<WlSurface> {
        self.surface.wl_surface()
    }

    pub fn alive(&self) -> bool {
        self.surface.alive()
    }
}

/// Compositor-owned XWayland state (lives in `Aizome`, survives logic reloads).
#[derive(Default)]
pub struct XWaylandManager {
    pub mode: XWaylandMode,
    pub display_number: Option<u32>,
    pub(super) sockets: Option<XWaylandSockets>,
    pub(super) socket_tokens: Vec<RegistrationToken>,
    pub(super) xwayland_source: Option<RegistrationToken>,
    pub(super) restart_timer: Option<RegistrationToken>,
    pub client: Option<Client>,
    pub wm: Option<X11Wm>,
    /// Managed X11 windows waiting for either `map_window_request` or
    /// `wl_surface` association via `xwayland-shell-v1`.
    pub(super) pending_map: Vec<X11Surface>,
    /// Pre-map EWMH state requests (`_NET_WM_STATE` / `WM_CHANGE_STATE`) sent
    /// before the window joined `managed`.
    pub(super) pending_states: HashMap<X11Window, PendingX11States>,
    /// Consolidated state for mapped managed X11 windows (WinId, cached PID,
    /// pending `_NET_WM_PING` timestamp).
    pub(super) managed: HashMap<X11Window, ManagedX11>,
    /// Monotonic non-zero `_NET_WM_PING` identifier generator.
    next_ping_id: u32,
    /// Active `XWaylandKeyboardGrab` ownership: the exact grab serial passed to
    /// `keyboard.set_grab`, the grabbing surface, and the protocol object so we
    /// never unset another grab (such as IBus's `InputMethodKeyboardGrab`).
    pub kb_grab: Option<(Serial, WlSurface, ZwpXwaylandKeyboardGrabV1)>,
    /// When the last `Xwayland` process was spawned (for crash backoff reset).
    pub(super) last_spawn: Option<Instant>,
    /// Earliest instant the next lazy `Xwayland` spawn is permitted (crash-loop
    /// backoff applied to spawning while keeping the lazy listen socket armed).
    pub(super) next_allowed_spawn: Option<Instant>,
    pub(super) backoff: Duration,
    /// Last applied scale/cursor/theme snapshot so we don't spam XSETTINGS/RESOURCE_MANAGER.
    last_settings: Option<settings::SyncedX11Settings>,
    pub(super) last_primary: Option<String>,
    /// Last synced bottom-to-top X11 stacking order so Wayland-only focus
    /// changes skip redundant `X11Wm::update_stacking_order_upwards` calls.
    pub(super) last_stacking: Vec<X11Window>,
}

impl XWaylandManager {
    pub fn win_id_for_x11(&self, xid: X11Window) -> Option<WinId> {
        self.managed.get(&xid).map(|m| m.id)
    }

    pub fn cached_pid(&self, xid: X11Window) -> Option<i32> {
        self.managed.get(&xid).and_then(|m| m.pid)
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
        if let Some(m) = self.managed.get_mut(&xid) {
            m.ping_since.get_or_insert_with(Instant::now);
        }
    }

    pub fn record_pong(&mut self, xid: X11Window) {
        if let Some(m) = self.managed.get_mut(&xid) {
            m.ping_since = None;
        }
    }

    pub fn ping_waiting(&self, xid: X11Window) -> Option<Duration> {
        self.managed.get(&xid).and_then(|m| m.ping_since).map(|t| t.elapsed())
    }

    pub fn forget_window(&mut self, id: WinId) {
        self.managed.retain(|_, m| m.id != id);
        self.last_stacking.clear();
    }

    pub fn prune_dead_pending(&mut self) {
        self.pending_map.retain(|w| w.alive());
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
            lifecycle::arm_lazy_sockets(state, sockets);
        }
        XWaylandMode::Eager => {
            info!(display = %display_str, "starting eager XWayland");
            lifecycle::spawn_xwayland(state, sockets);
        }
        XWaylandMode::Disabled => {}
    }
}

/// Synchronously stops XWayland and cleans up `/tmp/.X{n}-lock` and listen
/// sockets on compositor exit.
pub fn shutdown(state: &mut State) {
    state.az.xwayland.mode = XWaylandMode::Disabled;
    lifecycle::clear_socket_watchers(state);
    state.az.xwayland.sockets = None;
    if let Some(token) = state.az.xwayland.restart_timer.take() {
        state.az.lh.remove(token);
    }
    lifecycle::teardown_xwayland(state);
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
pub fn notify_compositor_selection(state: &mut State, ty: SelectionTarget, mime_types: Vec<String>) {
    if let Some(wm) = state.az.xwayland.wm.as_mut()
        && let Err(e) = wm.new_selection(ty, Some(mime_types))
    {
        debug!(?ty, "forwarding compositor selection to X11: {e}");
    }
}

/// Removes an override-redirect X11 window by XID, queuing damage for both its
/// last recorded rect and current configure rect, clearing `wl_surface.enter`
/// membership, releasing any owned keyboard grab, and refreshing focus.
pub fn remove_override_redirect(state: &mut State, xid: X11Window) -> bool {
    let Some(pos) = state.az.x11_override_redirect.iter().position(|w| w.window_id() == xid) else {
        return false;
    };
    let or = state.az.x11_override_redirect.remove(pos);
    state.az.queue_redraw_rect(or.last_rect);
    state.az.queue_redraw_rect(to_rect(or.surface.last_configure()));
    if let Some(ref surface) = or.surface.wl_surface() {
        state.az.leave_surface_tree(surface);
        if state.az.xwayland.kb_grab.as_ref().is_some_and(|(_, s, _)| s == surface) {
            release_keyboard_grab_if_ours(state);
        }
    }
    state.update_keyboard_focus();
    true
}

/// Reaps any dead override-redirect windows (and dead `pending_map` entries)
/// through the same full cleanup path used by `unmapped_window`/`destroyed_window`.
pub fn reap_dead_override_redirects(state: &mut State) {
    state.az.xwayland.prune_dead_pending();
    let dead: Vec<X11Window> =
        state.az.x11_override_redirect.iter().filter(|w| !w.alive()).map(OverrideRedirect::window_id).collect();
    for xid in dead {
        remove_override_redirect(state, xid);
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

/// Finds an override-redirect X11 window under `pos` (skips all OR windows
/// while an X11-originated XDND drag is active and skips `WmWindowType::Dnd`
/// so drag-icon windows never intercept drops or clicks).
pub fn override_redirect_under(state: &State, pos: Point<f64, Logical>) -> Option<(Focus, Point<f64, Logical>)> {
    if state.az.xwayland.wm.as_ref().is_some_and(|w| w.is_xdnd_active()) {
        return None;
    }
    for or in state.az.x11_override_redirect.iter().rev() {
        let geo = or.surface.last_configure();
        let origin = geo.loc.to_f64();
        let local = pos - origin;
        if local.x < 0.0 || local.y < 0.0 || local.x >= geo.size.w as f64 || local.y >= geo.size.h as f64 {
            continue;
        }
        if or.surface.window_type() == Some(WmWindowType::Dnd) {
            continue;
        }
        let Some(wl_surface) = or.surface.wl_surface() else { continue };
        if smithay::desktop::utils::under_from_surface_tree(
            &wl_surface,
            local,
            (0, 0),
            smithay::desktop::WindowSurfaceType::ALL,
        )
        .is_some()
        {
            return Some((Focus::X11(or.surface.clone()), origin));
        }
    }
    None
}

/// Expands Aizome's content-space rectangle outward by an X11 window's
/// `_GTK_FRAME_EXTENTS` into X11 protocol wire space (`XConfigureWindow`),
/// keeping `Window::geometry()` (content) and X11 wire geometry aligned.
pub fn x11_wire_rect(x11: &X11Surface, rect: crate::Rect) -> Rectangle<i32, Logical> {
    let ext = x11.frame_extents();
    Rectangle::new(
        Point::from((rect.x.saturating_sub(ext.left), rect.y.saturating_sub(ext.top))),
        Size::from((
            rect.w.saturating_add(ext.left).saturating_add(ext.right).max(1),
            rect.h.saturating_add(ext.top).saturating_add(ext.bottom).max(1),
        )),
    )
}

/// Syncs a mapped X11 window's position & size to X11 whenever Aizome updates
/// its geometry (`configure` or a size change in `publish_view`).
pub fn sync_x11_geometry(x11: &X11Surface, rect: crate::Rect) {
    let target = x11_wire_rect(x11, rect);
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
    let ext = x11.frame_extents();
    let target = Rectangle::new(Point::from((x.saturating_sub(ext.left), y.saturating_sub(ext.top))), cur.size);
    if cur != target {
        let _ = x11.configure(target);
    }
}

/// Helper for `settings.rs` to check whether a given output matches the active layout.
pub(super) fn primary_scale_for(outputs: &[Output], primary: Option<&Output>) -> f64 {
    primary
        .or_else(|| outputs.first())
        .map(|o| o.current_scale().fractional_scale())
        .unwrap_or(1.0)
        .max(1.0)
}

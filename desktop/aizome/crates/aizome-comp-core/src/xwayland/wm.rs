//! Smithay `XWaylandShellHandler`, `XwmHandler`, `XWaylandKeyboardGrabHandler`,
//! window mapping, and initial selection bridging.

use std::os::fd::OwnedFd;

use smithay::desktop::Window;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_protocols::xwayland::keyboard_grab::zv1::server::zwp_xwayland_keyboard_grab_v1::ZwpXwaylandKeyboardGrabV1;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Rectangle, SERIAL_COUNTER};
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
use smithay::xwayland::xwm::{Reorder, ResizeEdge, WmWindowProperty, X11Window, XwmId};
use smithay::xwayland::{X11Surface, X11Wm, XwmHandler};
use tracing::{debug, info, warn};

use super::lifecycle::{schedule_restart, teardown_xwayland};
use super::settings::sync_outputs;
use super::{
    ManagedX11, OverrideRedirect, release_keyboard_grab_if_ours, remove_override_redirect, sync_stacking,
    sync_x11_geometry, x11_app_id, x11_is_ssd, x11_tag, x11_wire_rect,
};
use crate::WinId;
use crate::focus::Focus;
use crate::handlers::SelectionData;
use crate::logic::{MapInfo, ToplevelRequest};
use crate::state::{Mapped, State, to_rect};
use crate::view::WinView;

/// Resolves the authoritative local-client PID of an X11 window via XRes
/// (`SO_PEERCRED`), never falling back to client-spoofable `_NET_WM_PID`.
fn resolve_x11_pid(x11: &X11Surface) -> Option<i32> {
    x11.get_client_pid().ok().filter(|&p| p > 0).map(|p| p as i32)
}

/// Clamps a logical `(w, h)` size against an X11 window's `WM_NORMAL_HINTS`
/// `min_size` / `max_size` and snaps to `base_size + n * size_inc` when
/// `PResizeInc` is set (ignoring non-positive hints; when `min == max`,
/// snaps to the fixed size as Mutter/KWin do for resized plugin editors).
fn clamp_to_normal_hints(x11: &X11Surface, (w, h): (i32, i32)) -> (i32, i32) {
    let min = x11.min_size();
    let max = x11.max_size();
    let base = x11.base_size();
    let inc = x11.size_inc();
    let clamp_dim = |val: i32, lo: Option<i32>, hi: Option<i32>, b: Option<i32>, step: Option<i32>| -> i32 {
        let lo = lo.filter(|&v| v > 0);
        let hi = hi.filter(|&v| v > 0);
        let clamped = match (lo, hi) {
            (Some(l), Some(h)) => val.clamp(l, h.max(l)),
            (Some(l), None) => val.max(l),
            (None, Some(h)) => val.min(h),
            (None, None) => val,
        };
        if let Some(step) = step.filter(|&s| s > 1) {
            let b = i64::from(b.unwrap_or(0).max(0));
            let step = i64::from(step);
            let lo_bound = i64::from(lo.unwrap_or(1));
            let hi_bound = i64::from(hi.unwrap_or(i32::MAX)).max(lo_bound);
            let delta = (i64::from(clamped) - b).max(0);
            let snapped = b + (delta / step) * step;
            let res = if snapped < lo_bound {
                let steps_up = (lo_bound - b + step - 1).max(0) / step;
                (b + steps_up * step).min(hi_bound)
            } else {
                snapped.clamp(lo_bound, hi_bound)
            };
            res.clamp(1, i64::from(i32::MAX)) as i32
        } else {
            clamped
        }
    };
    (
        clamp_dim(w.max(1), min.map(|s| s.w), max.map(|s| s.w), base.map(|s| s.w), inc.map(|s| s.w)),
        clamp_dim(h.max(1), min.map(|s| s.h), max.map(|s| s.h), base.map(|s| s.h), inc.map(|s| s.h)),
    )
}

/// Maps a managed X11 window into Aizome once both `map_window_request` and
/// `wl_surface` association have completed.
fn map_x11_window(state: &mut State, x11: X11Surface) {
    let xid = x11.window_id();
    if state.az.xwayland.managed.contains_key(&xid) {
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
    // Retry RandR primary output if it raced Xwayland's wl_output creation or
    // a runtime primary-output switch.
    let desired_primary = state.az.primary_output().map(|o| o.name());
    if state.az.xwayland.last_primary != desired_primary {
        sync_outputs(state);
    }
    let parent = x11.is_transient_for().and_then(|pw| state.az.xwayland.win_id_for_x11(pw));
    let tag = x11_tag(&x11);
    let ssd = x11_is_ssd(&x11);
    let geo = x11.last_configure();
    let ext = x11.frame_extents();
    let content_size = (
        geo.size.w.saturating_sub(ext.left).saturating_sub(ext.right).max(1),
        geo.size.h.saturating_sub(ext.top).saturating_sub(ext.bottom).max(1),
    );
    let size = clamp_to_normal_hints(&x11, content_size);
    let pending = state.az.xwayland.pending_states.remove(&xid).unwrap_or_default();
    let fullscreen = pending.fullscreen.unwrap_or_else(|| x11.is_fullscreen());
    let maximized = pending.maximized.unwrap_or_else(|| x11.is_maximized());
    let sticky = pending.sticky.unwrap_or_else(|| x11.is_sticky());
    let minimized = pending.minimized.unwrap_or_else(|| x11.is_hidden());

    let id = state.az.next_window_id();
    let window = Window::new_x11_window(x11.clone());
    state.az.windows.insert(id, Mapped { id, window, view: WinView::default() });
    state.az.by_surface.insert(surface, id);
    state.az.xwayland.managed.insert(xid, ManagedX11 { id, pid, ping_since: None });
    state.az.xwayland.last_stacking.clear();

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
        size,
        parent,
        tag,
        pid,
        ssd,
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
    if minimized {
        state.toplevel_request(id, ToplevelRequest::Minimize);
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

/// Pushes any live non-X11 seat clipboard/primary selection into a freshly
/// started `X11Wm` (essential for lazy socket-activated XWayland when the user
/// copies text or a screenshot before launching their first X11 app).
pub(super) fn sync_initial_selections(state: &mut State) {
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
            && !self.az.xwayland.managed.contains_key(&window.window_id())
        {
            self.az.xwayland.pending_map.retain(|w| w.window_id() != window.window_id());
            map_x11_window(self, window);
        }
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        if let Some(pos) = self.az.x11_override_redirect.iter().position(|w| w.window_id() == xid) {
            let prev = self.az.x11_override_redirect.remove(pos);
            self.az.queue_redraw_rect(prev.last_rect);
        }
        let geo = window.last_configure();
        let rect = to_rect(geo);
        if let Some(wl) = window.wl_surface() {
            self.az.update_surface_tree_outputs(&wl, geo.loc, true);
        }
        self.az.x11_override_redirect.push(OverrideRedirect::new(window, rect));
        self.az.queue_redraw_rect(rect);
    }

    fn unmapped_window(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        self.az.xwayland.pending_map.retain(|w| w.window_id() != xid);
        self.az.xwayland.pending_states.remove(&xid);
        remove_override_redirect(self, xid);
        if let Some(managed) = self.az.xwayland.managed.remove(&xid) {
            self.az.xwayland.last_stacking.clear();
            self.unmap_window(managed.id);
            crate::recovery::windows_changed(self);
        }
        if !window.is_override_redirect() {
            let _ = window.set_mapped(false);
        }
    }

    fn destroyed_window(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        self.az.xwayland.pending_map.retain(|w| w.window_id() != xid);
        self.az.xwayland.pending_states.remove(&xid);
        remove_override_redirect(self, xid);
        if let Some(managed) = self.az.xwayland.managed.remove(&xid) {
            self.az.xwayland.last_stacking.clear();
            self.unmap_window(managed.id);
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
            let ext = window.frame_extents();
            if (w.is_some() || h.is_some())
                && let Some(m) = self.az.windows.get(&id)
            {
                let cur = m.view.rect;
                let req_w = w
                    .map(|v| (v.min(i32::MAX as u32) as i32).saturating_sub(ext.left).saturating_sub(ext.right).max(1))
                    .unwrap_or(cur.w.max(1));
                let req_h = h
                    .map(|v| (v.min(i32::MAX as u32) as i32).saturating_sub(ext.top).saturating_sub(ext.bottom).max(1))
                    .unwrap_or(cur.h.max(1));
                self.toplevel_request(id, ToplevelRequest::ClientResize { w: req_w, h: req_h });
                if window.last_configure() != prev_last {
                    self.redraw_window_now(id);
                    return;
                }
            }
            if let Some(m) = self.az.windows.get(&id) {
                let cur = m.view.rect;
                let last = window.last_configure();
                let wire = x11_wire_rect(&window, cur);
                let target = if last.size.w > 0 && last.size.h > 0 {
                    Rectangle::new(wire.loc, last.size)
                } else {
                    wire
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
            if let Some(pos) = self.az.x11_override_redirect.iter().position(|w| w.window_id() == xid) {
                let mut or = self.az.x11_override_redirect.remove(pos);
                let old_rect = or.last_rect;
                let new_rect = to_rect(geometry);
                or.last_rect = new_rect;
                if let Some(wl) = or.surface.wl_surface() {
                    self.az.update_surface_tree_outputs(&wl, geometry.loc, true);
                }
                if let Some(above_id) = above
                    && let Some(idx) = self.az.x11_override_redirect.iter().position(|w| w.window_id() == above_id)
                {
                    self.az.x11_override_redirect.insert(idx + 1, or);
                } else {
                    self.az.x11_override_redirect.push(or);
                }
                self.az.queue_redraw_rect(old_rect);
                self.az.queue_redraw_rect(new_rect);
            }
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
            WmWindowProperty::MotifHints | WmWindowProperty::WindowType => {
                self.toplevel_request(id, ToplevelRequest::Decorations);
            }
            WmWindowProperty::FrameExtents => {
                if let Some(m) = self.az.windows.get(&id) {
                    let rect = m.view.rect;
                    sync_x11_geometry(&window, rect);
                    self.redraw_window_now(id);
                }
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
        let xid = window.window_id();
        if let Some(id) = self.az.xwayland.win_id_for_x11(xid) {
            self.toplevel_request(id, ToplevelRequest::Maximize(true));
        } else {
            self.az.xwayland.pending_states.entry(xid).or_default().maximized = Some(true);
        }
    }

    fn unmaximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        if let Some(id) = self.az.xwayland.win_id_for_x11(xid) {
            self.toplevel_request(id, ToplevelRequest::Maximize(false));
        } else {
            self.az.xwayland.pending_states.entry(xid).or_default().maximized = Some(false);
        }
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        if let Some(id) = self.az.xwayland.win_id_for_x11(xid) {
            self.toplevel_request(id, ToplevelRequest::Fullscreen { on: true, output: None });
        } else {
            self.az.xwayland.pending_states.entry(xid).or_default().fullscreen = Some(true);
        }
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        if let Some(id) = self.az.xwayland.win_id_for_x11(xid) {
            self.toplevel_request(id, ToplevelRequest::Fullscreen { on: false, output: None });
        } else {
            self.az.xwayland.pending_states.entry(xid).or_default().fullscreen = Some(false);
        }
    }

    fn modal_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_modal(true);
        if let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) {
            self.toplevel_request(id, ToplevelRequest::ModalChanged);
        }
    }

    fn unmodal_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_modal(false);
        if let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) {
            self.toplevel_request(id, ToplevelRequest::ModalChanged);
        }
    }

    // Client-requested `_NET_WM_STATE_ABOVE` is intentionally ignored to match
    // Wayland and `xwayland-satellite`: only explicit user Float actions and
    // recognized auth prompts float windows above ordinary windows (outbound
    // `x11.set_above(float)` in `configure_serial` still reflects WM state).

    fn stick_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        if let Some(id) = self.az.xwayland.win_id_for_x11(xid) {
            self.toplevel_request(id, ToplevelRequest::Sticky(true));
        } else {
            self.az.xwayland.pending_states.entry(xid).or_default().sticky = Some(true);
        }
    }

    fn unstick_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        if let Some(id) = self.az.xwayland.win_id_for_x11(xid) {
            self.toplevel_request(id, ToplevelRequest::Sticky(false));
        } else {
            self.az.xwayland.pending_states.entry(xid).or_default().sticky = Some(false);
        }
    }

    fn minimize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        if let Some(id) = self.az.xwayland.win_id_for_x11(xid) {
            self.toplevel_request(id, ToplevelRequest::Minimize);
        } else {
            self.az.xwayland.pending_states.entry(xid).or_default().minimized = Some(true);
        }
    }

    fn unminimize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let xid = window.window_id();
        if let Some(id) = self.az.xwayland.win_id_for_x11(xid) {
            self.toplevel_request(id, ToplevelRequest::Unminimize);
        } else {
            self.az.xwayland.pending_states.entry(xid).or_default().minimized = Some(false);
        }
    }

    fn demands_attention_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_demands_attention(true);
        if let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) {
            self.toplevel_request(id, ToplevelRequest::DemandsAttention(true));
        }
    }

    fn undemands_attention_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_demands_attention(false);
        if let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) {
            self.toplevel_request(id, ToplevelRequest::DemandsAttention(false));
        }
    }

    fn randr_primary_output_change(&mut self, _xwm: XwmId, _output_name: Option<String>) {
        // Re-sync if our desired primary output hasn't been applied yet (e.g.
        // a runtime hotplug or primary change raced Xwayland's wl_output list).
        let desired_primary = self.az.primary_output().map(|o| o.name());
        if self.az.xwayland.last_primary != desired_primary {
            sync_outputs(self);
        }
    }

    fn active_window_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        _timestamp: u32,
        currently_active_window: Option<X11Surface>,
    ) {
        let req_xid = window.window_id();
        let Some(id) = self.az.xwayland.win_id_for_x11(req_xid) else { return };
        // Do not trust client-supplied `currently_active_window` alone: any X11
        // app can read `_NET_ACTIVE_WINDOW` from root and echo it back to steal
        // focus. Allow focus transfer without urgency only when the currently
        // focused X11 window is the same window, belongs to the same
        // authoritative XRes PID (same app), or shares a transient parent/child
        // link with the requested window. Otherwise mark urgent without stealing.
        let focused_x11 = self.az.seat.get_keyboard().and_then(|k| k.current_focus()).and_then(|f| match f {
            Focus::X11(cur) => Some(cur),
            Focus::Wayland(_) => None,
        });
        let valid = focused_x11.is_some_and(|cur| {
            let cur_xid = cur.window_id();
            if cur_xid == req_xid {
                return true;
            }
            if window.is_transient_for() == Some(cur_xid) || cur.is_transient_for() == Some(req_xid) {
                return true;
            }
            let req_pid = self.az.xwayland.cached_pid(req_xid);
            let cur_pid = self.az.xwayland.cached_pid(cur_xid);
            if req_pid.is_some() && req_pid == cur_pid {
                return currently_active_window.as_ref().is_none_or(|c| c.window_id() == cur_xid);
            }
            false
        });
        self.toplevel_request(id, ToplevelRequest::Activate { valid });
    }

    fn move_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32) {
        if self.az.forwarded_buttons.is_empty() {
            return;
        }
        let xid = window.window_id();
        let Some(id) = self.az.xwayland.win_id_for_x11(xid) else { return };
        let seat = self.az.seat.clone();
        let Some(pointer) = seat.get_pointer() else { return };
        let serial = pointer
            .with_grab(|serial, grab| {
                if grab.is::<smithay::input::pointer::ClickGrab<Self>>()
                    && grab
                        .start_data()
                        .focus
                        .as_ref()
                        .is_some_and(|(f, _)| matches!(f, Focus::X11(cur) if cur.window_id() == xid))
                {
                    Some(serial)
                } else {
                    None
                }
            })
            .flatten()
            .or_else(|| {
                pointer
                    .current_focus()
                    .is_some_and(|f| matches!(f, Focus::X11(cur) if cur.window_id() == xid))
                    .then_some(self.az.last_button_serial)
                    .flatten()
            });
        let Some(serial) = serial else { return };
        self.toplevel_request(id, ToplevelRequest::Move { seat, serial });
    }

    fn resize_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32, resize_edge: ResizeEdge) {
        if self.az.forwarded_buttons.is_empty() {
            return;
        }
        let xid = window.window_id();
        let Some(id) = self.az.xwayland.win_id_for_x11(xid) else { return };
        let seat = self.az.seat.clone();
        let Some(pointer) = seat.get_pointer() else { return };
        let serial = pointer
            .with_grab(|serial, grab| {
                if grab.is::<smithay::input::pointer::ClickGrab<Self>>()
                    && grab
                        .start_data()
                        .focus
                        .as_ref()
                        .is_some_and(|(f, _)| matches!(f, Focus::X11(cur) if cur.window_id() == xid))
                {
                    Some(serial)
                } else {
                    None
                }
            })
            .flatten()
            .or_else(|| {
                pointer
                    .current_focus()
                    .is_some_and(|f| matches!(f, Focus::X11(cur) if cur.window_id() == xid))
                    .then_some(self.az.last_button_serial)
                    .flatten()
            });
        let Some(serial) = serial else { return };
        self.toplevel_request(id, ToplevelRequest::Resize { seat, serial, edges: xdg_edge_from_x11(resize_edge) });
    }

    fn cancel_move_resize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if let Some(id) = self.az.xwayland.win_id_for_x11(window.window_id()) {
            self.toplevel_request(id, ToplevelRequest::CancelMoveResize);
        }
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
            crate::handlers::stream_bytes_to_fd(&self.az.lh, bytes, fd);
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
        // Never overwrite an active non-XWayland keyboard grab (such as an IME
        // `InputMethodKeyboardGrab` or Wayland popup grab).
        let ours = self.az.xwayland.kb_grab.as_ref().is_some_and(|(s, _, _)| keyboard.has_grab(*s));
        if keyboard.is_grabbed() && !ours {
            debug!("rejecting XWaylandKeyboardGrab while another keyboard grab is active");
            return;
        }
        let is_or = self.az.x11_override_redirect.iter().any(|w| w.wl_surface().as_ref() == Some(&surface));
        // Grant keyboard grab if the requesting X11 surface currently holds
        // keyboard focus, OR is an OR popup while an X11 window holds keyboard
        // or pointer focus (e.g. context menu opened by right-clicking an
        // unfocused X11 window while a Wayland window held keyboard focus).
        let allowed = match keyboard.current_focus() {
            Some(Focus::X11(ref cur)) => cur.wl_surface().as_ref() == Some(&surface) || is_or,
            _ => is_or && seat.get_pointer().and_then(|p| p.current_focus()).is_some_and(|f| matches!(f, Focus::X11(_))),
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
        if let Some(or) = self.az.x11_override_redirect.iter().find(|w| w.wl_surface().as_ref() == Some(surface)) {
            return Some(Focus::X11(or.surface.clone()));
        }
        None
    }

    fn grab_destroyed(&mut self, grab: &ZwpXwaylandKeyboardGrabV1) {
        if self.az.xwayland.kb_grab.as_ref().is_some_and(|(_, _, g)| g == grab) {
            release_keyboard_grab_if_ours(self);
            self.update_keyboard_focus();
        }
    }
}

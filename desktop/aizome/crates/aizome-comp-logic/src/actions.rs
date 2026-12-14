//! Window-management actions: the model changes, then the windows behind
//! it hear about it (configures, focus, redraws, IPC events). Also what
//! happens when windows come and go, and the logic taking in the windows
//! the core has when it starts (after a reload, say).

use aizome_comp_core::aizome_ipc::{DeskInfo, Event, Rect as IpcRect, WindowInfo};
use aizome_comp_core::logic::{MapInfo, ToplevelRequest};
use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::output::Output;
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::utils::Serial;
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::{ToplevelCachedState, ToplevelSurface, XdgToplevelSurfaceData};
use tracing::info;

use crate::prelude::*;
use crate::wm::{DeskId, DeskMove, Placement, Refocus, Role, ScreenGeom, Side};

/// One work area for initial bounds, restored geometry, fill/split and
/// subsequent shell/output changes. The Deskbar does not use an exclusive
/// zone, but automatic placement must reserve its column all the same.
pub(crate) fn window_area(az: &Aizome, output: &Output) -> Rect {
    crate::wm::beside(az.usable_area(output), az.deskbar_rect(output))
}

/// What the logic does to windows, on the compositor's state.
pub trait Actions {
    fn focus_window(&mut self, id: Option<WinId>);
    fn apply_refocus(&mut self, r: Refocus);
    fn activate_window(&mut self, id: WinId);
    fn close_window(&mut self, id: WinId);
    fn minimise(&mut self, id: WinId);
    fn unminimise(&mut self, id: WinId);
    fn hide_app(&mut self, app_id: &str);
    fn hide_others(&mut self, app_id: &str);
    fn show_app(&mut self, app_id: &str);
    fn set_fill(&mut self, id: WinId, on: Option<bool>);
    fn set_split(&mut self, id: WinId, side: Side);
    fn set_fullscreen(&mut self, id: WinId, on: Option<bool>);
    fn move_window(&mut self, id: WinId, x: i32, y: i32);
    fn resize_window(&mut self, id: WinId, rect: Rect);
    fn set_float(&mut self, id: WinId, on: Option<bool>);
    fn set_sticky(&mut self, id: WinId, on: Option<bool>);
    fn move_to_desk(&mut self, id: WinId, desk: DeskId, follow: bool);
    /// Shows a Desk on the display with the focus (see [`Actions::show_desk`]).
    fn switch_desk(&mut self, desk: DeskId);
    /// Shows a Desk on a display (the one with the focus by default) and
    /// makes it current; one another display shows swaps places with it.
    fn show_desk(&mut self, output: Option<&str>, desk: DeskId);
    /// Gives the focus to a display (its Desk current).
    fn focus_screen(&mut self, output: &str);
    /// Parks a Desk (its windows are told they're suspended) or unparks
    /// it; the current Desk isn't parked. True if that changed it.
    fn set_desk_parked(&mut self, desk: DeskId, park: bool) -> bool;
    /// Removes a Desk, for the bar's Remove (IPC `remove-desk`) and the
    /// overview's Delete alike: its windows join the Desk before it, a
    /// display that showed it shows another, and the Desks are saved.
    /// False, with nothing changed, when it's not one or can't go: every
    /// display keeps a Desk, and the last Desk stays.
    fn remove_desk(&mut self, desk: DeskId) -> bool;
    fn emit_desks(&mut self);
    fn stack(&mut self, a: WinId, b: WinId) -> bool;
    /// Stacks `b` before the `at`th of `a`'s tabs (`None`: after them).
    fn stack_at(&mut self, a: WinId, b: WinId, at: Option<usize>) -> bool;
    fn unstack(&mut self, id: WinId, to: Option<(i32, i32)>) -> bool;
    /// Moves a tab one place along its group, sliding the tabs there.
    fn move_tab(&mut self, id: WinId, forward: bool) -> bool;
    fn show_group_member(&mut self, id: WinId);
    fn lower_window(&mut self, id: WinId);
    fn stack_with_behind(&mut self, id: WinId);
    fn spawn(&mut self, argv: &[String], cwd: Option<std::path::PathBuf>) -> Result<u32, String>;
    fn desk_folder(&self) -> Option<std::path::PathBuf>;
    /// Queues redraws wherever a window (with its decorations) shows.
    fn redraw_window(&mut self, id: WinId);
    /// The usable area and decoration insets for placing a window.
    fn usable_for(&self, id: WinId) -> (Rect, crate::wm::Insets);
    /// Asks the client for a size (sent with the next configure).
    fn request_size(&mut self, id: WinId, w: i32, h: i32);
    /// Sends a window its state.
    fn configure(&mut self, id: WinId);
    /// Describes a window for IPC.
    fn window_info(&self, id: WinId) -> Option<WindowInfo>;
}

impl Actions for State {
    /// Focuses a window (or nothing): the model, keyboard focus, activated
    /// states, decorations and IPC.
    fn focus_window(&mut self, id: Option<WinId>) {
        // If an X11 parent has a shown `_NET_WM_STATE_MODAL` transient child
        // (e.g. VLC's first-run dialog mapped before its parent, or clicking a
        // modal-blocked main window), raise the parent + modal stack together
        // and focus the topmost modal child instead of the blocked parent.
        let modal_target = id.and_then(|target| {
            let l = self.lg.r();
            let mut cur = target;
            let mut redirected = None;
            for _ in 0..8 {
                let modal_child = l.wm.shown_stacking().into_iter().rev().find(|&c| {
                    l.wm.get(c).is_some_and(|w| w.parent == Some(cur))
                        && self.az.windows.get(&c).and_then(|m| m.x11()).is_some_and(|x| x.is_modal())
                });
                match modal_child {
                    Some(child) => {
                        cur = child;
                        redirected = Some(child);
                    }
                    None => break,
                }
            }
            redirected
        });
        let l = self.lg.m();
        let prev = l.wm.focused();
        let desk = l.wm.current_desk();
        if let (Some(parent), Some(child)) = (id, modal_target) {
            l.wm.raise(parent);
            l.wm.focus(Some(child));
        } else {
            l.wm.focus(id);
        }
        let now = l.wm.focused();
        // A window on another display takes the focus there.
        if l.wm.current_desk() != desk {
            current_desk_changed(self);
        }
        let l = self.lg.m();
        if !l.auto_focusing && now.is_some() {
            // An explicit user focus choice (including reselecting the
            // already-focused window via click or IPC) must not be overridden
            // later by an initially-unidentified window promoting on `AppIdChanged`.
            for d in l.wins.values_mut() {
                d.late_prompt_may_focus = false;
            }
        }
        // Selecting a tab also changes the previous active member's IPC
        // state, even when the previously focused window was outside it.
        if let Some(id) = now {
            for member in l.wm.group_members(id) {
                l.window_changed(member);
            }
        }
        if prev != now {
            for (w, on) in [(prev, false), (now, true)] {
                if let Some(w) = w {
                    if let Some(m) = self.az.windows.get(&w) {
                        m.window.set_activated(on);
                    }
                    self.configure(w);
                    self.lg.m().window_changed(w);
                    self.redraw_window(w);
                }
            }
            self.az.ipc.emit(&Event::WindowFocused { id: now });
            // Focus moving to another window closes the open menus.
            let surface = now.and_then(|w| self.az.windows.get(&w)).and_then(|m| m.surface());
            if self.az.popup_grab.as_ref().is_some_and(|g| g.live() && surface.as_ref() != Some(&g.root)) {
                self.dismiss_popup_grab();
            }
            // And takes the keys from a layer surface clicked earlier (the
            // bar, the Deskbar): a window that opens or is switched to gets
            // what's typed next.
            if now.is_some() {
                self.az.layer_focus = None;
            }
        }
        if let Some(w) = now {
            // Raising changes what overlaps what.
            self.redraw_window(w);
            self.az.window_outputs_dirty = true;
        }
        self.update_keyboard_focus();
    }

    fn apply_refocus(&mut self, r: Refocus) {
        if let Refocus::To(id) = r {
            let prev = self.lg.r().auto_focusing;
            self.lg.m().auto_focusing = true;
            self.focus_window(id);
            self.lg.m().auto_focusing = prev;
        } else {
            self.update_keyboard_focus();
        }
    }

    /// Shows a window wherever it is (its Desk, unminimised, its app
    /// unhidden) and focuses it.
    fn activate_window(&mut self, id: WinId) {
        let before = self.lg.r().wm.current_desk();
        let hidden_app = self.lg.r().wm.get(id).filter(|w| w.hidden).map(|w| w.app_id.clone());
        let moves = self.lg.m().wm.reveal(id);
        desks_moved(self, before, &moves, true);
        if let Some(app) = hidden_app {
            after_app_change(self, &app);
        }
        self.lg.m().window_changed(id);
        // Asked for (the switcher, a Deskbar row, IPC): the keys go to it,
        // even from a layer surface clicked to ask, and even when it had
        // the focus already.
        self.az.layer_focus = None;
        self.focus_window(Some(id));
        self.az.window_outputs_dirty = true;
        self.az.queue_redraw_all();
    }

    fn close_window(&mut self, id: WinId) {
        if let Some(m) = self.az.windows.get(&id) {
            m.send_close();
        }
    }

    fn minimise(&mut self, id: WinId) {
        let r = self.lg.m().wm.minimise(id);
        after_visibility_change(self, id);
        self.apply_refocus(r);
    }

    fn unminimise(&mut self, id: WinId) {
        self.lg.m().wm.unminimise(id);
        after_visibility_change(self, id);
        self.activate_window(id);
    }

    fn hide_app(&mut self, app_id: &str) {
        let r = self.lg.m().wm.hide_app(app_id);
        after_app_change(self, app_id);
        self.apply_refocus(r);
    }

    fn hide_others(&mut self, app_id: &str) {
        let l = self.lg.m();
        let r = l.wm.hide_others(app_id);
        let ids: Vec<WinId> = l.wm.windows().map(|w| w.id).collect();
        for id in ids {
            l.window_changed(id);
        }
        self.az.window_outputs_dirty = true;
        self.az.queue_redraw_all();
        self.apply_refocus(r);
    }

    fn show_app(&mut self, app_id: &str) {
        let l = self.lg.m();
        l.wm.show_app(app_id);
        after_app_change(self, app_id);
        // Focus the app's most recent window.
        let l = self.lg.r();
        let next =
            l.wm.mru().iter().copied().find(|w| l.wm.get(*w).is_some_and(|w| w.app_id == app_id) && l.wm.is_shown(*w));
        if let Some(w) = next {
            self.focus_window(Some(w));
        }
    }

    /// Fill (the zoom box) on, off or toggled.
    fn set_fill(&mut self, id: WinId, on: Option<bool>) {
        let (usable, insets) = self.usable_for(id);
        let l = self.lg.m();
        let old = l.wm.get(id).map(|w| w.rect);
        if let Some(rect) = l.wm.set_fill(id, on, usable, insets) {
            after_placement(self, id, old, rect);
        }
    }

    fn set_split(&mut self, id: WinId, side: Side) {
        let (usable, insets) = self.usable_for(id);
        let l = self.lg.m();
        let old = l.wm.get(id).map(|w| w.rect);
        if let Some(rect) = l.wm.set_split(id, side, usable, insets) {
            after_placement(self, id, old, rect);
        }
    }

    fn set_fullscreen(&mut self, id: WinId, on: Option<bool>) {
        set_fullscreen_on(self, id, on, None, false);
    }

    /// Moves a window's content to a point (its group with it).
    fn move_window(&mut self, id: WinId, x: i32, y: i32) {
        let l = self.lg.m();
        let Some(w) = l.wm.get(id) else { return };
        let old = w.rect;
        let rect = Rect::new(x, y, old.w, old.h);
        if rect == old {
            return;
        }
        for m in l.wm.set_rect(id, rect) {
            if let Some(w) = l.wm.get_mut(m)
                && w.placement != Placement::Free
            {
                w.placement = Placement::Free;
                w.restore = None;
            }
            l.invalidate_resize(m);
            l.window_changed(m);
        }
        self.az.queue_redraw_rect(old);
        self.az.queue_redraw_rect(rect);
        self.az.window_outputs_dirty = true;
    }

    /// Sets a window's content rectangle (asking the client for the size).
    fn resize_window(&mut self, id: WinId, rect: Rect) {
        let Some(w) = self.lg.r().wm.get(id) else { return };
        let old = w.rect;
        // Within the sizes the client allows, as a resize by the edges is
        // (Tenki under 640pt wide stacks its words a letter to a line).
        let limits = crate::grabs::size_limits(self, id);
        let rect = Rect::new(
            rect.x,
            rect.y,
            rect.w.clamp(limits.min.0, limits.max.0),
            rect.h.clamp(limits.min.1, limits.max.1),
        );
        let members = self.lg.m().wm.set_rect(id, rect);
        for m in members {
            if let Some(w) = self.lg.m().wm.get_mut(m) {
                w.placement = Placement::Free;
                w.restore = None;
            }
            self.lg.m().invalidate_resize(m);
            self.request_size(m, rect.w, rect.h);
            self.configure(m);
            self.lg.m().window_changed(m);
        }
        self.az.queue_redraw_rect(old);
        self.az.queue_redraw_rect(rect);
        self.az.window_outputs_dirty = true;
    }

    fn set_float(&mut self, id: WinId, on: Option<bool>) {
        let members = {
            let l = self.lg.m();
            let members = l.wm.group_members(id);
            for &m in &members {
                if let Some(w) = l.wm.get_mut(m) {
                    w.float = on.unwrap_or(!w.float);
                }
                let d = l.data(m);
                d.late_prompt_until = None;
                d.late_prompt_may_focus = false;
                l.window_changed(m);
            }
            members
        };
        for m in members {
            self.configure(m);
        }
        self.redraw_window(id);
    }

    fn set_sticky(&mut self, id: WinId, on: Option<bool>) {
        let members = {
            let l = self.lg.m();
            let now = l.wm.get(id).is_some_and(|w| w.sticky);
            l.wm.set_sticky(id, on.unwrap_or(!now));
            let members = l.wm.group_members(id);
            for &m in &members {
                l.window_changed(m);
            }
            members
        };
        for m in members {
            self.configure(m);
        }
        self.az.window_outputs_dirty = true;
        self.az.queue_redraw_all();
    }

    /// Sends a window (its group, its dialogs) to a Desk; with `follow`,
    /// goes along.
    fn move_to_desk(&mut self, id: WinId, desk: DeskId, follow: bool) {
        let l = self.lg.m();
        let r = l.wm.move_to_desk(id, desk);
        let members = l.wm.group_members(id);
        for m in &members {
            l.window_changed(*m);
        }
        // Onto a parked Desk, or off one: suspended or not.
        for m in members {
            self.configure(m);
        }
        self.az.window_outputs_dirty = true;
        self.az.queue_redraw_all();
        if follow {
            // Along to its display, if one shows it.
            let before = self.lg.r().wm.current_desk();
            if let Some((_, moves)) = self.lg.m().wm.visit_desk(desk) {
                desks_moved(self, before, &moves, true);
            }
            self.focus_window(Some(id));
        } else {
            self.apply_refocus(r);
        }
        self.emit_desks();
    }

    fn switch_desk(&mut self, desk: DeskId) {
        self.show_desk(None, desk);
    }

    /// Shows a Desk on a display, sliding over the motion time. A parked
    /// Desk wakes as it's arrived at.
    fn show_desk(&mut self, output: Option<&str>, desk: DeskId) {
        let before = self.lg.r().wm.current_desk();
        let Some((r, moves)) = self.lg.m().wm.show_desk(output, desk) else { return };
        desks_moved(self, before, &moves, true);
        self.apply_refocus(r);
    }

    fn focus_screen(&mut self, output: &str) {
        let before = self.lg.r().wm.current_desk();
        let Some(r) = self.lg.m().wm.focus_screen(output) else { return };
        desks_moved(self, before, &[], false);
        self.apply_refocus(r);
    }

    fn set_desk_parked(&mut self, desk: DeskId, park: bool) -> bool {
        if !self.lg.m().wm.set_parked(desk, park.then(now_secs)) {
            return false;
        }
        for id in self.lg.r().wm.desk_windows(desk) {
            self.configure(id);
        }
        true
    }

    fn remove_desk(&mut self, desk: DeskId) -> bool {
        let l = self.lg.m();
        let before = l.wm.current_desk();
        let shown = l.wm.is_visible(desk);
        let Some(r) = l.wm.remove_desk(desk) else { return false };
        let changed = shown || l.wm.current_desk() != before;
        let ids: Vec<WinId> = l.wm.windows().map(|w| w.id).collect();
        for id in ids {
            l.window_changed(id);
        }
        if changed {
            self.az.window_outputs_dirty = true;
            self.az.queue_redraw_all();
        }
        self.apply_refocus(r);
        if self.lg.r().wm.current_desk() != before {
            current_desk_changed(self);
        } else {
            self.emit_desks();
        }
        crate::config::save_desks(self);
        true
    }

    fn emit_desks(&mut self) {
        let desks = desk_infos(self.lg.r());
        self.az.ipc.emit(&Event::DesksChanged { desks });
    }

    /// Stacks `b` into `a`'s group, sliding its tab into place.
    fn stack(&mut self, a: WinId, b: WinId) -> bool {
        self.stack_at(a, b, None)
    }

    fn stack_at(&mut self, a: WinId, b: WinId, at: Option<usize>) -> bool {
        let l = self.lg.m();
        let before: Vec<(WinId, Rect)> =
            l.wm.group_members(b)
                .iter()
                .filter_map(|m| l.decor_tab_rect(&mut self.az.labels, *m).map(|r| (*m, r)))
                .collect();
        let old_b = l.wm.get(b).map(|w| w.rect);
        let Some(changed) = l.wm.stack_at(a, b, at) else { return false };
        let rect = l.wm.get(a).map(|w| w.rect).unwrap_or_default();
        for m in &changed {
            self.lg.m().invalidate_resize(*m);
            self.request_size(*m, rect.w, rect.h);
            self.configure(*m);
        }
        let l = self.lg.m();
        for m in l.wm.group_members(a) {
            l.window_changed(m);
        }
        // Tabs slide from where they were.
        let ms = self.az.motion_ms();
        let l = self.lg.m();
        for (m, r0) in before {
            if let Some(r1) = l.decor_tab_rect(&mut self.az.labels, m) {
                l.anims.start_tab(m, (r0.x - r1.x) as f64, (r0.y - r1.y) as f64, ms);
            }
        }
        if let Some(o) = old_b {
            self.az.queue_redraw_rect(o);
        }
        self.az.queue_redraw_rect(rect);
        self.az.window_outputs_dirty = true;
        self.focus_window(Some(b));
        true
    }

    /// Takes a window out of its group, a tab's height down and right (or
    /// at `to`).
    fn unstack(&mut self, id: WinId, to: Option<(i32, i32)>) -> bool {
        let l = self.lg.m();
        let Some(w) = l.wm.get(id) else { return false };
        let rect = w.rect;
        // Asked before it leaves: one tab leaving two ends the group, and the
        // window left alone has changed too.
        let group = l.wm.group_members(id);
        if !l.wm.unstack(id) {
            return false;
        }
        let (x, y) = to.unwrap_or((rect.x + crate::decor::TAB_H + 8, rect.y + crate::decor::TAB_H + 8));
        if let Some(w) = l.wm.get_mut(id) {
            w.rect = Rect::new(x, y, rect.w, rect.h);
            w.tab_offset = 0;
            w.home = None;
        }
        l.invalidate_resize(id);
        for m in group {
            l.window_changed(m);
        }
        self.az.queue_redraw_rect(rect);
        self.redraw_window(id);
        self.az.window_outputs_dirty = true;
        self.focus_window(Some(id));
        true
    }

    fn move_tab(&mut self, id: WinId, forward: bool) -> bool {
        let l = self.lg.m();
        let before: Vec<(WinId, Rect)> =
            l.wm.group_members(id)
                .iter()
                .filter_map(|m| l.decor_tab_rect(&mut self.az.labels, *m).map(|r| (*m, r)))
                .collect();
        if !l.wm.move_tab(id, forward) {
            return false;
        }
        for m in l.wm.group_members(id) {
            l.window_changed(m);
        }
        let ms = self.az.motion_ms();
        let l = self.lg.m();
        for (m, r0) in before {
            if let Some(r1) = l.decor_tab_rect(&mut self.az.labels, m) {
                let (dx, dy) = l.anims.tab_offset(m);
                l.anims.start_tab(m, (r0.x - r1.x) as f64 + dx, (r0.y - r1.y) as f64 + dy, ms);
            }
        }
        self.redraw_window(id);
        true
    }

    /// Shows one member of a group (clicking its tab).
    fn show_group_member(&mut self, id: WinId) {
        let l = self.lg.m();
        l.wm.set_group_active(id);
        for m in l.wm.group_members(id) {
            l.window_changed(m);
        }
        self.az.window_outputs_dirty = true;
        self.focus_window(Some(id));
        self.redraw_window(id);
    }

    /// Sends a window (its group) to the back.
    fn lower_window(&mut self, id: WinId) {
        let r = self.lg.m().wm.lower(id);
        self.redraw_window(id);
        self.az.window_outputs_dirty = true;
        self.apply_refocus(r);
    }

    /// Stacks the focused window with the one behind it (⌃❖S).
    fn stack_with_behind(&mut self, id: WinId) {
        if let Some(behind) = self.lg.r().wm.window_behind(id) {
            self.stack(behind, id);
        }
    }

    /// Runs a program with the session's environment, in a folder.
    fn spawn(&mut self, argv: &[String], cwd: Option<std::path::PathBuf>) -> Result<u32, String> {
        aizome_comp_core::session::spawn(&self.az, argv, cwd)
    }

    /// The current Desk's folder, expanded.
    fn desk_folder(&self) -> Option<std::path::PathBuf> {
        let l = self.lg.r();
        let d = l.wm.desk(l.wm.current_desk())?;
        let f = d.folder.as_ref()?;
        let p = aizome_comp_core::aizome_config::expand_home(f);
        p.is_dir().then_some(p)
    }

    fn redraw_window(&mut self, id: WinId) {
        if let Some(r) = self.lg.r().wm.get(id).map(|w| w.rect) {
            self.az.queue_redraw_rect(r);
        }
    }

    fn usable_for(&self, id: WinId) -> (Rect, crate::wm::Insets) {
        let l = self.lg.r();
        let rect = l.wm.get(id).map(|w| w.rect).unwrap_or_default();
        // Filling and splitting leave the Deskbar clear, on the window's
        // display.
        let usable = window_output(self, id).map(|o| window_area(&self.az, &o)).unwrap_or(rect);
        (usable, l.insets_for(id))
    }

    fn request_size(&mut self, id: WinId, w: i32, h: i32) {
        if self.az.windows.contains_key(&id) {
            self.lg.m().data(id).requested_size = Some((w, h));
        }
    }

    /// Sends a window its state: size, activated, fill/split/full screen,
    /// decoration mode and bounds.
    fn configure(&mut self, id: WinId) {
        let _ = configure_serial(self, id);
    }

    fn window_info(&self, id: WinId) -> Option<WindowInfo> {
        let l = self.lg.r();
        let w = l.wm.get(id)?;
        let group = l.wm.group_of(id);
        let output = self.az.output_for_rect(w.rect).map(|o| o.name());
        Some(WindowInfo {
            id,
            app_id: w.app_id.clone(),
            title: w.title.clone(),
            pid: w.pid,
            desk: if w.sticky { None } else { l.wm.desk_index(w.desk) },
            sticky: w.sticky,
            group: group.map(|g| g.id),
            group_members: group.map(|g| g.members.clone()).unwrap_or_default(),
            group_active: l.wm.is_group_active(id),
            focused: l.wm.focused() == Some(id),
            minimised: w.minimised,
            hidden: w.hidden,
            urgent: w.urgent,
            fullscreen: w.fullscreen(),
            fill: w.fill(),
            float: w.float,
            geometry: IpcRect::new(w.rect.x, w.rect.y, w.rect.w, w.rect.h),
            output,
            client_side_decorations: !w.ssd,
            kit_app: crate::cmdkey::is_kit_app(&w.app_id, w.pid, &self.az.ipc),
            parent: w.parent,
        })
    }
}

fn after_app_change(st: &mut State, app_id: &str) {
    let l = st.lg.m();
    let ids: Vec<WinId> = l.wm.windows().filter(|w| w.app_id == app_id).map(|w| w.id).collect();
    for id in ids {
        l.window_changed(id);
    }
    st.az.window_outputs_dirty = true;
    st.az.queue_redraw_all();
}

fn after_visibility_change(st: &mut State, id: WinId) {
    st.lg.m().window_changed(id);
    st.az.window_outputs_dirty = true;
    st.redraw_window(id);
}

/// Sends a window its state (size, activated, fill/split/full screen,
/// decoration mode and bounds) and returns the configure serial if one was
/// sent to the client.
pub(crate) fn configure_serial(st: &mut State, id: WinId) -> Option<Serial> {
    let l = st.lg.m();
    let w = l.wm.get(id)?;
    let m = st.az.windows.get(&id)?;
    let focused = l.wm.focused() == Some(id);
    let parked = l.wm.is_parked_window(id);
    let placement = w.placement;
    let float = w.float;
    let sticky = w.sticky;
    let ssd = w.ssd;
    let rect = w.rect;
    let requested = l.wins.get(&id).and_then(|d| d.requested_size);
    let size = requested.or_else(|| (placement != Placement::Free).then_some((rect.w, rect.h)));
    let bounds = st.az.output_for_rect(rect).map(|o| window_area(&st.az, &o));
    let insets = l.insets_for(id);
    let hidden = parked || w.minimised || w.hidden;
    if let Some(toplevel) = m.toplevel().cloned() {
        toplevel.with_pending_state(|s| {
            use xdg_toplevel::State as S;
            let set = |s: &mut smithay::wayland::shell::xdg::ToplevelState, st: S, on: bool| {
                if on {
                    s.states.set(st);
                } else {
                    s.states.unset(st);
                }
            };
            set(s, S::Activated, focused);
            // A parked Desk's windows: clients stop drawing until it wakes
            // (smithay leaves it out for clients older than xdg-shell 6).
            set(s, S::Suspended, parked);
            set(s, S::Maximized, placement == Placement::Fill);
            set(s, S::Fullscreen, placement == Placement::Fullscreen);
            let left = placement == Placement::SplitLeft;
            let right = placement == Placement::SplitRight;
            set(s, S::TiledLeft, left || placement == Placement::Fill);
            set(s, S::TiledRight, right || placement == Placement::Fill);
            set(s, S::TiledTop, left || right || placement == Placement::Fill);
            set(s, S::TiledBottom, left || right || placement == Placement::Fill);
            if let Some((w, h)) = size {
                s.size = Some((w, h).into());
            }
            if let Some(b) = bounds {
                let b = b.inset(insets);
                s.bounds = Some((b.w, b.h).into());
            }
            s.decoration_mode = Some(if ssd { DecorationMode::ServerSide } else { DecorationMode::ClientSide });
        });
        if toplevel.is_initial_configure_sent() { toplevel.send_pending_configure() } else { None }
    } else if let Some(x11) = m.x11().cloned() {
        let _ = x11.set_activated(focused);
        let _ = x11.set_maximized(placement == Placement::Fill);
        let _ = x11.set_fullscreen(placement == Placement::Fullscreen);
        let _ = x11.set_above(float);
        let _ = x11.set_sticky(sticky);
        let _ = x11.set_hidden(hidden);
        let target = match size {
            Some((sw, sh)) => Rect::new(rect.x, rect.y, sw, sh),
            None => rect,
        };
        aizome_comp_core::xwayland::sync_x11_geometry(&x11, target);
        None
    } else {
        None
    }
}

/// Computes the committed content rectangle for a client commit of `size`,
/// keeping anchored opposite edges put during interactive resizes and keeping
/// placed windows (and tiled-origin constrained resizes) inside their display
/// work area whenever the client's size fits.
pub(crate) fn committed_rect(
    old: Rect,
    size: (i32, i32),
    anchor: Option<crate::ResizeAnchor>,
    placement: Placement,
    area: Rect,
    insets: crate::wm::Insets,
) -> Rect {
    let mut r = Rect::new(old.x, old.y, size.0, size.1);
    if let Some(a) = anchor {
        // Apply an anchor while at least one horizontal and one vertical edge
        // still aligns with `a.start`, rejecting external moves while allowing
        // an overlapping earlier grab to have moved the opposite edge.
        let valid_x = old.right() == a.start.right() || old.x == a.start.x;
        let valid_y = old.bottom() == a.start.bottom() || old.y == a.start.y;
        if valid_x && valid_y {
            r.x = if a.left { a.start.right() - size.0 } else { a.start.x };
            r.y = if a.top { a.start.bottom() - size.1 } else { a.start.y };
            if let Some(b) = a.bounds {
                // If a client raises its min_size during a constrained resize
                // so the window would overhang `b`, slide it back inside `b`
                // while it still fits; if larger than the entire work area,
                // start at `b`'s leading edge.
                if size.0 <= b.w {
                    r.x = r.x.clamp(b.x, b.right() - size.0);
                } else {
                    r.x = b.x;
                }
                if size.1 <= b.h {
                    r.y = r.y.clamp(b.y, b.bottom() - size.1);
                } else {
                    r.y = b.y;
                }
            }
        }
    } else if !matches!(placement, Placement::Free | Placement::Fullscreen) {
        if placement == Placement::SplitRight {
            r.x = old.right() - size.0;
        }
        r = crate::wm::clamp_into(r, area, insets);
    }
    r
}

fn after_placement(st: &mut State, id: WinId, old: Option<Rect>, mut rect: Rect) {
    if st.lg.r().wm.get(id).is_some_and(|w| w.placement == Placement::Free) {
        // A saved free rectangle can outlive an output or Deskbar change.
        let (area, insets) = st.usable_for(id);
        let fitted = crate::wm::fit_into(rect, area, insets);
        if fitted != rect {
            st.lg.m().wm.fit_rect(id, fitted);
            rect = fitted;
        }
    }
    let is_placed =
        st.lg.r().wm.get(id).is_some_and(|w| !matches!(w.placement, Placement::Free | Placement::Fullscreen));
    let members = st.lg.r().wm.group_members(id);
    for m in &members {
        st.lg.m().invalidate_resize(*m);
        st.lg.m().data(*m).placed_target = is_placed.then_some(rect);
        st.request_size(*m, rect.w, rect.h);
        st.configure(*m);
        st.lg.m().window_changed(*m);
    }
    if let Some(o) = old {
        st.az.queue_redraw_rect(o);
    }
    st.az.queue_redraw_rect(rect);
    st.az.window_outputs_dirty = true;
}

/// Displays changed Desks, or the focus went to another display: the
/// Desks arriving slide in (when `slide`), those no display shows now say
/// when they were left, and the shell hears.
fn desks_moved(st: &mut State, before: DeskId, moves: &[DeskMove], slide: bool) {
    let ms = if slide { st.az.motion_ms() } else { 0 };
    let now = now_secs();
    let l = st.lg.m();
    for mv in moves {
        let Some(from) = mv.from else { continue };
        if !l.wm.is_visible(from) {
            l.wm.mark_left(from, now);
        }
        let fi = l.wm.desk_index(from).unwrap_or(0);
        let ti = l.wm.desk_index(mv.to).unwrap_or(0);
        let dir = if ti >= fi { 1.0 } else { -1.0 };
        l.anims.start_desk(&mv.output, from, mv.to, dir, ms);
    }
    if moves.is_empty() && l.wm.current_desk() == before {
        return;
    }
    let ids: Vec<WinId> = l.wm.windows().map(|w| w.id).collect();
    for id in ids {
        l.window_changed(id);
    }
    // A Desk arriving fits its display as it is now (its bar, the
    // Deskbar), as one there all along does.
    for mv in moves {
        if let Some(o) = st.az.output_by_name(&mv.output) {
            refit_placed_windows(st, &o);
        }
    }
    st.az.window_outputs_dirty = true;
    st.az.queue_redraw_all();
    current_desk_changed(st);
}

/// The shell hears which Desk is current, and where every Desk shows.
pub fn current_desk_changed(st: &mut State) {
    let l = st.lg.r();
    let current = l.wm.current_desk();
    let ev = l.wm.desk(current).map(|d| Event::DeskChanged {
        index: l.wm.desk_index(current).unwrap_or(0),
        id: d.id,
        name: d.name.clone(),
    });
    if let Some(ev) = ev {
        st.az.ipc.emit(&ev);
    }
    st.emit_desks();
}

/// The output a window shows on: its Desk's display's (or, before the
/// model knows displays, the one under most of it).
pub fn window_output(st: &State, id: WinId) -> Option<Output> {
    let l = st.lg.r();
    l.wm.screen_of(id)
        .and_then(|s| st.az.output_by_name(&s.output))
        .or_else(|| l.wm.get(id).and_then(|w| st.az.output_for_rect(w.rect)))
}

/// The output showing a Desk, else (before the model knows displays) the
/// one under the pointer.
pub fn desk_output(st: &State, desk: DeskId) -> Option<Output> {
    st.lg.r().wm.screen_showing(desk).and_then(|s| st.az.output_by_name(&s.output)).or_else(|| st.az.active_output())
}

/// The model takes in the outputs as they are (see
/// [`crate::wm::Model::sync_screens`]): after outputs come, go or change,
/// and when exclusive zones or the Deskbar move. While a new shell takes
/// over from the old, outputs the model knows keep the areas they had, so
/// windows don't move for the bars changing hands.
pub fn sync_screens(st: &mut State) {
    let hold = st.shell_restart_holds_layout();
    let l = st.lg.r();
    let geoms: Vec<ScreenGeom> = st
        .az
        .outputs
        .iter()
        .map(|o| {
            let known = l.wm.screens().iter().find(|s| s.output == o.name()).filter(|_| hold);
            ScreenGeom {
                output: o.name(),
                rect: st.az.output_rect(o),
                usable: known.map_or_else(|| st.az.usable_area(o), |s| s.usable),
                area: known.map_or_else(|| window_area(&st.az, o), |s| s.area),
            }
        })
        .collect();
    let primary = st.az.primary_output().map(|o| o.name());
    let same = l.wm.screens().len() == geoms.len()
        && l.wm
            .screens()
            .iter()
            .zip(&geoms)
            .all(|(s, g)| s.output == g.output && s.rect == g.rect && s.usable == g.usable && s.area == g.area);
    if same {
        return;
    }
    let removed = l.wm.screens().iter().any(|s| !geoms.iter().any(|g| g.output == s.output));
    let before = l.wm.current_desk();
    let moves = st.lg.m().wm.sync_screens(&geoms, primary.as_deref());
    desks_moved(st, before, &moves, false);
    if removed && moves.is_empty() && st.lg.r().wm.current_desk() == before {
        // Losing an unfocused display moves no remaining Desk and leaves
        // focus alone, but its Desk is no longer visible. The shell still
        // needs that change to clear its "shown elsewhere" underline.
        st.emit_desks();
    }
    apply_relaid(st);
}

/// Windows the model moved or resized to fit a display (a Desk came from
/// another one, a parked Desk woke) hear their new state.
pub fn apply_relaid(st: &mut State) {
    let targets: Vec<(WinId, Rect, Placement)> = {
        let l = st.lg.m();
        let ids = l.wm.take_relaid();
        ids.into_iter().filter_map(|id| l.wm.get(id).map(|w| (id, w.rect, w.placement))).collect()
    };
    for (id, rect, placement) in targets {
        let had_request = st.lg.r().wins.get(&id).and_then(|d| d.requested_size).is_some();
        let active_in_group = st.lg.r().wm.is_group_active(id);
        st.lg.m().invalidate_resize(id);
        let is_placed = !matches!(placement, Placement::Free | Placement::Fullscreen);
        st.lg.m().data(id).placed_target = is_placed.then_some(rect);
        let drawn = st.az.windows.get(&id).map(|m| m.window.geometry().size);
        if is_placed
            && active_in_group
            && let Some(s) = drawn
            && (s.w > rect.w || s.h > rect.h)
        {
            let (area, insets) = st.usable_for(id);
            let immediate = committed_rect(rect, (s.w, s.h), None, placement, area, insets);
            st.lg.m().wm.fit_rect(id, immediate);
        }
        if had_request || drawn.is_some_and(|s| (s.w, s.h) != (rect.w, rect.h)) {
            st.request_size(id, rect.w, rect.h);
        }
        st.configure(id);
        st.lg.m().window_changed(id);
        st.az.window_outputs_dirty = true;
    }
}

/// A window moved (dragged, or over IPC) mostly onto another display joins
/// its Desk there.
pub fn adopt_screen(st: &mut State, id: WinId) {
    let before = st.lg.r().wm.current_desk();
    if !st.lg.m().wm.adopt_into_screen(id) {
        return;
    }
    let family = st.lg.r().wm.family(id);
    for m in family {
        st.lg.m().invalidate_resize(m);
        st.lg.m().window_changed(m);
        st.configure(m);
    }
    if st.lg.r().wm.current_desk() != before {
        current_desk_changed(st);
    } else {
        st.emit_desks();
    }
}

impl Logic {
    /// The decoration insets for a window: frame and tab outside its
    /// content.
    pub fn insets_for(&self, id: WinId) -> crate::wm::Insets {
        match self.wm.get(id) {
            Some(w) if w.fullscreen() => crate::wm::Insets::default(),
            Some(w) => crate::decor::insets(w.ssd),
            None => crate::decor::insets(true),
        }
    }

    /// Where a window's (first) tab is now, for slides.
    pub fn decor_tab_rect(&self, labels: &mut aizome_comp_core::text::Labels, id: WinId) -> Option<Rect> {
        let l = self.decor_layout(labels, id)?;
        l.tabs.iter().find(|t| t.win == id).map(|t| t.rect)
    }
}

/// Sends change events for windows marked dirty.
pub fn flush_ipc_events(st: &mut State) {
    let changed = st.az.ipc.take_native_command_keys_changed();
    if !changed.is_empty() {
        let l = st.lg.m();
        l.dirty_windows
            .extend(l.wm.windows().filter(|w| w.pid.is_some_and(|pid| changed.contains(&pid))).map(|w| w.id));
    }
    let dirty: Vec<WinId> = st.lg.m().dirty_windows.drain().collect();
    for id in dirty {
        if let Some(info) = st.window_info(id) {
            st.az.ipc.emit(&Event::WindowChanged { window: info });
        }
    }
}

/// Seconds since the epoch.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn desk_infos(l: &Logic) -> Vec<DeskInfo> {
    l.wm.desks()
        .iter()
        .enumerate()
        .map(|(i, d)| DeskInfo {
            index: i as u32 + 1,
            id: d.id,
            name: d.name.clone(),
            folder: d.folder.clone(),
            windows: l.wm.desk_window_count(d.id) as u32,
            current: d.id == l.wm.current_desk(),
            output: l.wm.screen_showing(d.id).map(|s| s.output.clone()),
        })
        .collect()
}

/// Brings windows that show but ended up off every output back onto their
/// display (a sticky window onto the main one). Windows of Desks no
/// display shows keep their places, for when one does again.
pub fn rescue_windows(st: &mut State) {
    let Some(primary) = st.az.primary_output() else { return };
    let rects: Vec<Rect> = st.az.outputs.iter().map(|o| st.az.output_rect(o)).collect();
    let l = st.lg.m();
    let ids: Vec<WinId> =
        l.wm.windows().filter(|w| l.wm.is_group_active(w.id) && l.wm.is_shown(w.id)).map(|w| w.id).collect();
    for id in ids {
        let l = st.lg.r();
        let Some(w) = l.wm.get(id) else { continue };
        let on_any = rects.iter().any(|r| r.intersects(w.rect));
        if !on_any {
            let output = l.wm.screen_of(id).and_then(|s| st.az.output_by_name(&s.output)).unwrap_or(primary.clone());
            let usable = window_area(&st.az, &output);
            let insets = l.insets_for(id);
            let old = w.rect;
            let r = crate::wm::fit_into(old, usable, insets);
            st.lg.m().wm.set_rect(id, r);
            after_placement(st, id, Some(old), r);
        }
    }
}

/// When a window first maps: where it goes, on its Desk's display (a new
/// window's Desk is the current one), or a dialog on its parent's (a
/// sticky parent's Desk can be on another display, or none).
pub fn place_new_window(st: &mut State, id: WinId, size: (i32, i32), parent: Option<WinId>) {
    let l = st.lg.r();
    let Some(desk) = l.wm.get(id).map(|w| w.desk) else { return };
    let output = match parent.filter(|p| l.wm.contains(*p)) {
        Some(p) => window_output(st, p),
        None => desk_output(st, desk),
    };
    let Some(output) = output else { return };
    let usable = window_area(&st.az, &output);
    let frame = st.az.usable_area(&output);
    let insets = l.insets_for(id);
    let app_id = l.wm.get(id).map(|w| w.app_id.clone()).unwrap_or_default();
    // Where the app was last, on this display; from another display, at the
    // same place on this one in proportion. (A dialog and a utility window
    // are placed as new.)
    let shares = l.wm.get(id).is_some_and(|w| w.shares_app_place());
    let remembered = (shares && st.az.settings.windows.remember_geometry)
        .then(|| l.remembered.get(&app_id))
        .flatten()
        .and_then(|r| {
            if frame.intersects(r) {
                return Some(r);
            }
            let other = st.az.outputs.iter().map(|o| st.az.usable_area(o)).find(|u| u.intersects(r))?;
            Some(crate::wm::scale_frame(r, other, frame, insets))
        })
        .filter(|r| !l.wm.windows().any(|w| w.id != id && l.wm.is_shown(w.id) && w.rect.x == r.x && w.rect.y == r.y));
    let rect = match remembered {
        Some(r) => crate::wm::fit_into(Rect::new(r.x, r.y, size.0, size.1), usable, insets),
        None => l.wm.place(size, usable, &[], insets, parent),
    };
    let l = st.lg.m();
    l.wm.set_rect(id, rect);
    l.wm.set_frame(id, frame);
    if (rect.w, rect.h) != size {
        st.request_size(id, rect.w, rect.h);
    }
    info!(id, app_id, ?rect, output = output.name(), "placed");
}

// ---- windows coming and going ------------------------------------------------------

/// Focuses `id` on behalf of an automatic compositor transition (new map or
/// client-requested fullscreen) without counting as an explicit user focus
/// override.
fn auto_focus_window(st: &mut State, id: WinId) {
    let prev = st.lg.r().auto_focusing;
    st.lg.m().auto_focusing = true;
    st.focus_window(Some(id));
    st.lg.m().auto_focusing = prev;
}

/// Fullscreen can target a client's requested display without changing the
/// free geometry that will be restored on exit. Client-initiated fullscreen
/// requests must not steal focus from an active floating auth prompt, whereas
/// explicit user/IPC fullscreen requests keep their normal focus behavior.
fn set_fullscreen_on(st: &mut State, id: WinId, on: Option<bool>, output: Option<Output>, client_initiated: bool) {
    let Some(w) = st.lg.r().wm.get(id) else { return };
    let rect = w.rect;
    let out = output
        .filter(|o| st.az.outputs.contains(o))
        .or_else(|| st.az.output_for_rect(rect))
        .map(|o| st.az.output_rect(&o))
        .unwrap_or(rect);
    if let Some(new) = st.lg.m().wm.set_fullscreen(id, on, out) {
        after_placement(st, id, Some(rect), new);
        if st.lg.r().wm.get(id).is_some_and(|w| w.fullscreen()) {
            if !client_initiated {
                st.focus_window(Some(id));
            } else if st.lg.r().wm.should_auto_focus(id) {
                auto_focus_window(st, id);
            }
        }
    }
}

/// A toplevel's first configure: the usable area as bounds, and for one
/// of its app's ordinary windows the size the app last had.
pub fn first_configure(st: &mut State, toplevel: &ToplevelSurface) {
    // The core already agreed on the full output size for a request made
    // before mapping. Remembered normal-window bounds must not replace it.
    if toplevel.with_pending_state(|s| s.states.contains(xdg_toplevel::State::Fullscreen)) {
        return;
    }
    let (app_id, _) = aizome_comp_core::shell::toplevel_ids(toplevel);
    let parent = toplevel.parent().and_then(|p| st.az.window_for_surface(&p));
    // The display it will open on: its parent's, or the focused one.
    let out = match parent.filter(|p| st.lg.r().wm.contains(*p)) {
        Some(p) => window_output(st, p),
        None => desk_output(st, st.lg.r().wm.current_desk()),
    };
    let usable = out.as_ref().map(|o| window_area(&st.az, o));
    // The client says what the window is (its tag) before this commit.
    let role = Role::from_tag(aizome_comp_core::protocols::toplevel_tag::tag(toplevel).as_deref());
    let remembered = (crate::wm::shares_app_place(parent, role, &app_id) && st.az.settings.windows.remember_geometry)
        .then(|| st.lg.r().remembered.get(&app_id))
        .flatten();
    toplevel.with_pending_state(|s| {
        let i = crate::decor::insets(s.decoration_mode != Some(DecorationMode::ClientSide));
        if let Some(u) = usable {
            let bounds = u.inset(i);
            s.bounds = Some((bounds.w, bounds.h).into());
        }
        if let Some(r) = remembered {
            let r = usable.map(|u| crate::wm::fit_into(r, u, i)).unwrap_or(r);
            s.size = Some((r.w, r.h).into());
        } else if role == Role::Utility || crate::wm::is_auth_prompt_app_id(&app_id) {
            // A utility window or auth prompt chooses its size. A toplevel
            // shown before (unmapped, and mapping again) still holds the size
            // of its last configure, which would be sent again.
            s.size = None;
        }
    });
}

/// A toplevel drew its first frame: it joins the desktop.
pub fn window_mapped(st: &mut State, id: WinId, info: &MapInfo) {
    let initial_x11_size = st.az.windows.get(&id).and_then(|m| {
        m.x11().map(|_| {
            let s = m.window.geometry().size;
            (s.w, s.h)
        })
    });
    let l = st.lg.m();
    l.wm.insert_as(id, &info.app_id, &info.title, info.pid, Rect::new(0, 0, info.size.0, info.size.1), info.parent);
    if let Some(w) = l.wm.get_mut(id) {
        w.ssd = info.ssd;
        w.role = Role::from_tag(info.tag.as_deref());
    }
    l.wins.insert(
        id,
        crate::WinData {
            late_prompt_until: info
                .app_id
                .is_empty()
                .then(|| std::time::Instant::now() + std::time::Duration::from_secs(1)),
            late_prompt_may_focus: info.app_id.is_empty(),
            ..Default::default()
        },
    );
    place_new_window(st, id, info.size, info.parent);

    if info.sticky {
        st.lg.m().wm.set_sticky(id, true);
    }
    // Apply pre-map fullscreen/maximized before `tab_host` so it sees `w.fullscreen()`.
    if info.fullscreen {
        set_fullscreen_on(st, id, Some(true), info.fullscreen_output.clone(), true);
    } else if info.maximized {
        st.set_fill(id, Some(true));
    }
    // A new window of the focused app joins its group, when asked for: an
    // ordinary, non-full-screen window on an ordinary, non-full-screen one
    // (see `Model::tab_host`). Never auto-tab when focus protection refuses
    // automatic focus transfer (e.g. while an auth-prompt family has focus).
    if st.az.settings.windows.stack_new_windows_of_same_app
        && st.lg.r().wm.should_auto_focus(id)
        && let Some(host) = st.lg.r().wm.tab_host(id)
    {
        let prev = st.lg.r().auto_focusing;
        st.lg.m().auto_focusing = true;
        st.stack(host, id);
        st.lg.m().auto_focusing = prev;
    }
    if let Some(initial) = initial_x11_size
        && let Some(rect) = st.lg.r().wm.get(id).map(|w| w.rect)
        && initial != (rect.w, rect.h)
    {
        st.request_size(id, rect.w, rect.h);
    }
    st.az.window_outputs_dirty = true;
    let accepts_focus = st.az.windows.get(&id).is_none_or(|m| m.accepts_focus());
    if accepts_focus && st.lg.r().wm.should_auto_focus(id) {
        auto_focus_window(st, id);
    }
    st.configure(id);
    if let Some(info) = st.window_info(id) {
        st.az.ipc.emit(&Event::WindowOpened { window: info });
    }
    st.emit_desks();
    st.redraw_window(id);
}

/// A mapped window committed: decoration mode and size changes.
pub fn window_committed(st: &mut State, id: WinId, is_root: bool) {
    if !is_root {
        st.redraw_window(id);
        return;
    }
    let Some(m) = st.az.windows.get(&id) else { return };
    let window = m.window.clone();
    let ssd = m.is_ssd();
    let toplevel = m.toplevel().cloned();
    // Decoration mode changes.
    let l = st.lg.m();
    if l.wm.get(id).is_some_and(|w| w.ssd != ssd) {
        let old = l.wm.get(id).map(|w| w.rect).unwrap();
        if let Some(w) = l.wm.get_mut(id) {
            w.ssd = ssd;
        }
        l.window_changed(id);
        st.az.queue_redraw_rect(old);
    }
    // Size changes: keep the anchored edges put while resizing from the
    // left or top; only the group's showing member sets its size.
    let geo = window.geometry();
    let l = st.lg.m();
    let Some(w) = l.wm.get(id) else { return };
    let old = w.rect;
    let placement = w.placement;
    let size = (geo.size.w.max(1), geo.size.h.max(1));
    let requested = l.wins.get(&id).and_then(|d| d.requested_size);
    let (settled, anchor) = if let Some(toplevel) = toplevel {
        let committed_size = toplevel.with_committed_state(|s| s.and_then(|s| s.size));
        let has_anchors = l.wins.get(&id).is_some_and(|d| !d.resize_anchors.is_empty());
        let (current_serial, pending_empty_and_synced) = with_states(toplevel.wl_surface(), |states| {
            let data = states.data_map.get::<XdgToplevelSurfaceData>().unwrap().lock().unwrap();
            let committed_serial = states
                .cached_state
                .get::<ToplevelCachedState>()
                .current()
                .last_acked
                .as_ref()
                .map(|c| c.serial);
            let latest_acked_serial = data.last_acked.as_ref().map(|c| c.serial);
            let synced = data.pending_configures().is_empty() && committed_serial == latest_acked_serial;
            (committed_serial.map(u32::from), synced)
        });
        let latest_committed = (requested.is_none() && !has_anchors) || pending_empty_and_synced;
        let settled = latest_committed && requested.is_none_or(|wanted| committed_size.map(|s| (s.w, s.h)) == Some(wanted));
        let anchor = l.anchor_for_serial(id, current_serial, settled);
        (settled, anchor)
    } else {
        // X11 windows have no configure-ack serial on wl_surface commit:
        // 1) Ignore bufferless commits where `X11Surface::bbox()` falls back to
        //    `last_configure.size`, so we never prematurely clear `requested_size`
        //    before Xwayland commits a real buffer of that size.
        // 2) Use synthetic serial 0 for interactive resize anchors and ignore
        //    in-flight pre-configure buffers when no resize anchor is active so
        //    windows don't snap back on map-time min_size clamping, Fill,
        //    Fullscreen, or Resize.
        let has_buffer = window.x11_surface().and_then(|x| x.wl_surface()).is_some_and(|s| {
            with_states(&s, |states| {
                states
                    .data_map
                    .get::<smithay::backend::renderer::utils::RendererSurfaceStateUserData>()
                    .and_then(|d| d.lock().unwrap().surface_size())
                    .is_some()
            })
        });
        if !has_buffer {
            st.redraw_window(id);
            return;
        }
        let settled = requested.is_none_or(|wanted| {
            st.az.windows.get(&id).is_some_and(|m| m.x11_size_matches_request(size, wanted))
        });
        let anchor = l.anchor_for_serial(id, Some(0), settled);
        (settled, anchor)
    };
    if !settled && anchor.is_none() {
        // The client is still drawing an older configure. In particular,
        // do not copy that obsolete size to every member of a tab group.
        // Check serials too: a grow/shrink/grow can request the same size
        // twice, so matching dimensions alone cannot identify the response.
        // Once it commits the latest configure, accept its actual size
        // even if its own constraints kept it from matching our request.
        st.redraw_window(id);
        return;
    }
    if settled && requested.is_some() {
        l.data(id).requested_size = None;
    }
    let active_in_group = l.wm.is_group_active(id);
    let sync_pending = l.wins.get(&id).is_some_and(|d| d.group_sync_pending);
    if active_in_group {
        let (area, insets) = st.usable_for(id);
        let r = committed_rect(old, size, anchor, placement, area, insets);
        if r != old {
            // The client's own size, as asked or its constraints allow: where
            // it was on another display still holds.
            let members = st.lg.m().wm.fit_rect(id, r);
            if settled {
                st.lg.m().data(id).group_sync_pending = false;
                for other in members.into_iter().filter(|o| *o != id) {
                    st.request_size(other, size.0, size.1);
                    st.configure(other);
                }
            } else if members.len() > 1 {
                st.lg.m().data(id).group_sync_pending = true;
            }
            st.az.queue_redraw_rect(old);
            st.lg.m().window_changed(id);
            st.az.window_outputs_dirty = true;
        } else if settled && sync_pending {
            // An intermediate commit already wrote `r` to the group, and the
            // settled commit kept the same size (e.g. cell rounding): still
            // reconcile peer tabs against the settled active size.
            st.lg.m().data(id).group_sync_pending = false;
            let members = st.lg.r().wm.group_members(id);
            for other in members.into_iter().filter(|o| *o != id) {
                st.request_size(other, size.0, size.1);
                st.configure(other);
            }
        }
    }
    st.redraw_window(id);
}

/// A window went away: the model forgets it, and focus moves on.
pub fn window_unmapped(st: &mut State, id: WinId) {
    let remember = st.az.settings.windows.remember_geometry;
    let l = st.lg.m();
    if let Some(w) = l.wm.get(id) {
        if w.placement == Placement::Free && w.shares_app_place() && remember {
            let (app, rect) = (w.app_id.clone(), w.rect);
            l.remembered.set(&app, rect);
        }
        let r = w.rect;
        st.az.queue_redraw_rect(r);
    }
    let l = st.lg.m();
    let r = l.wm.remove(id);
    l.dirty_windows.remove(&id);
    l.anims.tabs.remove(&id);
    l.wins.remove(&id);
    st.az.ipc.emit(&Event::WindowClosed { id });
    st.emit_desks();
    crate::input::window_gone(st, id);
    crate::overlays::window_gone(st.lg.m(), id);
    st.apply_refocus(r);
    st.az.window_outputs_dirty = true;
}

/// A client asked something of its toplevel.
pub fn toplevel_request(st: &mut State, id: WinId, req: ToplevelRequest) {
    if !st.lg.r().wm.contains(id) {
        return;
    }
    match req {
        ToplevelRequest::Move { seat, serial } => crate::grabs::start_client_move(st, &seat, id, serial),
        ToplevelRequest::Resize { seat, serial, edges } => {
            crate::grabs::start_client_resize(st, &seat, id, serial, crate::grabs::edges_from_xdg(edges))
        }
        ToplevelRequest::Maximize(on) => st.set_fill(id, Some(on)),
        ToplevelRequest::Sticky(on) => st.set_sticky(id, Some(on)),
        ToplevelRequest::Fullscreen { on, output } => set_fullscreen_on(st, id, Some(on), output, true),
        ToplevelRequest::Minimize => st.minimise(id),
        ToplevelRequest::Unminimize => {
            if st.lg.r().wm.get(id).is_some_and(|w| w.minimised) {
                st.unminimise(id);
            }
        }
        ToplevelRequest::DemandsAttention(on) => {
            let l = st.lg.m();
            let already_focused = l.wm.focused() == Some(id);
            if let Some(w) = l.wm.get_mut(id) {
                w.urgent = on && !already_focused;
            }
            l.window_changed(id);
        }
        ToplevelRequest::ModalChanged => {
            let is_modal = st.az.windows.get(&id).and_then(|m| m.x11()).is_some_and(|x| x.is_modal());
            if is_modal
                && let Some(parent) = st.lg.r().wm.get(id).and_then(|w| w.parent)
                && st.lg.r().wm.focused() == Some(parent)
            {
                st.focus_window(Some(parent));
            }
        }
        ToplevelRequest::CancelMoveResize => crate::grabs::cancel_for_window(st, id),
        ToplevelRequest::WindowMenu(location) => {
            let (Some(w), Some(m)) = (st.lg.r().wm.get(id), st.az.windows.get(&id)) else { return };
            let geo = m.window.geometry();
            let p = (w.rect.x - geo.loc.x + location.x, w.rect.y - geo.loc.y + location.y);
            crate::overlays::marking::open(st, id, (p.0 as f64, p.1 as f64), true);
        }
        ToplevelRequest::AppIdChanged(app_id) => {
            let l = st.lg.m();
            let within_grace = l
                .wins
                .get(&id)
                .and_then(|d| d.late_prompt_until)
                .is_some_and(|until| std::time::Instant::now() <= until);
            let may_focus = l.wins.get(&id).is_some_and(|d| d.late_prompt_may_focus);
            let mut promoted = false;
            let mut demoted_placement: Option<(Rect, Rect)> = None;
            if let Some(w) = l.wm.get_mut(id) {
                let was_empty = w.app_id.is_empty();
                w.app_id = app_id;
                if was_empty && within_grace && w.is_auth_prompt() {
                    if !w.float {
                        w.float = true;
                    }
                    if w.placement != Placement::Free {
                        let old_rect = w.rect;
                        let restored = w.restore.take().unwrap_or(old_rect);
                        w.placement = Placement::Free;
                        w.rect = restored;
                        demoted_placement = Some((old_rect, restored));
                    }
                    promoted = true;
                }
            }
            if let Some(d) = l.wins.get_mut(&id) {
                d.late_prompt_until = None;
                d.late_prompt_may_focus = false;
            }
            if promoted {
                let group = l.wm.group_members(id);
                if l.wm.unstack(id) {
                    for m in group {
                        l.window_changed(m);
                    }
                }
            }
            l.window_changed(id);
            if let Some((old_rect, restored)) = demoted_placement {
                after_placement(st, id, Some(old_rect), restored);
            }
            if promoted
                && may_focus
                && st.lg.r().wm.is_shown(id)
                && st.lg.r().wm.on_focused_screen(id)
                && st.lg.r().wm.should_auto_focus(id)
            {
                auto_focus_window(st, id);
            } else if promoted {
                st.az.window_outputs_dirty = true;
            }
            if promoted {
                st.configure(id);
            }
            st.redraw_window(id);
        }
        ToplevelRequest::TitleChanged(title) => {
            let l = st.lg.m();
            if let Some(w) = l.wm.get_mut(id) {
                w.title = title;
            }
            l.window_changed(id);
            st.redraw_window(id);
        }
        ToplevelRequest::ParentChanged(parent) => {
            let l = st.lg.m();
            let float = parent.is_some_and(|p| l.wm.auth_prompt_root(p).is_some());
            if let Some(w) = l.wm.get_mut(id) {
                w.parent = parent;
                if float {
                    w.float = true;
                }
            }
            l.window_changed(id);
            if float {
                st.configure(id);
            }
        }
        ToplevelRequest::Activate { valid } => {
            let l = st.lg.m();
            if l.wm.focused() == Some(id) {
                // Already focused (Chromium asks for its new window with a
                // token of its own): nothing to grant, nothing to flag.
            } else if valid && l.wm.should_auto_focus(id) {
                st.activate_window(id);
            } else {
                // No stealing focus (including from an active floating auth
                // prompt): the shell shows it as wanting attention instead.
                if let Some(w) = l.wm.get_mut(id) {
                    w.urgent = true;
                }
                l.window_changed(id);
            }
        }
        ToplevelRequest::ClientResize { w: req_w, h: req_h } => {
            let eligible = {
                let l = st.lg.r();
                l.wm.get(id).is_some_and(|win| win.placement == Placement::Free)
                    && l.wm.is_group_active(id)
                    && !st.has_logic_pointer_grab()
            };
            if !eligible {
                return;
            }
            let (usable, insets) = st.usable_for(id);
            let max_w = (usable.w - insets.left - insets.right).max(1);
            let max_h = (usable.h - insets.top - insets.bottom).max(1);
            let new_w = req_w.clamp(1, max_w);
            let new_h = req_h.clamp(1, max_h);
            let Some(old) = st.lg.r().wm.get(id).map(|w| w.rect) else { return };
            let desired = crate::wm::fit_into(Rect::new(old.x, old.y, new_w, new_h), usable, insets);
            if desired != old {
                st.lg.m().wm.fit_rect(id, desired);
                after_placement(st, id, Some(old), desired);
            }
        }
        ToplevelRequest::Decorations => st.configure(id),
    }
}

/// Refit each window/group once, on the output that owns it: the windows
/// of the Desk it shows and the sticky ones on it (other Desks' windows
/// keep their places until a display shows them). Updating the rectangle
/// directly preserves its placement and every tab's restore rect.
pub fn refit_placed_windows(st: &mut State, output: &Output) {
    let usable = window_area(&st.az, output);
    let out_rect = st.az.output_rect(output);
    let l = st.lg.r();
    let name = output.name();
    let ids: Vec<WinId> =
        l.wm.windows()
            .filter(|w| l.wm.is_group_active(w.id))
            .filter(|w| match l.wm.screens().is_empty() {
                true => st.az.output_for_rect(w.rect).as_ref() == Some(output),
                false => l.wm.screen_of(w.id).is_some_and(|s| s.output == name),
            })
            .map(|w| w.id)
            .collect();
    for id in ids {
        let l = st.lg.m();
        let Some(w) = l.wm.get(id) else { continue };
        let insets = l.insets_for(id);
        let placement = w.placement;
        let area = match placement {
            Placement::SplitLeft => Rect::new(usable.x, usable.y, usable.w / 2, usable.h),
            Placement::SplitRight => Rect::new(usable.x + usable.w / 2, usable.y, usable.w - usable.w / 2, usable.h),
            _ => usable,
        };
        let old = w.rect;
        let r = match placement {
            Placement::Free => crate::wm::fit_into(old, usable, insets),
            Placement::Fullscreen => out_rect,
            _ => area.inset(insets),
        };
        let is_placed = !matches!(placement, Placement::Free | Placement::Fullscreen);
        let target_unchanged = is_placed && l.wins.get(&id).and_then(|d| d.placed_target) == Some(r);
        let accepted_current = target_unchanged
            && (old.w > r.w || old.h > r.h)
            && committed_rect(r, (old.w, old.h), None, placement, usable, insets) == old;
        let stale_placed_request =
            is_placed && l.wins.get(&id).is_some_and(|d| d.requested_size.is_some()) && !target_unchanged;
        if (r != old && !accepted_current) || stale_placed_request {
            let immediate = if is_placed && (old.w > r.w || old.h > r.h) {
                committed_rect(r, (old.w, old.h), None, placement, usable, insets)
            } else {
                r
            };
            l.wm.fit_rect(id, immediate);
            after_placement(st, id, Some(old), r);
        } else {
            // Bounds may change even when the window itself still fits: keep
            // any pending bounded resize anchors in sync with the updated work area.
            let updated_bounds = usable.inset(insets);
            for m in l.wm.group_members(id) {
                if let Some(d) = st.lg.m().wins.get_mut(&m) {
                    for entry in &mut d.resize_anchors {
                        if entry.anchor.bounds.is_some() {
                            entry.anchor.bounds = Some(updated_bounds);
                        }
                    }
                }
                st.configure(m);
            }
        }
    }
}

/// The logic starts (at login, or after a reload): it takes in the
/// windows the core has. Windows the saved model knows keep their places,
/// groups and Desks; new ones (mapped while no logic ran) are placed as
/// usual; ones that went away are forgotten.
pub fn adopt_windows(st: &mut State) {
    let mut ids: Vec<WinId> = st.az.windows.keys().copied().collect();
    ids.sort();
    let l = st.lg.m();
    let gone: Vec<WinId> = l.wm.windows().map(|w| w.id).filter(|id| !st.az.windows.contains_key(id)).collect();
    for id in gone {
        l.wm.remove(id);
    }
    for id in ids {
        let Some(m) = st.az.windows.get(&id) else { continue };
        let Some(surface) = m.surface() else { continue };
        let has_buffer = with_renderer_surface_state(&surface, |s| s.buffer().is_some()).unwrap_or(false);
        // Mapped X11 windows (e.g. minimized or on another Desk) may not have a
        // freshly attached Wayland buffer during a logic reload; keep them.
        if m.x11().is_none() && !has_buffer {
            continue;
        }
        let ssd = m.is_ssd();
        let (app_id, title) = m.app_id_and_title();
        let view = m.view.clone();
        let geo = m.window.geometry();
        let pid = st.az.window_pid(id);
        let parent = if let Some(t) = m.toplevel() {
            t.parent().and_then(|p| st.az.window_for_surface(&p))
        } else if let Some(x) = m.x11() {
            x.is_transient_for().and_then(|pw| st.az.xwayland.win_id_for_x11(pw))
        } else {
            None
        };
        let tag = if let Some(t) = m.toplevel() {
            aizome_comp_core::protocols::toplevel_tag::tag(t)
        } else if let Some(x) = m.x11() {
            aizome_comp_core::xwayland::x11_tag(x)
        } else {
            None
        };
        let l = st.lg.m();
        l.wins.entry(id).or_default();
        if let Some(w) = l.wm.get_mut(id) {
            // Known: what it is now (titles change). Its role is the one
            // it opened with, which the model kept: a tag changed since
            // means nothing until the window opens again.
            w.title = title;
            w.app_id = app_id;
            w.ssd = ssd;
            continue;
        }
        // New to the model (it opened while there was no logic): its tag
        // as it is now is all there is to go by.
        let role = Role::from_tag(tag.as_deref());
        let size = (geo.size.w.max(1), geo.size.h.max(1));
        let rect = if view.rect.is_empty() { Rect::new(0, 0, size.0, size.1) } else { view.rect };
        l.wm.insert_as(id, &app_id, &title, pid, rect, parent);
        if let Some(w) = l.wm.get_mut(id) {
            w.ssd = ssd;
            w.role = role;
        }
        if view.rect.is_empty() {
            place_new_window(st, id, size, parent);
        }
        if st.az.view.focused == Some(id) {
            st.lg.m().wm.focus(Some(id));
        }
    }
    st.az.window_outputs_dirty = true;
    st.az.queue_redraw_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wm::Insets;
    use crate::{Logic, ResizeAnchor, Saved};

    #[test]
    fn committed_rect_anchors_intermediate_resizes_and_clamps_placed_windows() {
        let area = Rect::new(0, 24, 1280, 776);
        let insets = Insets { left: 1, right: 1, top: 26, bottom: 1 };
        let bounds = area.inset(insets); // Rect(1, 50, 1278, 749), right = 1279
        let split_right = Rect::new(641, 50, 638, 749);

        // Intermediate left-edge drag commit stays anchored to the right edge.
        let left_anchor =
            ResizeAnchor { left: true, top: false, start: split_right, bounds: Some(bounds), active: true };
        assert_eq!(
            committed_rect(split_right, (900, 749), Some(left_anchor), Placement::Free, area, insets),
            Rect::new(379, 50, 900, 749)
        );

        // Client raises min_size to 760 during a right-edge constrained drag:
        // slides left to fit inside bounds rather than bleeding onto display 2.
        let right_anchor =
            ResizeAnchor { left: false, top: false, start: split_right, bounds: Some(bounds), active: true };
        assert_eq!(
            committed_rect(split_right, (760, 749), Some(right_anchor), Placement::Free, area, insets),
            Rect::new(519, 50, 760, 749)
        );
        // If min_size exceeds the whole display width, pin to bounds.x.
        assert_eq!(
            committed_rect(split_right, (1400, 749), Some(right_anchor), Placement::Free, area, insets),
            Rect::new(1, 50, 1400, 749)
        );

        // Free-window drag (bounds = None) keeps left-edge anchoring without
        // display clamping.
        let free_anchor = ResizeAnchor { left: true, top: false, start: split_right, bounds: None, active: true };
        assert_eq!(
            committed_rect(split_right, (1400, 749), Some(free_anchor), Placement::Free, area, insets),
            Rect::new(-121, 50, 1400, 749)
        );

        // Structural guard: if the window was moved so old.right() != start.right(),
        // a stale left anchor is ignored.
        let moved = Rect::new(100, 120, 440, 300);
        assert_eq!(
            committed_rect(moved, (500, 320), Some(left_anchor), Placement::Free, area, insets),
            Rect::new(100, 120, 500, 320)
        );

        // Placed windows (SplitRight, SplitLeft, Fill) with wide min_size stay
        // clamped inside their display work area.
        assert_eq!(
            committed_rect(split_right, (760, 749), None, Placement::SplitRight, area, insets),
            Rect::new(519, 50, 760, 749)
        );
        let fill = Rect::new(1, 50, 1278, 749);
        assert_eq!(committed_rect(fill, (1278, 749), None, Placement::Fill, area, insets), Rect::new(1, 50, 1278, 749));
        let split_left = Rect::new(1, 50, 638, 749);
        assert_eq!(
            committed_rect(split_left, (760, 749), None, Placement::SplitLeft, area, insets),
            Rect::new(1, 50, 760, 749)
        );
    }

    #[test]
    fn anchor_for_serial_isolates_overlapping_grabs_and_clears_on_release_settle() {
        let mut logic = Logic::new(&Default::default());
        let id: WinId = 1;
        let start = Rect::new(641, 50, 638, 749);
        let grab1_active = ResizeAnchor { left: true, top: false, start, bounds: None, active: true };
        let grab1_release = ResizeAnchor { active: false, ..grab1_active };
        let grab2_active = ResizeAnchor { left: false, top: false, start, bounds: None, active: true };

        // 65 distinct motion configures with the same anchor coalesce into one
        // serial range so committing the oldest serial never loses its anchor.
        for serial in 10u32..75 {
            logic.push_resize_anchor(id, serial, grab1_active);
        }
        assert_eq!(logic.wins[&id].resize_anchors.len(), 1);
        logic.push_resize_anchor(id, 75, grab1_release);
        logic.push_resize_anchor(id, 76, grab2_active);

        // Commit for oldest serial 10 (grab 1) still gets grab 1's left anchor,
        // even after 65+ motions and even though grab 2 has already started.
        assert_eq!(logic.anchor_for_serial(id, Some(10), false), Some(grab1_active));
        // Commit for serial 75 gets grab 1's release anchor (not yet settled, 76 pending).
        assert_eq!(logic.anchor_for_serial(id, Some(75), false), Some(grab1_release));
        // Commit for serial 76 gets grab 2's anchor and prunes earlier ranges.
        assert_eq!(logic.anchor_for_serial(id, Some(76), true), Some(grab2_active));
        assert_eq!(logic.wins[&id].resize_anchors.len(), 1);

        // Release configure for grab 2 clears all anchors once settled.
        let grab2_release = ResizeAnchor { active: false, ..grab2_active };
        logic.push_resize_anchor(id, 77, grab2_release);
        assert_eq!(logic.anchor_for_serial(id, Some(77), true), Some(grab2_release));
        assert!(logic.wins[&id].resize_anchors.is_empty());

        // Overlapping grab 2 (right-edge) keeps grab 2's starting origin even
        // after grab 1's late commit shifted `old.x` left, and the opposite
        // order (right-edge shrink followed by left-edge grab) keeps grab 2's
        // right anchor even after grab 1's late commit shifted `old.right()`.
        let area = Rect::new(0, 24, 1280, 776);
        let insets = Insets { left: 1, right: 1, top: 26, bottom: 1 };
        let after_grab1 = Rect::new(401, 50, 878, 749);
        assert_eq!(
            committed_rect(after_grab1, (678, 749), Some(grab2_active), Placement::Free, area, insets),
            Rect::new(641, 50, 678, 749)
        );
        let after_right_shrink = Rect::new(641, 50, 538, 749);
        assert_eq!(
            committed_rect(after_right_shrink, (678, 749), Some(grab1_active), Placement::Free, area, insets),
            Rect::new(601, 50, 678, 749)
        );

        // Saved JSON round-trip preserves resize_anchors and group_sync_pending.
        let pending = crate::PendingAnchor { first_serial: 20, last_serial: 25, anchor: grab1_release };
        let saved = Saved {
            resize_anchors: [(id, vec![pending])].into_iter().collect(),
            group_sync_pending: vec![id],
            ..Saved::default()
        };
        let encoded = serde_json::to_string(&saved).unwrap();
        let decoded: Saved = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.resize_anchors[&id], vec![pending]);
        assert_eq!(decoded.group_sync_pending, vec![id]);
    }
}

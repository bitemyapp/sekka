//! Surfaces and shells: commits, xdg toplevels and popups, decorations,
//! layer surfaces and the session lock.
//!
//! The commit handling and popup grab follow anvil's (smithay, MIT
//! licence: Copyright (c) 2017 Victor Berger and Victor Brekenfeld).

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::time::Instant;

use aizome_ipc::Event;
use smithay::backend::renderer::utils::{
    Buffer, RendererSurfaceStateUserData, on_commit_buffer_handler, with_renderer_surface_state,
};
use smithay::backend::renderer::{BufferType, buffer_type};
use smithay::desktop::{
    LayerSurface, PopupKeyboardGrab, PopupKind, PopupManager, PopupPointerGrab, PopupUngrabStrategy, Window,
    WindowSurfaceType, find_popup_root_surface, get_popup_toplevel_coords, layer_map_for_output,
};
use smithay::input::Seat;
use smithay::input::pointer::Focus as PointerFocusMode;
use smithay::output::Output;
use smithay::reexports::calloop::Interest;
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DisplayHandle, Resource};
use smithay::utils::{Logical, Point, Rectangle, Serial};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    BufferAssignment, Cacheable, CompositorClientState, CompositorHandler, CompositorState, SurfaceAttributes,
    TraversalAction, add_blocker, add_pre_commit_hook, get_parent, get_role, is_sync_subsurface, with_states,
    with_surface_tree_upward,
};
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::input_method::InputMethodSeat;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::session_lock::{LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker};
use smithay::wayland::shell::wlr_layer::{
    Anchor, ExclusiveZone, LAYER_SURFACE_ROLE, Layer, LayerSurface as WlrLayerSurface, LayerSurfaceCachedState,
    LayerSurfaceData, WlrLayerShellHandler, WlrLayerShellState,
};
use smithay::wayland::shell::xdg::decoration::XdgDecorationHandler;
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState, XdgToplevelSurfaceData,
};
use smithay::{
    delegate_compositor, delegate_layer_shell, delegate_session_lock, delegate_xdg_decoration, delegate_xdg_shell,
};
use tracing::{debug, info, warn};

use crate::WinId;
use crate::focus::Focus;
use crate::logic::{MapInfo, ToplevelRequest};
use crate::state::{ClientState, LockState, Mapped, State, Unmapped};
use crate::view::WinView;

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, buffer: &WlBuffer) {
        self.az.shm_releases.retire(buffer);
    }
}

/// The serial follows Smithay's cached commits. Only the pending instance
/// keeps the requests, so destruction can find attachments that never applied.
#[derive(Default)]
struct ShmCommits {
    serial: u64,
    queued: VecDeque<(u64, WlBuffer)>,
}

impl Cacheable for ShmCommits {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        Self { serial: self.serial, ..Default::default() }
    }

    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        into.serial = self.serial;
    }
}

impl ShmCommits {
    fn requested(surface: &WlSurface, software: bool) {
        with_states(surface, |states| {
            if software && !states.cached_state.has::<Self>() {
                return;
            }
            let mut commits = states.cached_state.get::<Self>();
            let pending = commits.pending();
            pending.serial += 1;
            let mut attrs = states.cached_state.get::<SurfaceAttributes>();
            if let Some(BufferAssignment::NewBuffer(buffer)) = &attrs.pending().buffer
                && matches!(buffer_type(buffer), Some(BufferType::Shm))
            {
                pending.queued.push_back((pending.serial, buffer.clone()));
            }
        });
    }

    fn applied(surface: &WlSurface) {
        with_states(surface, |states| {
            if !states.cached_state.has::<Self>() {
                return;
            }
            let mut commits = states.cached_state.get::<Self>();
            let applied = commits.current().serial;
            let queued = &mut commits.pending().queued;
            while queued.front().is_some_and(|(serial, _)| *serial <= applied) {
                queued.pop_front();
            }
        });
    }

    fn canceled(surface: &WlSurface, renderer_will_release: Option<ObjectId>) {
        Self::applied(surface);
        with_states(surface, |states| {
            if !states.cached_state.has::<Self>() {
                return;
            }
            let mut released: HashSet<_> = renderer_will_release.into_iter().collect();
            // Smithay's surface cleanup releases these assignments itself,
            // independently of the renderer's Buffer and our holds.
            let mut attrs = states.cached_state.get::<SurfaceAttributes>();
            if let Some(BufferAssignment::NewBuffer(buffer)) = &attrs.current().buffer {
                released.insert(buffer.id());
            }
            if let Some(BufferAssignment::NewBuffer(buffer)) = &attrs.pending().buffer {
                released.insert(buffer.id());
            }
            let mut commits = states.cached_state.get::<Self>();
            for (_, buffer) in commits.pending().queued.drain(..) {
                if released.insert(buffer.id()) {
                    buffer.release();
                }
            }
        });
    }
}

/// Holds for one wl_buffer. Index the current attachments by surface so a
/// shared buffer needs no search through the other attachments on commit.
#[derive(Default)]
struct ShmHolds {
    active: HashMap<ObjectId, Buffer>,
    // After replacement, detach or surface destruction, dropping one of
    // these clones sends a release. Save it for the next copy of this buffer.
    detached: Vec<Buffer>,
}

#[derive(Default)]
pub(crate) struct ShmReleases {
    held: HashMap<ObjectId, ShmHolds>,
    retired: Option<ShmHolds>,
}

impl ShmReleases {
    fn needs_tracking(&self, software: bool) -> bool {
        // Udev can fall back to pixman on hotplug. A reattachment must
        // still take the old GLES hold off the current Smithay Buffer.
        !software || !self.held.is_empty()
    }

    fn retire(&mut self, buffer: &WlBuffer) {
        // wayland-backend calls destroyed before removing this ID. Dropping
        // the last clone now could send a second release. The previous ID
        // is already gone, so replace its holds instead of pinning every
        // pool destroyed during a busy dispatch.
        self.retired = self.held.remove(&buffer.id());
    }

    pub(crate) fn finish_dispatch(&mut self) {
        self.retired = None;
    }

    /// End this surface's previous use before Smithay updates its buffer.
    /// Returns whether we already released that use.
    fn end_use(&mut self, surface: &WlSurface, shown: &Buffer, reattached: bool) -> bool {
        let Entry::Occupied(mut entry) = self.held.entry(shown.id()) else { return false };
        let holds = entry.get_mut();
        let Some(hold) = holds.active.remove(&surface.id()) else { return false };
        if !reattached {
            holds.detached.push(hold);
        } else if holds.active.is_empty() && holds.detached.is_empty() {
            entry.remove();
        }
        // On reattachment Smithay keeps the same Buffer. Dropping the hold
        // while it still owns a clone lets it release an uncopied reuse.
        true
    }

    /// Visit each assignment once, before on_commit_buffer_handler consumes
    /// it. A detach or a non-SHM replacement can also end a copied use.
    fn prepare(&mut self, root: &WlSurface, software: bool) -> (Vec<WlSurface>, HashSet<ObjectId>) {
        let mut fresh = Vec::new();
        let mut owed = HashSet::new();
        with_surface_tree_upward(
            root,
            (),
            |_, _, _| TraversalAction::DoChildren(()),
            |surface, states, _| {
                let mut attrs = states.cached_state.get::<SurfaceAttributes>();
                let next = match &attrs.current().buffer {
                    Some(BufferAssignment::NewBuffer(b)) => Some(b),
                    Some(BufferAssignment::Removed) => None,
                    None => return,
                };
                let upload = !software && next.is_some_and(|b| matches!(buffer_type(b), Some(BufferType::Shm)));
                if upload {
                    fresh.push(surface.clone());
                }
                // The tree walk already holds the surface lock.
                if let Some(renderer) = states.data_map.get::<RendererSurfaceStateUserData>()
                    && let Some(shown) = renderer.lock().unwrap().buffer()
                {
                    let reattached = next.is_some_and(|b| shown == b);
                    let released = self.end_use(surface, shown, reattached);
                    if upload && reattached && !released {
                        // A successful upload's new hold would swallow the
                        // release Smithay still owes for an uncopied use.
                        owed.insert(surface.id());
                    }
                }
            },
            |_, _, _| true,
        );
        (fresh, owed)
    }

    /// Sends the one `wl_buffer.release` of a commit whose pixels are in a
    /// texture, so the client can draw its next frame into the same buffer.
    ///
    /// Smithay sends another when it drops the last clone of its `Buffer`,
    /// and two for one commit break clients that count them (GTK 3's
    /// cursors in #599, its subsurfaces in #355). So a clone suppresses the
    /// release of each already-copied use. Reattaching the buffer on the
    /// same surface hands release ownership back to Smithay before upload,
    /// and a copied commit holds it again once `commit` has sent any release
    /// Smithay still owed for an uncopied use. Callers must pass a live
    /// `Buffer` so its `buffer_destroyed` callback can still reclaim the hold.
    fn release_copied(&mut self, surface: &WlSurface, buffer: Buffer) {
        debug_assert!(buffer.is_alive());
        let held = self.held.entry(buffer.id()).or_default();
        // Smithay has applied all replacements in this tree by now. Dropping
        // a detached clone sends this copy's release and reclaims the slot.
        if let Some(old) = held.detached.pop() {
            drop(old);
        } else {
            buffer.release();
        }
        let old = held.active.insert(surface.id(), buffer);
        debug_assert!(old.is_none());
    }
}

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.az.compositor
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().expect("client data").compositor_state
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        // A commit waiting on a fifo barrier or a time gets a frame or a
        // timer to let it through. This hook runs before smithay's own for
        // those (added with the surface's fifo or timer object, later), so
        // what the commit asks is still there to read.
        add_pre_commit_hook::<Self, _>(surface, |state, _dh, surface| {
            crate::pacing::commit_requested(state, surface);
            ShmCommits::requested(surface, state.backend.software());
        });
        // Wait for a dmabuf's fence before applying the commit, so frames
        // never sample unfinished buffers.
        add_pre_commit_hook::<Self, _>(surface, |state, _dh, surface| {
            let dmabuf = with_states(surface, |data| {
                data.cached_state.get::<SurfaceAttributes>().pending().buffer.as_ref().and_then(|a| match a {
                    BufferAssignment::NewBuffer(b) => get_dmabuf(b).cloned().ok(),
                    _ => None,
                })
            });
            if let Some(dmabuf) = dmabuf
                && let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ)
                && let Some(client) = surface.client()
            {
                let res = state.az.lh.insert_source(source, move |_, _, state| {
                    let dh = state.az.dh.clone();
                    state.client_compositor_state(&client).blocker_cleared(state, &dh);
                    Ok(())
                });
                if res.is_ok() {
                    add_blocker(surface, blocker);
                }
            }
        });
    }

    fn new_subsurface(&mut self, surface: &WlSurface, _parent: &WlSurface) {
        // Clear any stale output membership if the client destroyed a previous
        // wl_subsurface and reattached the retained wl_surface.
        self.az.leave_surface_tree(surface);
    }

    fn destroyed(&mut self, surface: &WlSurface) {
        // Smithay resets the renderer state after this callback.
        let renderer_will_release = with_renderer_surface_state(surface, |state| {
            let shown = state.buffer()?;
            (!self.az.shm_releases.end_use(surface, shown, false)).then(|| shown.id())
        })
        .flatten();
        ShmCommits::canceled(surface, renderer_will_release);
        // Also when its client goes: an idle inhibitor on it stops counting.
        self.drop_idle_inhibitor(surface);
        self.az.popup_surfaces.remove(&surface.id());
    }

    fn commit(&mut self, surface: &WlSurface) {
        ShmCommits::applied(surface);
        // A layer surface taking its buffer down leaves its last frame for
        // the logic to move away (before the buffer is let go).
        self.ghost_if_unmapping(surface);

        // A sync subsurface's state is applied with its parent's commit,
        // which calls this for the child first and then for the parent.
        // Smithay takes the child's buffer only in the parent's call, so
        // upload wl_shm pixels and release their buffers then.
        let software = self.backend.software();
        let (fresh_shm, owed) = if self.az.shm_releases.needs_tracking(software) && !is_sync_subsurface(surface) {
            self.az.shm_releases.prepare(surface, software)
        } else {
            Default::default()
        };
        on_commit_buffer_handler::<Self>(surface);
        self.backend.early_import(surface);
        if !fresh_shm.is_empty() {
            for (copied_surface, buffer) in self.backend.import_shm(surface, &fresh_shm) {
                // A sync subsurface may have committed and destroyed this
                // buffer before its parent applies the commit. Its destroy
                // callback has already run, so retaining it now would keep
                // its SHM pool forever.
                if !buffer.is_alive() {
                    continue;
                }
                if owed.contains(&copied_surface.id()) {
                    buffer.release();
                }
                self.az.shm_releases.release_copied(&copied_surface, buffer);
            }
        }

        let mut root = surface.clone();
        if !is_sync_subsurface(surface) {
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if let Some(i) =
                self.az.unmapped.iter().position(|u| u.window.toplevel().is_some_and(|t| t.wl_surface() == &root))
            {
                if &root == surface {
                    self.commit_unmapped(i);
                }
            } else if let Some(id) = self.az.window_for_surface(&root) {
                self.commit_mapped(id, &root == surface);
            }
        }

        self.az.popups.commit(surface);
        // Match both direct popup commits and desynchronized popup subsurfaces
        // (synchronized children wait for their parent popup's commit).
        if let Some(popup) = self.az.popups.find_popup(&root) {
            if &root == surface
                && let PopupKind::Xdg(ref p) = popup
                && !p.is_initial_configure_sent()
            {
                let _ = p.send_configure();
            }
            if let Some(r) = self.az.popup_bbox(&popup) {
                self.az.queue_redraw_rect(crate::state::to_rect(r));
            }
            if let Ok(popup_root) = find_popup_root_surface(&popup) {
                self.redraw_for_surface(&popup_root);
                // A popup maps, resizes and moves by its own commits, which
                // `publish_view` never sees, so without this it is not told
                // which output it is on (`wl_surface.enter`) until something
                // else refreshes outputs. xwayland-satellite 0.8.3 places X11
                // menus by the popup's output (Supreeeme/xwayland-satellite#528).
                if let Some(id) = self.az.window_for_surface(&popup_root) {
                    self.az.dirty_output_windows.insert(id);
                } else if let Some((root_origin, _, crate::input::Owner::Layer)) = self.az.popup_root(&popup_root) {
                    let popups: Vec<_> = PopupManager::popups_for_surface(&popup_root).collect();
                    for (p, offset) in popups {
                        self.az.update_popup_tree_outputs(
                            p.wl_surface(),
                            root_origin + offset - p.geometry().loc,
                            true,
                        );
                    }
                }
            }
        }

        self.commit_layer(surface);
        self.commit_misc(surface);
        self.point_at_new_surface();
    }
}

impl State {
    /// Something drawn under a pointer resting on nothing (a login screen
    /// or a kiosk's program as it starts) hears the pointer now, not at its
    /// next move: its own cursor shows (or none, if it hides it).
    fn point_at_new_surface(&mut self) {
        if !self.az.pointer_resting {
            return;
        }
        let Some(pointer) = self.az.seat.get_pointer() else { return };
        if pointer.current_focus().is_some() || pointer.is_grabbed() {
            return;
        }
        let pos = self.az.pointer_pos;
        if crate::fallback::surface_at(self, pos).is_none() {
            return;
        }
        let time = self.az.start.elapsed().as_millis() as u32;
        if self.lg.healthy() {
            self.lg_call((), |vt, st| (vt.pointer_motion)(st, pos, time));
        } else {
            crate::fallback::pointer_motion(self, pos, time);
        }
    }

    fn commit_unmapped(&mut self, i: usize) {
        let window = self.az.unmapped[i].window.clone();
        let toplevel = window.toplevel().expect("toplevel").clone();
        if !toplevel.is_initial_configure_sent() {
            // The first configure: the logic gives the bounds and the size
            // the app last had (server-side decorations are the default).
            self.lg_call((), |vt, st| (vt.first_configure)(st, &toplevel));
            toplevel.send_configure();
            return;
        }
        let has_buffer = with_renderer_surface_state(toplevel.wl_surface(), |s| s.buffer().is_some()).unwrap_or(false);
        if !has_buffer {
            return;
        }
        let u = self.az.unmapped.remove(i);
        u.window.on_commit();
        self.map_window(u.window);
    }

    /// A toplevel drew its first frame: it joins the desktop.
    fn map_window(&mut self, window: Window) {
        let toplevel = window.toplevel().expect("toplevel").clone();
        let surface = toplevel.wl_surface().clone();
        let (app_id, title) = toplevel_ids(&toplevel);
        let parent = toplevel.parent().and_then(|p| self.az.window_for_surface(&p));
        let tag = crate::protocols::toplevel_tag::tag(&toplevel);
        let pid =
            self.az.dh.get_client(surface.id()).ok().and_then(|c| c.get_credentials(&self.az.dh).ok()).map(|c| c.pid);
        let ssd = toplevel.current_state().decoration_mode == Some(DecorationMode::ServerSide);
        let geo = window.geometry();
        let size = (geo.size.w.max(1), geo.size.h.max(1));
        let id = self.az.next_window_id();
        self.az.windows.insert(id, Mapped { id, window: window.clone(), view: WinView::default() });
        self.az.by_surface.insert(surface.clone(), id);
        info!(id, app_id, title, ssd, "window opened");
        // Read pending state: a client that acks an initial windowed configure,
        // requests fullscreen, and commits its first buffer before acking the
        // fullscreen configure must still map fullscreen instead of being
        // auto-stacked and having fullscreen retracted.
        let (fullscreen, fullscreen_output) = toplevel.with_pending_state(|s| {
            (
                s.states.contains(xdg_toplevel::State::Fullscreen),
                s.fullscreen_output.as_ref().and_then(Output::from_resource),
            )
        });
        let info = MapInfo { app_id, title, pid, parent, tag, ssd, size, fullscreen, fullscreen_output };
        if self.lg.healthy() {
            self.lg_call((), |vt, st| (vt.window_mapped)(st, id, &info));
        } else {
            crate::fallback::window_mapped(self, id, &info);
        }
        self.az.window_outputs_dirty = true;
        crate::protocols::foreign_toplevel::window_opened(self, id);
    }

    fn commit_mapped(&mut self, id: WinId, is_root: bool) {
        let Some(m) = self.az.windows.get(&id) else { return };
        m.window.on_commit();
        if !is_root {
            if self.lg.healthy() {
                self.lg_call((), |vt, st| (vt.window_committed)(st, id, false));
            } else {
                self.redraw_window_now(id);
            }
            return;
        }
        let window = m.window.clone();
        let toplevel = m.toplevel().clone();
        let has_buffer = with_renderer_surface_state(toplevel.wl_surface(), |s| s.buffer().is_some()).unwrap_or(false);
        if !has_buffer {
            // Unmapped: back to waiting for a first frame, and without the
            // tag it had, which was that mapping's.
            self.unmap_window(id);
            crate::protocols::toplevel_tag::clear(&toplevel);
            self.az.unmapped.push(Unmapped { window, wants_csd: false });
            return;
        }
        if self.lg.healthy() {
            self.lg_call((), |vt, st| (vt.window_committed)(st, id, true));
        } else {
            crate::fallback::window_committed(self, id);
        }
    }

    /// Queues redraws where a window is, as the logic last said.
    pub fn redraw_window_now(&mut self, id: WinId) {
        if let Some(r) = self.az.window_rect(id) {
            self.az.queue_redraw_rect(r);
        }
    }

    /// A window went away (destroyed or unmapped).
    pub fn unmap_window(&mut self, id: WinId) {
        let Some(m) = self.az.windows.remove(&id) else { return };
        self.az.by_surface.retain(|_, w| *w != id);
        self.az.queue_redraw_rect(m.view.rect);
        if let Some(wl) = m.window.wl_surface() {
            self.az.leave_surface_tree(&wl);
            for (popup, _) in PopupManager::popups_for_surface(&wl) {
                self.az.leave_surface_tree(popup.wl_surface());
            }
        }
        crate::protocols::foreign_toplevel::window_closed(self, id);
        info!(id, "window closed");
        if self.lg.healthy() {
            self.lg_call((), |vt, st| (vt.window_unmapped)(st, id));
        } else {
            crate::fallback::window_unmapped(self, id);
        }
        self.az.window_outputs_dirty = true;
    }

    /// Queues redraws for whatever a surface belongs to.
    fn redraw_for_surface(&mut self, root: &WlSurface) {
        if let Some(id) = self.az.window_for_surface(root) {
            self.redraw_window_now(id);
            return;
        }
        let outs: Vec<Output> = self
            .az
            .outputs
            .iter()
            .filter(|o| layer_map_for_output(o).layer_for_surface(root, WindowSurfaceType::ALL).is_some())
            .cloned()
            .collect();
        for o in outs {
            self.az.queue_redraw(&o);
        }
    }

    fn commit_layer(&mut self, surface: &WlSurface) {
        type LayerLayout = (
            smithay::utils::Size<i32, Logical>,
            Option<smithay::utils::Size<i32, Logical>>,
            Anchor,
            ExclusiveZone,
            i32,
            i32,
            i32,
            i32,
            Layer,
        );
        struct LastLayerLayout(Mutex<Option<LayerLayout>>);

        let Some(output) = self
            .az
            .outputs
            .iter()
            .find(|o| layer_map_for_output(o).layer_for_surface(surface, WindowSurfaceType::TOPLEVEL).is_some())
            .cloned()
        else {
            return;
        };
        let surface_size = with_renderer_surface_state(surface, |s| s.surface_size()).flatten();
        let (initial_sent, layout, unchanged) = with_states(surface, |s| {
            let sent =
                s.data_map.get::<LayerSurfaceData>().map(|d| d.lock().unwrap().initial_configure_sent).unwrap_or(true);
            let cur = *s.cached_state.get::<LayerSurfaceCachedState>().current();
            let layout = (
                cur.size,
                surface_size,
                cur.anchor,
                cur.exclusive_zone,
                cur.margin.top,
                cur.margin.right,
                cur.margin.bottom,
                cur.margin.left,
                cur.layer,
            );
            s.data_map.insert_if_missing_threadsafe(|| LastLayerLayout(Mutex::new(None)));
            let unchanged = s.data_map.get::<LastLayerLayout>().is_some_and(|l| *l.0.lock().unwrap() == Some(layout));
            (sent, layout, unchanged)
        });
        // A restarted shell's surface, drawn, replaces the old shell's.
        if self.az.children.handover.is_some()
            && with_renderer_surface_state(surface, |s| s.buffer().is_some()).unwrap_or(false)
        {
            self.shell_handover_layer(&output, surface);
        }
        let deskbar_before = self.az.out.get(&output).and_then(|o| o.deskbar_geometry);
        let mut map = layer_map_for_output(&output);
        let existing_geo =
            map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL).and_then(|l| map.layer_geometry(l));
        let before = map.non_exclusive_zone();
        let rearranged = if initial_sent && unchanged && existing_geo.is_some() {
            false
        } else {
            map.arrange();
            with_states(surface, |s| {
                if let Some(last) = s.data_map.get::<LastLayerLayout>() {
                    *last.0.lock().unwrap() = Some(layout);
                }
            });
            true
        };
        let after = map.non_exclusive_zone();
        if !initial_sent && let Some(layer) = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL) {
            layer.layer_surface().send_configure();
        }
        drop(map);
        if rearranged {
            // Smithay's LayerMap::arrange() unconditionally enters popups on
            // the layer's output; reconcile them to their exact render origins.
            self.az.refresh_layer_popups(&output);
        } else if let Some(geo) = existing_geo {
            let origin = self.az.output_geometry(&output).loc + geo.loc;
            self.az.update_surface_tree_outputs(surface, origin, true);
        }
        let deskbar_after = self.az.deskbar_rect(&output);
        if let Some(o) = self.az.out.get_mut(&output) {
            o.deskbar_geometry = deskbar_after;
        }
        if before != after || deskbar_before != deskbar_after {
            // The Deskbar reserves no exclusive zone, but its arrival or
            // size change also changes where windows can fit.
            self.az.window_outputs_dirty = true;
            crate::outputs::outputs_changed(&mut self.az);
            if !self.shell_restart_holds_layout() {
                self.lg_call((), |vt, st| (vt.usable_area_changed)(st, &output));
            }
        }
        self.update_keyboard_focus();
        self.az.queue_redraw(&output);
    }

    fn commit_misc(&mut self, surface: &WlSurface) {
        // The pointer's own surface, a drag icon or a lock surface.
        use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
        if let CursorImageStatus::Surface(s) = &self.az.cursor_status
            && s == surface
        {
            with_states(surface, |states| {
                if let Some(attrs) = states.data_map.get::<CursorImageSurfaceData>() {
                    let delta = states.cached_state.get::<SurfaceAttributes>().current().buffer_delta.take();
                    if let Some(d) = delta {
                        attrs.lock().unwrap().hotspot -= d;
                    }
                }
            });
            if let Some(o) = self.az.active_output() {
                self.az.queue_redraw(&o);
            }
        }
        if self.az.dnd_icon.as_ref() == Some(surface) {
            // The icon moves by its offsets (wl_surface.offset, or attach's x
            // and y before version 5) relative to the pointer.
            let delta = with_states(surface, |states| {
                states.cached_state.get::<SurfaceAttributes>().current().buffer_delta.take()
            });
            if let Some(d) = delta {
                self.az.dnd_offset += d;
            }
            if let Some(o) = self.az.active_output() {
                self.az.queue_redraw(&o);
            }
        }
        let lock_out: Option<Output> = self
            .az
            .out
            .iter()
            .find(|(_, o)| o.lock_surface.as_ref().is_some_and(|l| l.wl_surface() == surface))
            .map(|(o, _)| o.clone());
        if let Some(o) = lock_out {
            self.az.queue_redraw(&o);
        }
    }

    /// Fits a popup on its root's output, by its positioner's constraint
    /// adjustments: popups may go anywhere on the output, not only over
    /// their parent.
    fn unconstrain_popup(&self, popup: &PopupSurface) {
        let kind = PopupKind::Xdg(popup.clone());
        let Ok(root) = find_popup_root_surface(&kind) else { return };
        let Some((origin, Some(output), _)) = self.az.popup_root(&root) else { return };
        let mut target: Rectangle<i32, Logical> = self.az.output_geometry(&output);
        target.loc -= origin;
        target.loc -= get_popup_toplevel_coords(&kind);
        popup.with_pending_state(|s| {
            s.geometry = s.positioner.get_unconstrained_geometry(target);
        });
    }
}

impl State {
    /// Hands a client's request about its toplevel to the logic (without
    /// one, the recovery path does what it can).
    pub fn toplevel_request(&mut self, id: WinId, req: ToplevelRequest) {
        if self.lg.healthy() {
            self.lg_call((), |vt, st| (vt.toplevel_request)(st, id, req));
        } else {
            crate::fallback::toplevel_request(self, id, req);
        }
    }
}

pub fn toplevel_ids(t: &ToplevelSurface) -> (String, String) {
    with_states(t.wl_surface(), |s| {
        let d = s.data_map.get::<XdgToplevelSurfaceData>().unwrap().lock().unwrap();
        (d.app_id.clone().unwrap_or_default(), d.title.clone().unwrap_or_default())
    })
}

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.az.xdg_shell
    }

    fn client_pong(&mut self, client: smithay::wayland::shell::xdg::ShellClient) {
        crate::recovery::ping::pong(&client);
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let window = Window::new_wayland_window(surface);
        self.az.unmapped.push(Unmapped { window, wants_csd: true });
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.az.popups.cleanup();
        self.unconstrain_popup(&surface);
        self.az.popup_order.push(PopupKind::from(surface.clone()));
        if let Err(e) = self.az.popups.track_popup(PopupKind::from(surface)) {
            warn!("tracking a popup: {e}");
        }
    }

    fn reposition_request(&mut self, surface: PopupSurface, positioner: PositionerState, token: u32) {
        surface.with_pending_state(|s| {
            s.geometry = positioner.get_geometry();
            s.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    fn move_request(&mut self, surface: ToplevelSurface, seat: WlSeat, serial: Serial) {
        let Some(id) = self.az.window_for_surface(surface.wl_surface()) else { return };
        let Some(seat) = Seat::<State>::from_resource(&seat) else { return };
        self.toplevel_request(id, ToplevelRequest::Move { seat, serial });
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        seat: WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        let Some(id) = self.az.window_for_surface(surface.wl_surface()) else { return };
        let Some(seat) = Seat::<State>::from_resource(&seat) else { return };
        self.toplevel_request(id, ToplevelRequest::Resize { seat, serial, edges });
    }

    fn grab(&mut self, surface: PopupSurface, seat: WlSeat, serial: Serial) {
        let Some(seat) = Seat::<State>::from_resource(&seat) else { return };
        let kind = PopupKind::Xdg(surface.clone());
        let Ok(root) = find_popup_root_surface(&kind) else {
            debug!(target: "aizome::focus", "popup grab without a parent");
            surface.send_popup_done();
            return;
        };
        // The lock and exclusive layer surfaces keep the keyboard: other
        // menus don't open over them.
        if let Some(t) = self.az.exclusive_keyboard_target()
            && t.as_ref() != Some(&root)
        {
            debug!(target: "aizome::focus", "popup grab refused: another surface has the keyboard exclusively");
            surface.send_popup_done();
            return;
        }
        // A grabbing popup of a toplevel or layer surface starts a new
        // chain of menus: one already open closes (rather than the client
        // getting an error for not nesting it), and one smithay has closed
        // lets go of the keyboard.
        if surface.get_parent_surface().as_ref() == Some(&root) {
            self.dismiss_popup_grab();
        }
        let mut grab = match self.az.popups.grab_popup(Focus(root.clone()), kind, &seat, serial) {
            Ok(g) => g,
            Err(e) => {
                debug!(target: "aizome::focus", "popup grab refused: {e:?}");
                return;
            }
        };
        debug!(target: "aizome::focus", root = ?root.id(), "popup grab");
        // Refused or not, decided before anything changes: a refused grab
        // leaves the keyboard and the pointer as they were.
        let keyboard = seat.get_keyboard();
        let pointer = seat.get_pointer();
        let chain = [serial, grab.previous_serial().unwrap_or(serial)];
        let keyboard_taken = keyboard.as_ref().is_some_and(|k| k.is_grabbed() && !chain.iter().any(|&s| k.has_grab(s)));
        // An input method holds the keyboard while a text field has it
        // (ibus does). A menu of the client typed into or pointed at (the
        // field's context menu), or of a layer surface (the shell's, for a
        // binding: it could take the keys outright anyway), opens over that
        // grab and leaves it be; the menu takes the keyboard once the input
        // method lets go (`check_popup_grab`).
        let over_input_method = keyboard_taken && seat.input_method().keyboard_grabbed() && {
            let same_client = |f: Option<Focus>| f.is_some_and(|f| f.0.id().same_client_as(&root.id()));
            get_role(&root) == Some(LAYER_SURFACE_ROLE)
                || same_client(keyboard.as_ref().and_then(|k| k.current_focus()))
                || same_client(pointer.as_ref().and_then(|p| p.current_focus()))
        };
        if keyboard_taken && !over_input_method {
            debug!(target: "aizome::focus", "popup grab refused: another grab has the keyboard");
            grab.ungrab(PopupUngrabStrategy::All);
            return;
        }
        if pointer.as_ref().is_some_and(|p| p.is_grabbed() && !chain.iter().any(|&s| p.has_grab(s))) {
            debug!(target: "aizome::focus", "popup grab refused: another grab has the pointer");
            grab.ungrab(PopupUngrabStrategy::All);
            return;
        }
        if let Some(keyboard) = keyboard {
            keyboard.set_focus(self, grab.current_grab(), serial);
            if !over_input_method {
                keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
            }
        }
        if let Some(pointer) = pointer {
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, PointerFocusMode::Keep);
        }
        self.az.popup_grab = Some(crate::focus::PopupGrabbed { grab, root, dismissed: false });
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        match self.az.window_for_surface(surface.wl_surface()) {
            Some(id) => self.toplevel_request(id, ToplevelRequest::Maximize(true)),
            None => {
                if surface.is_initial_configure_sent() {
                    surface.send_configure();
                }
            }
        }
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.az.window_for_surface(surface.wl_surface()) {
            self.toplevel_request(id, ToplevelRequest::Maximize(false));
        }
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, output: Option<WlOutput>) {
        let target = output.as_ref().and_then(Output::from_resource).filter(|o| self.az.outputs.contains(o));
        match self.az.window_for_surface(surface.wl_surface()) {
            Some(id) => self.toplevel_request(id, ToplevelRequest::Fullscreen { on: true, output: target }),
            None => {
                // Games commonly request fullscreen before their first commit.
                // Agree on its state and size in the first configure, then carry
                // that state into the window manager when its buffer arrives.
                // Recovery has no fullscreen layout policy, just as it declines
                // requests for already mapped windows. Don't promise a state
                // that fallback placement cannot provide.
                if self.lg.healthy() {
                    let target = target.or_else(|| self.az.active_output()).or_else(|| self.az.primary_output());
                    let size = target.map(|o| self.az.output_geometry(&o).size);
                    surface.with_pending_state(|s| {
                        s.states.set(xdg_toplevel::State::Fullscreen);
                        s.fullscreen_output = output;
                        s.size = size;
                        s.bounds = size;
                    });
                }
                if surface.is_initial_configure_sent() {
                    surface.send_configure();
                }
            }
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.az.window_for_surface(surface.wl_surface()) {
            self.toplevel_request(id, ToplevelRequest::Fullscreen { on: false, output: None });
        } else {
            surface.with_pending_state(|s| {
                s.states.unset(xdg_toplevel::State::Fullscreen);
                s.fullscreen_output = None;
                s.size = None;
            });
            if surface.is_initial_configure_sent() {
                self.lg_call((), |vt, st| (vt.first_configure)(st, &surface));
                surface.send_configure();
            }
        }
    }

    fn minimize_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.az.window_for_surface(surface.wl_surface()) {
            self.toplevel_request(id, ToplevelRequest::Minimize);
        }
    }

    fn show_window_menu(
        &mut self,
        surface: ToplevelSurface,
        _seat: WlSeat,
        _serial: Serial,
        location: Point<i32, Logical>,
    ) {
        if let Some(id) = self.az.window_for_surface(surface.wl_surface()) {
            self.toplevel_request(id, ToplevelRequest::WindowMenu(location));
        }
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.az.window_for_surface(surface.wl_surface()) {
            self.unmap_window(id);
            crate::recovery::windows_changed(self);
        }
        self.az.unmapped.retain(|u| u.window.toplevel().is_some_and(|t| t != &surface));
        // Its surface may get another toplevel, which isn't this one.
        crate::protocols::toplevel_tag::clear(&surface);
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        self.az.popups.cleanup();
        self.az.leave_surface_tree(surface.wl_surface());
        // Popups show anywhere on their output.
        self.az.queue_redraw_all();
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.az.window_for_surface(surface.wl_surface()) {
            let (app_id, _) = toplevel_ids(&surface);
            self.toplevel_request(id, ToplevelRequest::AppIdChanged(app_id));
            self.redraw_window_now(id);
        }
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.az.window_for_surface(surface.wl_surface()) {
            let (_, title) = toplevel_ids(&surface);
            self.toplevel_request(id, ToplevelRequest::TitleChanged(title));
            self.redraw_window_now(id);
        }
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.az.window_for_surface(surface.wl_surface()) {
            let parent = surface.parent().and_then(|p| self.az.window_for_surface(&p));
            self.toplevel_request(id, ToplevelRequest::ParentChanged(parent));
        }
    }
}

impl XdgDecorationHandler for State {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        // Aizome prefers to draw the frame.
        toplevel.with_pending_state(|s| s.decoration_mode = Some(DecorationMode::ServerSide));
        if let Some(u) = self.az.unmapped.iter_mut().find(|u| u.window.toplevel() == Some(&toplevel)) {
            u.wants_csd = false;
        }
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: DecorationMode) {
        // Clients that insist draw their own; they get the tab only.
        toplevel.with_pending_state(|s| s.decoration_mode = Some(mode));
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|s| s.decoration_mode = Some(DecorationMode::ServerSide));
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }
}

impl WlrLayerShellHandler for State {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.az.layer_shell
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        let output = output.as_ref().and_then(Output::from_resource).or_else(|| self.az.active_output());
        let Some(output) = output else {
            surface.send_close();
            return;
        };
        // In a shell restart the old shell opens nothing more: the new one
        // replaces what it shows, and a surface it opened again (its
        // Deskbar, closed for the new one's) would hold the restart open.
        if self.of_retiring_shell(surface.wl_surface()) {
            debug!(namespace, "the old shell's layer surface, in a restart: closed");
            surface.send_close();
            return;
        }
        debug!(namespace, output = output.name(), "layer surface");
        // A client that destroys the surface with its role (in one go, as
        // Sidestep does) takes its buffer away before the role's end is
        // heard: the last frame is kept as the surface goes (this hook runs
        // before the one that lets the buffer go, added at its first commit).
        smithay::wayland::compositor::add_destruction_hook(surface.wl_surface(), |st: &mut State, s: &WlSurface| {
            st.ghost_on_destroy(s)
        });
        let mut map = layer_map_for_output(&output);
        if let Err(e) = map.map_layer(&LayerSurface::new(surface, namespace)) {
            warn!("mapping a layer surface: {e}");
        }
    }

    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        self.unconstrain_popup(&popup);
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let found = self.az.outputs.iter().find_map(|o| {
            let map = layer_map_for_output(o);
            let layer = map.layers().find(|l| l.layer_surface() == &surface).cloned();
            layer.map(|l| (o.clone(), l))
        });
        if let Some((output, layer)) = found {
            // Its last frame, for the logic to move away (not while a
            // restarted shell takes over: its own surface is already up).
            if !self.shell_restart_holds_layout() {
                self.keep_ghost(&output, &layer);
            }
            let deskbar_before = self.az.out.get(&output).and_then(|o| o.deskbar_geometry);
            let mut map = layer_map_for_output(&output);
            let before = map.non_exclusive_zone();
            map.unmap_layer(&layer);
            let after = map.non_exclusive_zone();
            drop(map);
            if self.az.layer_focus.as_ref() == Some(surface.wl_surface()) {
                self.az.layer_focus = None;
            }
            let deskbar_after = self.az.deskbar_rect(&output);
            if let Some(o) = self.az.out.get_mut(&output) {
                o.deskbar_geometry = deskbar_after;
            }
            if before != after || deskbar_before != deskbar_after {
                crate::outputs::outputs_changed(&mut self.az);
                if !self.shell_restart_holds_layout() {
                    self.lg_call((), |vt, st| (vt.usable_area_changed)(st, &output));
                }
            }
            self.update_keyboard_focus();
            self.az.queue_redraw(&output);
        }
    }
}

impl SessionLockHandler for State {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.az.session_lock
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        info!("locking the session");
        self.az.lock = LockState::Locking(confirmation, Instant::now());
        self.az.queue_redraw_all();
        self.update_keyboard_focus();
        self.az.ipc.emit(&Event::LockStateChanged { locked: true });
    }

    fn unlock(&mut self) {
        info!("unlocking the session");
        self.az.lock = LockState::Unlocked;
        for o in self.az.out.values_mut() {
            o.lock_surface = None;
        }
        self.az.queue_redraw_all();
        self.update_keyboard_focus();
        self.az.ipc.emit(&Event::LockStateChanged { locked: false });
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let Some(output) = Output::from_resource(&output) else { return };
        let geo = self.az.output_geometry(&output);
        surface.with_pending_state(|s| {
            s.size = Some((geo.size.w as u32, geo.size.h as u32).into());
        });
        surface.send_configure();
        if let Some(o) = self.az.out.get_mut(&output) {
            o.lock_surface = Some(surface);
        }
        self.update_keyboard_focus();
        self.az.queue_redraw(&output);
    }
}

impl State {
    /// Confirms a pending lock once every output has drawn a frame since.
    pub fn check_lock(&mut self) {
        let LockState::Locking(_, since) = &self.az.lock else { return };
        let since = *since;
        let drawn = self.az.out.values().all(|o| !o.powered || o.last_frame.is_some_and(|t| t > since));
        if drawn {
            if let LockState::Locking(locker, _) = std::mem::take(&mut self.az.lock) {
                locker.lock();
            }
            self.az.lock = LockState::Locked;
        }
    }
}

delegate_compositor!(State);
delegate_xdg_shell!(State);
delegate_xdg_decoration!(State);
delegate_layer_shell!(State);
delegate_session_lock!(State);

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::reexports::wayland_server::Display;

    // Null resources have no client to notify when the last clone drops.
    fn attachment() -> (WlSurface, Buffer) {
        let display = Display::<()>::new().unwrap();
        let surface = WlSurface::from_id(&display.handle(), ObjectId::null()).unwrap();
        let buffer = WlBuffer::from_id(&display.handle(), ObjectId::null()).unwrap();
        (surface, Buffer::with_implicit(buffer))
    }

    #[test]
    fn pixman_checks_reattachments_until_gles_holds_are_gone() {
        let mut releases = ShmReleases::default();
        let (surface, shown) = attachment();
        assert!(releases.needs_tracking(false));
        releases.held.entry(shown.id()).or_default().active.insert(surface.id(), shown.clone());
        assert!(releases.needs_tracking(true), "the first pixman commit must still check for a GLES hold");
        assert!(releases.end_use(&surface, &shown, true));
        assert!(!releases.needs_tracking(true));
    }

    #[test]
    fn detached_hold_survives_an_uncopied_reuse_on_the_same_surface() {
        let mut releases = ShmReleases::default();
        let (surface, shown) = attachment();
        releases.held.entry(shown.id()).or_default().active.insert(surface.id(), shown.clone());
        assert!(releases.end_use(&surface, &shown, false));
        // A later attachment of the same wl_buffer was skipped. Its release
        // is still owed even though a detached clone exists for this pair.
        let skipped = Buffer::with_implicit((*shown).clone());
        assert!(!releases.end_use(&surface, &skipped, true));
        let holds = &releases.held[&shown.id()];
        assert!(holds.active.is_empty());
        assert_eq!(holds.detached.len(), 1);
    }

    #[test]
    fn only_the_last_destroyed_buffer_waits_for_dispatch_to_finish() {
        let mut releases = ShmReleases::default();
        // Two destroys in a single dispatch. The second buffer also had
        // a detached attachment.
        for count in 1..=2 {
            let (surface, buffer) = attachment();
            let holds = releases.held.entry(buffer.id()).or_default();
            holds.active.insert(surface.id(), buffer.clone());
            holds.detached = vec![buffer.clone(); count - 1];
            releases.retire(&buffer);
            assert!(releases.held.is_empty());
            let retired = releases.retired.as_ref().unwrap();
            assert_eq!(retired.active.len() + retired.detached.len(), count);
        }
        releases.finish_dispatch();
        assert!(releases.retired.is_none());
    }
}

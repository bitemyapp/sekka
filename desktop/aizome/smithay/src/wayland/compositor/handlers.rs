use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

use wayland_server::{
    backend::{ObjectId, WeakHandle},
    protocol::{
        wl_callback::{self, WlCallback},
        wl_compositor::{self, WlCompositor},
        wl_region::{self, WlRegion},
        wl_subcompositor::{self, WlSubcompositor},
        wl_subsurface::{self, WlSubsurface},
        wl_surface::{self, WlSurface},
    },
    DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, ResourceData, WEnum,
};

use crate::utils::{
    alive_tracker::{AliveTracker, IsAlive},
    Client, Logical, Point,
};

use super::{
    cache::Cacheable,
    tree::{Location, PrivateSurfaceData, SetParentError},
    BufferAssignment, CompositorHandler, CompositorState, Damage, Rectangle, RectangleKind, RegionAttributes,
    SurfaceAttributes,
};

use tracing::trace;

#[cfg(test)]
#[path = "topology_tests.rs"]
mod topology_tests;

/*
 * wl_compositor
 */

impl<D> GlobalDispatch<WlCompositor, (), D> for CompositorState
where
    D: GlobalDispatch<WlCompositor, ()>,
    D: Dispatch<WlCompositor, ()>,
    D: Dispatch<WlSurface, SurfaceUserData>,
    D: Dispatch<WlRegion, RegionUserData>,
    D: CompositorHandler,
    D: 'static,
{
    fn bind(
        _state: &mut D,
        _handle: &DisplayHandle,
        _client: &wayland_server::Client,
        resource: New<WlCompositor>,
        _global_data: &(),
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(resource, ());
    }
}

impl<D> Dispatch<WlCompositor, (), D> for CompositorState
where
    D: Dispatch<WlCompositor, ()>,
    D: Dispatch<WlSurface, SurfaceUserData>,
    D: Dispatch<WlRegion, RegionUserData>,
    D: CompositorHandler,
    D: 'static,
{
    fn request(
        state: &mut D,
        _client: &wayland_server::Client,
        _resource: &WlCompositor,
        request: wl_compositor::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            wl_compositor::Request::CreateSurface { id } => {
                trace!(id = ?id, "Creating a new wl_surface");

                let surface = data_init.init(
                    id,
                    SurfaceUserData {
                        inner: PrivateSurfaceData::new(),
                        alive_tracker: Default::default(),
                        user_state_type: (std::any::TypeId::of::<D>(), std::any::type_name::<D>()),
                    },
                );

                state.compositor_state().surfaces.push(surface.clone());

                state.new_surface(&surface);
            }
            wl_compositor::Request::CreateRegion { id } => {
                trace!(id = ?id, "Creating a new wl_region");

                data_init.init(
                    id,
                    RegionUserData {
                        inner: Default::default(),
                    },
                );
            }
            _ => unreachable!(),
        }
    }
}

/*
 * wl_surface
 */

impl Cacheable for SurfaceAttributes {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        SurfaceAttributes {
            buffer: self.buffer.take().map(|assignment| match assignment {
                BufferAssignment::NewBuffer(buffer) => BufferAssignment::NewBuffer(buffer.commit()),
                BufferAssignment::Removed => BufferAssignment::Removed,
            }),
            buffer_delta: self.buffer_delta.take(),
            buffer_scale: self.buffer_scale,
            buffer_transform: self.buffer_transform,
            damage: std::mem::take(&mut self.damage),
            opaque_region: self.opaque_region.clone(),
            input_region: self.input_region.clone(),
            frame_callbacks: std::mem::take(&mut self.frame_callbacks),
            client_scale: self.client_scale,
        }
    }
    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        if self.buffer.is_some() {
            into.buffer = self.buffer;
        }
        into.buffer_delta = self.buffer_delta;
        into.buffer_scale = self.buffer_scale;
        into.buffer_transform = self.buffer_transform;
        into.damage.extend(self.damage);
        into.opaque_region = self.opaque_region;
        into.input_region = self.input_region;
        into.frame_callbacks.extend(self.frame_callbacks);
        into.client_scale = self.client_scale;
    }
}

/// User data for WlSurface
#[derive(Debug)]
pub struct SurfaceUserData {
    pub(crate) inner: Mutex<PrivateSurfaceData>,
    alive_tracker: AliveTracker,
    pub(super) user_state_type: (std::any::TypeId, &'static str),
}

impl<D> Dispatch<WlSurface, SurfaceUserData, D> for CompositorState
where
    D: Dispatch<WlSurface, SurfaceUserData>,
    D: Dispatch<WlCallback, ()>,
    D: CompositorHandler,
    D: 'static,
{
    fn request(
        state: &mut D,
        client: &wayland_server::Client,
        surface: &WlSurface,
        request: wl_surface::Request,
        _data: &SurfaceUserData,
        handle: &DisplayHandle,
        data_init: &mut wayland_server::DataInit<'_, D>,
    ) {
        match request {
            wl_surface::Request::Attach { buffer, x, y } => {
                let offset: Point<i32, Client> = (x, y).into();
                let offset = (x != 0 || y != 0).then_some(offset);

                // If version predates 5 just use the offset
                // Otherwise error out and use None
                let offset = if surface.version() < 5 {
                    offset
                } else {
                    if offset.is_some() {
                        surface.post_error(
                            wl_surface::Error::InvalidOffset,
                            "Passing non-zero x,y is protocol violation since versions 5",
                        );
                    }

                    None
                };

                let client_scale = state.client_compositor_state(client).client_scale();
                let offset = offset.map(|p| p.to_f64().to_logical(client_scale).to_i32_round());

                PrivateSurfaceData::with_states(surface, |states| {
                    let mut guard = states.cached_state.get::<SurfaceAttributes>();
                    let pending = guard.pending();

                    // Let's set the offset here in case it is supported and non-zero
                    if offset.is_some() {
                        pending.buffer_delta = offset;
                    }

                    pending.buffer = Some(match buffer {
                        Some(buffer) => BufferAssignment::NewBuffer(super::AttachedBuffer::pending(buffer)),
                        None => BufferAssignment::Removed,
                    })
                });
            }
            wl_surface::Request::Damage { x, y, width, height } => {
                let client_scale = state.client_compositor_state(client).client_scale();
                PrivateSurfaceData::with_states(surface, |states| {
                    states
                        .cached_state
                        .get::<SurfaceAttributes>()
                        .pending()
                        .damage
                        .push(Damage::Surface(
                            Rectangle::<i32, Client>::new((x, y).into(), (width, height).into())
                                .to_f64()
                                .to_logical(client_scale)
                                .to_i32_round(),
                        ));
                });
            }
            wl_surface::Request::Frame { callback } => {
                let callback = data_init.init(callback, ());

                PrivateSurfaceData::with_states(surface, |states| {
                    states
                        .cached_state
                        .get::<SurfaceAttributes>()
                        .pending()
                        .frame_callbacks
                        .push(callback.clone());
                });
            }
            wl_surface::Request::SetOpaqueRegion { region } => {
                let attributes = region.map(|r| {
                    let attributes_mutex = &r.data::<RegionUserData>().unwrap().inner;
                    attributes_mutex.lock().unwrap().clone()
                });
                PrivateSurfaceData::with_states(surface, |states| {
                    states
                        .cached_state
                        .get::<SurfaceAttributes>()
                        .pending()
                        .opaque_region = attributes;
                });
            }
            wl_surface::Request::SetInputRegion { region } => {
                let attributes = region.map(|r| {
                    let attributes_mutex = &r.data::<RegionUserData>().unwrap().inner;
                    attributes_mutex.lock().unwrap().clone()
                });
                PrivateSurfaceData::with_states(surface, |states| {
                    states
                        .cached_state
                        .get::<SurfaceAttributes>()
                        .pending()
                        .input_region = attributes;
                });
            }
            wl_surface::Request::Commit => {
                let client_scale = state.client_compositor_state(client).client_scale();
                PrivateSurfaceData::with_states(surface, |states| {
                    states
                        .cached_state
                        .get::<SurfaceAttributes>()
                        .pending()
                        .client_scale = client_scale;
                });

                PrivateSurfaceData::invoke_pre_commit_hooks(state, handle, surface);

                PrivateSurfaceData::commit(surface, handle, state);
            }
            wl_surface::Request::SetBufferTransform { transform } => {
                if let WEnum::Value(transform) = transform {
                    PrivateSurfaceData::with_states(surface, |states| {
                        states
                            .cached_state
                            .get::<SurfaceAttributes>()
                            .pending()
                            .buffer_transform = transform;
                    });
                }
            }
            wl_surface::Request::SetBufferScale { scale } => {
                if scale >= 1 {
                    PrivateSurfaceData::with_states(surface, |states| {
                        states
                            .cached_state
                            .get::<SurfaceAttributes>()
                            .pending()
                            .buffer_scale = scale;
                    });
                } else {
                    surface.post_error(wl_surface::Error::InvalidScale, "Scale must be positive");
                }
            }
            wl_surface::Request::DamageBuffer { x, y, width, height } => {
                if width < 0 || height < 0 {
                    return;
                }

                PrivateSurfaceData::with_states(surface, |states| {
                    states
                        .cached_state
                        .get::<SurfaceAttributes>()
                        .pending()
                        .damage
                        .push(Damage::Buffer(Rectangle::new(
                            (x, y).into(),
                            (width, height).into(),
                        )))
                });
            }
            wl_surface::Request::Offset { x, y } => {
                let client_scale = state.client_compositor_state(client).client_scale();
                PrivateSurfaceData::with_states(surface, |states| {
                    states
                        .cached_state
                        .get::<SurfaceAttributes>()
                        .pending()
                        .buffer_delta = Some(
                        Point::<i32, Client>::from((x, y))
                            .to_f64()
                            .to_logical(client_scale)
                            .to_i32_round(),
                    );
                });
            }
            wl_surface::Request::Destroy => {
                // Our destructor already handles it.
            }
            _ => unreachable!(),
        }
    }

    fn destroyed(
        state: &mut D,
        _client_id: wayland_server::backend::ClientId,
        surface: &WlSurface,
        data: &SurfaceUserData,
    ) {
        // We let the destruction hooks run first and then tell the compositor handler the surface was
        // destroyed.
        data.alive_tracker.destroy_notify();
        state.destroyed(surface);

        // Remove the surface after the callback is invoked.
        state
            .compositor_state()
            .surfaces
            .retain(|s| s.id() != surface.id());
        PrivateSurfaceData::cleanup(state, data, surface);
    }
}

impl IsAlive for WlSurface {
    #[inline]
    fn alive(&self) -> bool {
        let data: &SurfaceUserData = self.data().unwrap();
        data.alive_tracker.alive()
    }
}

/*
 * wl_region
 */

/// User data of WlRegion
#[derive(Debug)]
pub struct RegionUserData {
    pub(crate) inner: Mutex<RegionAttributes>,
}

impl<D> Dispatch<WlRegion, RegionUserData, D> for CompositorState
where
    D: Dispatch<WlRegion, RegionUserData>,
    D: CompositorHandler,
{
    fn request(
        state: &mut D,
        client: &wayland_server::Client,
        _resource: &WlRegion,
        request: wl_region::Request,
        data: &RegionUserData,
        _dhandle: &DisplayHandle,
        _init: &mut wayland_server::DataInit<'_, D>,
    ) {
        let mut guard = data.inner.lock().unwrap();
        let client_scale = state.client_compositor_state(client).client_scale();

        match request {
            wl_region::Request::Add { x, y, width, height } => guard.rects.push((
                RectangleKind::Add,
                Rectangle::<i32, Client>::new((x, y).into(), (width, height).into())
                    .to_f64()
                    .to_logical(client_scale)
                    .to_i32_round(),
            )),
            wl_region::Request::Subtract { x, y, width, height } => guard.rects.push((
                RectangleKind::Subtract,
                Rectangle::<i32, Client>::new((x, y).into(), (width, height).into())
                    .to_f64()
                    .to_logical(client_scale)
                    .to_i32_round(),
            )),
            wl_region::Request::Destroy => {
                // all is handled by our destructor
            }
            _ => unreachable!(),
        }
    }
}

/*
 * wl_subcompositor
 */

impl<D> GlobalDispatch<WlSubcompositor, (), D> for CompositorState
where
    D: GlobalDispatch<WlSubcompositor, ()>,
    D: Dispatch<WlSubcompositor, ()>,
    D: Dispatch<WlSubsurface, SubsurfaceUserData>,
    D: CompositorHandler,
    D: 'static,
{
    fn bind(
        _state: &mut D,
        _handle: &DisplayHandle,
        _client: &wayland_server::Client,
        resource: New<WlSubcompositor>,
        _global_data: &(),
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(resource, ());
    }
}

impl<D> Dispatch<WlSubcompositor, (), D> for CompositorState
where
    D: Dispatch<WlSubcompositor, ()>,
    D: Dispatch<WlSubsurface, SubsurfaceUserData>,
    D: CompositorHandler,
    D: 'static,
{
    fn request(
        state: &mut D,
        _client: &wayland_server::Client,
        subcompositor: &WlSubcompositor,
        request: wl_subcompositor::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            wl_subcompositor::Request::GetSubsurface { id, surface, parent } => {
                let subsurface = match PrivateSurfaceData::set_parent(&surface, &parent, || {
                    data_init.init(
                        id,
                        SubsurfaceUserData {
                            surface: surface.clone(),
                        },
                    )
                }) {
                    Ok(role) => role,
                    Err(SetParentError::AlreadyHasRole) => {
                        subcompositor.post_error(
                            wl_subcompositor::Error::BadSurface,
                            "Surface already has a role or a wl_subsurface object.",
                        );
                        return;
                    }
                    Err(SetParentError::BadParent) => {
                        subcompositor.post_error(
                            wl_subcompositor::Error::BadParent,
                            "A subsurface parent must not be itself or one of its descendants.",
                        );
                        return;
                    }
                };

                super::with_states(&surface, |states| {
                    states.data_map.insert_if_missing_threadsafe(SubsurfaceState::new);
                    states
                        .data_map
                        .get::<SubsurfaceState>()
                        .unwrap()
                        .sync
                        .store(true, Ordering::Release);
                });
                super::with_states(&parent, |states| {
                    let mut order = states.cached_state.get::<ChildOrder>();
                    let pending = order.pending();
                    pending.children.push(Some(SubsurfaceHandle::new(&subsurface)));
                    pending.changed = true;
                });

                state.new_subsurface(&surface, &parent);
            }
            wl_subcompositor::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

/*
 * wl_subsurface
 */

/// User data of WlSubsurface
#[derive(Debug)]
pub struct SubsurfaceUserData {
    surface: WlSurface,
}

impl SubsurfaceUserData {
    /// Returns the surface for this subsurface (not to be confused with the parent surface).
    pub fn surface(&self) -> &WlSurface {
        &self.surface
    }
}
/// The cached state associated with a subsurface
///
/// Position belongs to the parent's applied commit. Committing this type's
/// pending value through the child's ordinary cache does not change it;
/// `wl_subsurface.set_position` records the update on the parent instead.
/// Compositors read [`CachedState::current`](super::cache::CachedState::current)
/// for the applied location. Applying the parent's position snapshot writes
/// that current value directly; writing pending state is not an API for
/// setting a client's subsurface position.
#[derive(Debug)]
pub struct SubsurfaceCachedState {
    /// Location of the top-left corner of this subsurface
    /// relative to its parent coordinate space
    pub location: Point<i32, Logical>,
}

impl Default for SubsurfaceCachedState {
    fn default() -> Self {
        SubsurfaceCachedState {
            location: (0, 0).into(),
        }
    }
}

impl Cacheable for SubsurfaceCachedState {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        Self {
            location: self.location,
        }
    }

    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        into.location = self.location;
    }
}

// Positions belong to the parent's commit, independently of the child's
// synchronization mode. Key by the role object so a destroyed/recreated
// subsurface cannot inherit an old position from a delayed parent commit.
#[derive(Default)]
pub(super) struct ChildPositions(HashMap<SubsurfaceHandle, Point<i32, Logical>>);

impl Cacheable for ChildPositions {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        std::mem::take(self)
    }

    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        if into.0.is_empty() {
            *into = self;
        } else {
            into.0.extend(self.0);
        }
    }
}

impl ChildPositions {
    pub(super) fn apply(parent: &WlSurface, states: &super::SurfaceData) {
        if !states.cached_state.has::<Self>() {
            return;
        }
        let positions = std::mem::take(&mut states.cached_state.get::<Self>().current().0);
        for (role, location) in positions {
            let Some(data) = role.upgrade_data() else { continue };
            let child = data.udata.surface();
            // During a destruction callback the backend may still resolve
            // the old role, but its parent link has already been removed.
            if PrivateSurfaceData::subsurface_parent(child, &role.id).as_ref() != Some(parent) {
                continue;
            }
            PrivateSurfaceData::with_states(child, |state| {
                state
                    .cached_state
                    .get::<SubsurfaceCachedState>()
                    .current()
                    .location = location;
            });
        }
    }
}

// A weak reference to a Smithay-owned subsurface resource. Resolving data
// through the backend validates its generation and liveness in one lookup.
#[derive(Clone)]
pub(super) struct SubsurfaceHandle {
    pub(super) id: ObjectId,
    handle: WeakHandle,
}

impl SubsurfaceHandle {
    fn new(role: &WlSubsurface) -> Self {
        Self {
            id: role.id(),
            handle: role.handle().clone(),
        }
    }

    pub(super) fn upgrade_data(&self) -> Option<Arc<ResourceData<WlSubsurface, SubsurfaceUserData>>> {
        let data = self.handle.upgrade()?.get_object_data_any(self.id.clone()).ok()?;
        Some(
            data.downcast::<ResourceData<WlSubsurface, SubsurfaceUserData>>()
                .unwrap_or_else(|_| panic!("Smithay subsurface resource data has an unexpected type")),
        )
    }
}

// Like wayland_server::Weak, keys use the generational object identity.
// Each order/position cache belongs to one parent on the same display.
impl PartialEq for SubsurfaceHandle {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}
impl Eq for SubsurfaceHandle {}
impl std::hash::Hash for SubsurfaceHandle {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(&self.id, state);
    }
}

// The parent's applied order controls visibility and stacking. The live
// parent links are used separately to construct commit dependencies.
pub(super) struct ChildOrder {
    pub(super) children: Vec<Option<SubsurfaceHandle>>,
    changed: bool,
}

impl Default for ChildOrder {
    fn default() -> Self {
        Self {
            children: vec![None],
            changed: false,
        }
    }
}

impl Cacheable for ChildOrder {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        if std::mem::take(&mut self.changed) {
            Self {
                children: self.children.clone(),
                changed: true,
            }
        } else {
            Self {
                children: Vec::new(),
                changed: false,
            }
        }
    }

    fn merge_into(mut self, into: &mut Self, _dh: &DisplayHandle) {
        if self.changed {
            // A blocked parent snapshot can outlive role destruction. Do
            // not restore its historical weak entries when it finally applies.
            self.children.retain(|entry| {
                entry.as_ref().is_none_or(|entry| {
                    entry.upgrade_data().is_some_and(|data| {
                        PrivateSurfaceData::subsurface_parent(data.udata.surface(), &entry.id).is_some()
                    })
                })
            });
            *into = self;
        }
    }
}

// Unlink both association and visible metadata through the same teardown
// path, even when a client destroys the surface before its role object.
pub(super) fn remove_child_metadata(
    role_id: &wayland_server::backend::ObjectId,
    states: &super::SurfaceData,
) {
    // Remove this exact generation. Other dead roles retire their own
    // entries in their destruction callbacks; traversal checks backend
    // liveness until then, and applying a delayed snapshot prunes dead roles.
    let keep = |id: &ObjectId| id != role_id;
    let mut order = states.cached_state.get::<ChildOrder>();
    let pending = order.pending();
    let previous = pending.children.len();
    pending
        .children
        .retain(|entry| entry.as_ref().is_none_or(|entry| keep(&entry.id)));
    pending.changed |= pending.children.len() != previous;
    order
        .current()
        .children
        .retain(|entry| entry.as_ref().is_none_or(|entry| keep(&entry.id)));
    if states.cached_state.has::<ChildPositions>() {
        let mut positions = states.cached_state.get::<ChildPositions>();
        positions.pending().0.retain(|role, _| keep(&role.id));
        positions.current().0.retain(|role, _| keep(&role.id));
    }
}

impl ChildOrder {
    pub(super) fn reorder(
        &mut self,
        surface: &WlSurface,
        to: Location,
        relative: &WlSurface,
        parent: &WlSurface,
    ) -> Result<(), ()> {
        if surface == relative {
            return Err(());
        }
        let index_of = |needle: &WlSurface| {
            self.children.iter().position(|entry| match entry {
                None => needle == parent,
                Some(entry) => entry
                    .upgrade_data()
                    .is_some_and(|data| data.udata.surface() == needle),
            })
        };
        let mine = index_of(surface).ok_or(())?;
        let mut other = index_of(relative).ok_or(())?;
        let child = self.children.remove(mine);
        if mine < other {
            other -= 1;
        }
        let index = match to {
            Location::Before => other,
            Location::After => other + 1,
        };
        self.children.insert(index, child);
        self.changed = true;
        Ok(())
    }
}

pub(crate) struct SubsurfaceState {
    pub(crate) sync: AtomicBool,
}

impl SubsurfaceState {
    fn new() -> SubsurfaceState {
        SubsurfaceState {
            sync: AtomicBool::new(true),
        }
    }
}

/// Check if a (sub)surface is effectively sync
pub fn is_effectively_sync(surface: &wl_surface::WlSurface) -> bool {
    let Some(parent) = PrivateSurfaceData::get_parent(surface) else {
        return false;
    };
    let is_direct_sync = PrivateSurfaceData::with_states(surface, |state| {
        state
            .data_map
            .get::<SubsurfaceState>()
            .map(|s| s.sync.load(Ordering::Acquire))
            .unwrap_or(false)
    });
    if is_direct_sync {
        return true;
    }
    is_effectively_sync(&parent)
}

impl<D> Dispatch<WlSubsurface, SubsurfaceUserData, D> for CompositorState
where
    D: Dispatch<WlSubsurface, SubsurfaceUserData>,
    D: CompositorHandler,
    D: 'static,
{
    fn request(
        state: &mut D,
        client: &wayland_server::Client,
        subsurface: &WlSubsurface,
        request: wl_subsurface::Request,
        data: &SubsurfaceUserData,
        dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        // A historical interface cannot change a newer association. An
        // orphan still owns its interface and retains normal request rules.
        if !PrivateSurfaceData::owns_subsurface(&data.surface, subsurface) {
            return;
        }
        match request {
            wl_subsurface::Request::SetPosition { x, y } => {
                let client_scale = state.client_compositor_state(client).client_scale();
                let Some(parent) = PrivateSurfaceData::get_parent(&data.surface) else {
                    return;
                };
                let location = Point::<i32, Client>::from((x, y))
                    .to_f64()
                    .to_logical(client_scale)
                    .to_i32_round();
                PrivateSurfaceData::with_states(&parent, |state| {
                    state
                        .cached_state
                        .get::<ChildPositions>()
                        .pending()
                        .0
                        .insert(SubsurfaceHandle::new(subsurface), location);
                })
            }
            wl_subsurface::Request::PlaceAbove { sibling } => {
                if let Err(()) = PrivateSurfaceData::reorder(&data.surface, Location::After, &sibling) {
                    subsurface.post_error(
                        wl_subsurface::Error::BadSurface,
                        "Provided surface is not a sibling or parent.",
                    )
                }
            }
            wl_subsurface::Request::PlaceBelow { sibling } => {
                if let Err(()) = PrivateSurfaceData::reorder(&data.surface, Location::Before, &sibling) {
                    subsurface.post_error(
                        wl_subsurface::Error::BadSurface,
                        "Provided surface is not a sibling or parent.",
                    )
                }
            }
            wl_subsurface::Request::SetSync => PrivateSurfaceData::with_states(&data.surface, |state| {
                state
                    .data_map
                    .get::<SubsurfaceState>()
                    .unwrap()
                    .sync
                    .store(true, Ordering::Release);
            }),
            wl_subsurface::Request::SetDesync => {
                let was_sync = PrivateSurfaceData::with_states(&data.surface, |state| {
                    state
                        .data_map
                        .get::<SubsurfaceState>()
                        .unwrap()
                        .sync
                        .swap(false, Ordering::AcqRel)
                });
                if was_sync && !is_effectively_sync(&data.surface) {
                    PrivateSurfaceData::desynchronize(&data.surface, dh, state);
                }
            }
            wl_subsurface::Request::Destroy => {
                // Our destructor already handles it
            }
            _ => unreachable!(),
        }
    }

    fn destroyed(
        state: &mut D,
        _client_id: wayland_server::backend::ClientId,
        object: &WlSubsurface,
        data: &SubsurfaceUserData,
    ) {
        if !PrivateSurfaceData::unset_subsurface(&data.surface, object) {
            return;
        }
        PrivateSurfaceData::with_states(&data.surface, |state| {
            state
                .data_map
                .get::<SubsurfaceState>()
                .unwrap()
                .sync
                .store(false, Ordering::Release);

            let mut guard = state.cached_state.get::<SubsurfaceCachedState>();
            *guard.pending() = Default::default();
            *guard.current() = Default::default();
        });
        if let Some(handle) = data.surface.handle().upgrade() {
            PrivateSurfaceData::desynchronize(&data.surface, &handle.into(), state);
        }
    }
}

impl<D> Dispatch<WlCallback, (), D> for CompositorState
where
    D: Dispatch<WlCallback, ()>,
    D: CompositorHandler,
    D: 'static,
{
    fn request(
        _state: &mut D,
        _client: &wayland_server::Client,
        _subsurface: &WlCallback,
        _request: wl_callback::Request,
        _data: &(),
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
    }
}

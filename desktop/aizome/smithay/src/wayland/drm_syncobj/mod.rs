//! DRM syncobj protocol
//!
//! This module implement the `linux-drm-syncobj-v1` protocol, used to support
//! explicit sync.
//!
//! Currently, the implementation here assumes acquire fences are already signalled
//! when the surface transaction is ready. Use [`DrmSyncPointBlocker`].
//!
//! The server should only expose the protocol if [`supports_syncobj_eventfd`] returns
//! `true`. Or it won't be possible to create the blocker. This is similar to other
//! implementations.
//!
//! Release fences are signalled after all committed uses of the same
//! `wl_buffer` finish, including cached attachments and references to
//! [`Buffer`][crate::backend::renderer::utils::Buffer].
//!
//! ```no_run
//! # use smithay::delegate_drm_syncobj;
//! # use smithay::wayland::drm_syncobj::*;
//!
//! pub struct State {
//!     syncobj_state: Option<DrmSyncobjState>,
//! }
//!
//! impl DrmSyncobjHandler for State {
//!     fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState> {
//!         self.syncobj_state.as_mut()
//!     }
//! }
//!
//! # let mut display = wayland_server::Display::<State>::new().unwrap();
//! # let display_handle = display.handle();
//! # let import_device = todo!();
//! let syncobj_state = if supports_syncobj_eventfd(&import_device) {
//!     Some(DrmSyncobjState::new::<State>(&display_handle, import_device))
//! } else {
//!     None
//! };
//!
//! delegate_drm_syncobj!(State);
//! ```

use std::{
    cell::RefCell,
    os::unix::io::AsFd,
    sync::{Arc, Weak},
};
use tracing::warn;
use wayland_protocols::wp::linux_drm_syncobj::v1::server::{
    wp_linux_drm_syncobj_manager_v1::{self, WpLinuxDrmSyncobjManagerV1},
    wp_linux_drm_syncobj_surface_v1::{self, WpLinuxDrmSyncobjSurfaceV1},
    wp_linux_drm_syncobj_timeline_v1::{self, WpLinuxDrmSyncobjTimelineV1},
};
use wayland_server::{
    backend::GlobalId, protocol::wl_surface::WlSurface, Client, DataInit, Dispatch, DisplayHandle,
    GlobalDispatch, New, Resource, Weak as WlWeak,
};

use super::{
    compositor::{self, with_states, BufferAssignment, Cacheable, SurfaceAttributes},
    dmabuf::get_dmabuf,
};
use crate::backend::drm::DrmDeviceFd;

mod sync_point;
pub use sync_point::*;

#[cfg(test)]
pub(crate) fn test_point(timeline: &DrmTimeline, point: u64) -> DrmSyncPoint {
    DrmSyncPoint {
        timeline: timeline.clone(),
        point,
    }
}

/// Test if DRM device supports `syncobj_eventfd`.
// Similar to test used in Mutter
pub fn supports_syncobj_eventfd(device: &DrmDeviceFd) -> bool {
    // Pass device as palceholder for eventfd as well, since `drm_ffi` requires
    // a valid fd.
    match drm_ffi::syncobj::eventfd(device.as_fd(), 0, 0, device.as_fd(), false) {
        Ok(_) => unreachable!(),
        Err(err) => err.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Handler trait for DRM syncobj protocol.
pub trait DrmSyncobjHandler {
    /// Returns a mutable reference to the [`DrmSyncobjState`] delegate type
    fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState>;
}

/// Data associated with a drm syncobj global
#[allow(missing_debug_implementations)]
pub struct DrmSyncobjGlobalData {
    filter: Box<dyn for<'c> Fn(&'c Client) -> bool + Send + Sync>,
}

/// Pending DRM syncobj sync point state
#[derive(Debug, Default)]
pub struct DrmSyncobjCachedState {
    /// Timeline point signaled when buffer is ready to read
    pub acquire_point: Option<DrmSyncPoint>,
    /// Timeline point to be signaled when server is done with buffer
    pub release_point: Option<DrmSyncPoint>,
    buffer: BufferReleaseOwnership,
}

impl compositor::MergeReleasePoint for DrmSyncPoint {
    fn merge_same_timeline(&mut self, other: &Self) -> bool {
        if self.timeline != other.timeline {
            return false;
        }
        self.point = self.point.max(other.point);
        true
    }
}

#[derive(Debug, Default)]
enum BufferReleaseOwnership {
    #[default]
    // No attachment change. Newly set points still have no committed owner.
    Pending,
    // A precommit hook has identified the buffer, but no commit owns it yet.
    Prepared(wayland_server::protocol::wl_buffer::WlBuffer),
    // An implicit attachment or NULL replaces any unconsumed explicit state.
    Replaced,
    Committed(wayland_server::protocol::wl_buffer::WlBuffer),
}

// This state and its hooks belong to the wl_surface. Destroying or recreating
// its protocol add-on must not orphan committed points or attachment tracking.
#[derive(Debug, Default)]
struct SyncobjSurfaceState {
    object: RefCell<Option<WpLinuxDrmSyncobjSurfaceV1>>,
}

impl DrmSyncobjCachedState {
    pub(crate) fn take_points(
        &mut self,
        buffer: &wayland_server::protocol::wl_buffer::WlBuffer,
    ) -> (Option<DrmSyncPoint>, Option<DrmSyncPoint>) {
        if !matches!(&self.buffer, BufferReleaseOwnership::Committed(owned)
            if owned.id() == buffer.id() && owned.handle().same_backend(buffer.handle()))
        {
            // A point belongs only to its committed attachment. Discarding a
            // mismatched state releases its original buffer through Drop.
            *self = Self::default();
            return (None, None);
        }
        // Identity is only needed while this state owns its release point.
        // The renderer's attachment takes over that ownership now.
        self.buffer = BufferReleaseOwnership::Pending;
        (self.acquire_point.take(), self.release_point.take())
    }
}

impl Drop for DrmSyncobjCachedState {
    fn drop(&mut self) {
        if let BufferReleaseOwnership::Committed(buffer) = &self.buffer {
            if let Some(release_point) = self.release_point.take() {
                compositor::defer_buffer_release(buffer, release_point);
            }
        }
        // Points set since the last commit may be discarded. Signaling one
        // could otherwise advance a timeline still used by an earlier commit.
    }
}

impl Cacheable for DrmSyncobjCachedState {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        Self {
            acquire_point: self.acquire_point.take(),
            release_point: self.release_point.take(),
            buffer: match std::mem::take(&mut self.buffer) {
                BufferReleaseOwnership::Prepared(buffer) => BufferReleaseOwnership::Committed(buffer),
                other => other,
            },
        }
    }

    fn merge_into(mut self, into: &mut Self, _dh: &DisplayHandle) {
        if !matches!(self.buffer, BufferReleaseOwnership::Pending) {
            // The replaced state drops its unconsumed release point. Points
            // moved into a renderer buffer remain owned by that buffer.
            std::mem::swap(into, &mut self);
        }
    }
}

/// Delegate type for a `wp_linux_drm_syncobj_manager_v1` global
#[derive(Debug)]
pub struct DrmSyncobjState {
    global: GlobalId,
    import_device: DrmDeviceFd,
    known_timelines: Vec<Weak<DrmTimelineInner>>,
}

impl DrmSyncobjState {
    /// Create a new `wp_linux_drm_syncobj_manager_v1` global
    ///
    /// The `import_device` will be used to import the syncobj fds, and wait on them.
    pub fn new<D>(display: &DisplayHandle, import_device: DrmDeviceFd) -> Self
    where
        D: GlobalDispatch<WpLinuxDrmSyncobjManagerV1, DrmSyncobjGlobalData>,
        D: 'static,
    {
        Self::new_with_filter::<D, _>(display, import_device, |_| true)
    }

    /// Create a new `wp_linuxdrm_syncobj_manager_v1` global with a client filter
    ///
    /// The `import_device` will be used to import the syncobj fds, and wait on them.
    pub fn new_with_filter<D, F>(display: &DisplayHandle, import_device: DrmDeviceFd, filter: F) -> Self
    where
        D: GlobalDispatch<WpLinuxDrmSyncobjManagerV1, DrmSyncobjGlobalData>,
        D: 'static,
        F: for<'c> Fn(&'c Client) -> bool + Send + Sync + 'static,
    {
        let global = display.create_global::<D, WpLinuxDrmSyncobjManagerV1, DrmSyncobjGlobalData>(
            1,
            DrmSyncobjGlobalData {
                filter: Box::new(filter),
            },
        );

        Self {
            global,
            import_device,
            known_timelines: Vec::new(),
        }
    }

    /// Sets a new `import_device` to import the syncobj fds and wait on them.
    ///
    /// Note: This will not update already existing timeline objects,
    /// which will continue to use the previous device.
    pub fn update_device(&mut self, import_device: DrmDeviceFd) {
        for timeline in self.known_timelines.iter().filter_map(Weak::upgrade) {
            if let Err(err) = timeline.update_device(&import_device) {
                warn!(?err, "Failed to update existing timeline");
            }
        }
        self.import_device = import_device;
    }

    /// Destroys the state and returns the `GlobalId` for compositors to disable/destroy.
    ///
    /// Note: This will cause any future timeline import to raise a protocol error for
    /// clients that have bound this protocol until [`DrmSyncobjHandler::drm_syncobj_state`] returns `Some` again.
    pub fn into_global(self) -> GlobalId {
        for timeline in self.known_timelines.iter().filter_map(Weak::upgrade) {
            timeline.invalidate();
        }
        self.global
    }
}

impl<D> GlobalDispatch<WpLinuxDrmSyncobjManagerV1, DrmSyncobjGlobalData, D> for DrmSyncobjState
where
    D: Dispatch<WpLinuxDrmSyncobjManagerV1, ()>,
{
    fn bind(
        _state: &mut D,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<WpLinuxDrmSyncobjManagerV1>,
        _global_data: &DrmSyncobjGlobalData,
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init::<_, _>(resource, ());
    }

    fn can_view(client: Client, global_data: &DrmSyncobjGlobalData) -> bool {
        (global_data.filter)(&client)
    }
}

fn commit_hook<D: DrmSyncobjHandler>(_data: &mut D, _dh: &DisplayHandle, surface: &WlSurface) {
    compositor::with_states(surface, |states| {
        let mut cached = states.cached_state.get::<SurfaceAttributes>();
        let attrs = cached.pending();
        let new_buffer = attrs.buffer.as_ref().and_then(|buffer| match buffer {
            BufferAssignment::NewBuffer(buffer) => Some(buffer),
            _ => None,
        });
        let mut syncobj_cached = states.cached_state.get::<DrmSyncobjCachedState>();
        let pending = syncobj_cached.pending();
        if let Some(data) = states.data_map.get::<SyncobjSurfaceState>() {
            let mut object = data.object.borrow_mut();
            // Backend-initiated destruction may defer its callback until
            // after this commit has run. Retire pending state before use.
            if object.as_ref().is_some_and(|object| !object.is_alive()) {
                object.take();
                *pending = DrmSyncobjCachedState::default();
            }
            if let Some(syncobj_surface) = object.as_ref() {
                let error = if (pending.acquire_point.is_some() || pending.release_point.is_some())
                    && new_buffer.is_none()
                {
                    Some((
                        wp_linux_drm_syncobj_surface_v1::Error::NoBuffer,
                        "sync points without buffer".to_string(),
                    ))
                } else if pending.acquire_point.is_some() && pending.release_point.is_none() {
                    Some((
                        wp_linux_drm_syncobj_surface_v1::Error::NoReleasePoint,
                        "acquire point without release point".to_string(),
                    ))
                } else if pending.acquire_point.is_none()
                    && (pending.release_point.is_some() || new_buffer.is_some())
                {
                    Some((
                        wp_linux_drm_syncobj_surface_v1::Error::NoAcquirePoint,
                        "buffer or release point without acquire point".to_string(),
                    ))
                } else if let (Some(acquire), Some(release)) =
                    (pending.acquire_point.as_ref(), pending.release_point.as_ref())
                {
                    if acquire.timeline == release.timeline && release.point <= acquire.point {
                        Some((
                            wp_linux_drm_syncobj_surface_v1::Error::ConflictingPoints,
                            format!(
                                "release point {} is not greater than acquire point {}",
                                release.point, acquire.point
                            ),
                        ))
                    } else if new_buffer.is_some_and(|buffer| get_dmabuf(buffer).is_err()) {
                        Some((
                            wp_linux_drm_syncobj_surface_v1::Error::UnsupportedBuffer,
                            "sync points with non-dmabuf buffer".to_string(),
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some((code, message)) = error {
                    // post_error does not abort wl_surface.commit dispatch.
                    // Discard rejected points before cached state can promote
                    // their ownership or teardown can signal their release.
                    *pending = DrmSyncobjCachedState::default();
                    // Dispatch still commits the attachment change. Retire
                    // points owned by the replaced attachment as well.
                    if attrs.buffer.is_some() {
                        pending.buffer = BufferReleaseOwnership::Replaced;
                    }
                    syncobj_surface.post_error(code as u32, message);
                    return;
                }
            }
        }
        // Arm ownership only after validation succeeds. This surface hook
        // survives destruction of the protocol add-on: an implicit or NULL
        // replacement retires old state, while no attachment preserves it.
        pending.buffer = match (
            pending.release_point.as_ref(),
            pending.acquire_point.as_ref(),
            new_buffer,
        ) {
            (Some(_), Some(_), Some(buffer)) => BufferReleaseOwnership::Prepared((**buffer).clone()),
            _ if attrs.buffer.is_some() => BufferReleaseOwnership::Replaced,
            _ => BufferReleaseOwnership::Pending,
        };
    });
}

fn destruction_hook<D: DrmSyncobjHandler>(_data: &mut D, surface: &WlSurface) {
    compositor::with_states(surface, |states| {
        if let Some(data) = states.data_map.get::<SyncobjSurfaceState>() {
            data.object.borrow_mut().take();
        }
        let mut cached = states.cached_state.get::<DrmSyncobjCachedState>();
        *cached.pending() = DrmSyncobjCachedState::default();
        *cached.current() = DrmSyncobjCachedState::default();
        cached.discard_cached();
    });
}

impl<D> Dispatch<WpLinuxDrmSyncobjManagerV1, (), D> for DrmSyncobjState
where
    D: Dispatch<WpLinuxDrmSyncobjSurfaceV1, DrmSyncobjSurfaceData>,
    D: Dispatch<WpLinuxDrmSyncobjTimelineV1, DrmSyncobjTimelineData>,
    D: DrmSyncobjHandler,
{
    fn request(
        state: &mut D,
        _client: &Client,
        resource: &WpLinuxDrmSyncobjManagerV1,
        request: wp_linux_drm_syncobj_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            wp_linux_drm_syncobj_manager_v1::Request::GetSurface { id, surface } => {
                let (already_exists, install_cleanup) = with_states(&surface, |states| {
                    match states.data_map.get::<SyncobjSurfaceState>() {
                        Some(data) => {
                            let mut object = data.object.borrow_mut();
                            // The backend may process this request before a
                            // queued destroyed callback for the old add-on.
                            if object.as_ref().is_some_and(|object| !object.is_alive()) {
                                object.take();
                                *states.cached_state.get::<DrmSyncobjCachedState>().pending() =
                                    DrmSyncobjCachedState::default();
                            }
                            (object.is_some(), false)
                        }
                        None => (false, true),
                    }
                });
                if already_exists {
                    resource.post_error(
                        wp_linux_drm_syncobj_manager_v1::Error::SurfaceExists as u32,
                        "the surface already has a syncobj_surface object associated".to_string(),
                    );
                    return;
                }
                if install_cleanup {
                    compositor::add_pre_commit_hook::<D, _>(&surface, commit_hook);
                    compositor::add_destruction_hook::<D, _>(&surface, destruction_hook);
                }
                let syncobj_surface = data_init.init::<_, _>(
                    id,
                    DrmSyncobjSurfaceData {
                        surface: surface.downgrade(),
                    },
                );
                with_states(&surface, |states| {
                    *states
                        .data_map
                        .get_or_insert(SyncobjSurfaceState::default)
                        .object
                        .borrow_mut() = Some(syncobj_surface);
                });
            }
            wp_linux_drm_syncobj_manager_v1::Request::ImportTimeline { id, fd } => {
                if let Some(state) = state.drm_syncobj_state() {
                    match DrmTimeline::new(&state.import_device, fd) {
                        Ok(timeline) => {
                            state.known_timelines.push(Arc::downgrade(&timeline.0));
                            data_init.init::<_, _>(id, DrmSyncobjTimelineData { timeline });
                        }
                        Err(err) => {
                            resource.post_error(
                                wp_linux_drm_syncobj_manager_v1::Error::InvalidTimeline as u32,
                                format!("failed to import syncobj timeline: {}", err),
                            );
                        }
                    }
                } else {
                    resource.post_error(
                        wp_linux_drm_syncobj_manager_v1::Error::InvalidTimeline as u32,
                        "global orphaned",
                    )
                }
            }
            wp_linux_drm_syncobj_manager_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

/// Data attached to wp_linux_drm_syncobj_surface_v1 objects
#[derive(Debug)]
pub struct DrmSyncobjSurfaceData {
    surface: WlWeak<WlSurface>,
}

// Both client destructor requests and backend-initiated resource destruction
// retire only this add-on's pending state. Committed points belong to the
// wl_surface and keep their release ownership across add-on recreation.
fn clear_syncobj_surface(resource: &WpLinuxDrmSyncobjSurfaceV1, data: &DrmSyncobjSurfaceData) {
    let Ok(surface) = data.surface.upgrade() else {
        return;
    };
    with_states(&surface, |states| {
        let Some(data) = states.data_map.get::<SyncobjSurfaceState>() else {
            return;
        };
        let mut object = data.object.borrow_mut();
        if !object.as_ref().is_some_and(|object| {
            object.id() == resource.id() && object.handle().same_backend(resource.handle())
        }) {
            // A delayed callback for an old resource must not clear a new
            // add-on or the points it has set since recreation.
            return;
        }
        object.take();
        // Never signal uncommitted points: a later point could advance a
        // timeline still used by an earlier committed buffer.
        *states.cached_state.get::<DrmSyncobjCachedState>().pending() = DrmSyncobjCachedState::default();
    });
}

impl<D> Dispatch<WpLinuxDrmSyncobjSurfaceV1, DrmSyncobjSurfaceData, D> for DrmSyncobjState
where
    D: DrmSyncobjHandler,
{
    fn request(
        _state: &mut D,
        _client: &Client,
        resource: &WpLinuxDrmSyncobjSurfaceV1,
        request: wp_linux_drm_syncobj_surface_v1::Request,
        data: &DrmSyncobjSurfaceData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            wp_linux_drm_syncobj_surface_v1::Request::Destroy => {
                clear_syncobj_surface(resource, data);
            }
            wp_linux_drm_syncobj_surface_v1::Request::SetAcquirePoint {
                timeline,
                point_hi,
                point_lo,
            } => {
                let Ok(surface) = data.surface.upgrade() else {
                    resource.post_error(
                        wp_linux_drm_syncobj_surface_v1::Error::NoSurface,
                        "Set acquire point for destroyed surface.",
                    );
                    return;
                };

                let sync_point = DrmSyncPoint {
                    timeline: timeline
                        .data::<DrmSyncobjTimelineData>()
                        .unwrap()
                        .timeline
                        .clone(),
                    point: ((point_hi as u64) << 32) + (point_lo as u64),
                };
                with_states(&surface, |states| {
                    let mut cached = states.cached_state.get::<DrmSyncobjCachedState>();
                    let cached_state = cached.pending();
                    cached_state.acquire_point = Some(sync_point);
                });
            }
            wp_linux_drm_syncobj_surface_v1::Request::SetReleasePoint {
                timeline,
                point_hi,
                point_lo,
            } => {
                let Ok(surface) = data.surface.upgrade() else {
                    resource.post_error(
                        wp_linux_drm_syncobj_surface_v1::Error::NoSurface,
                        "Set release point for destroyed surface.",
                    );
                    return;
                };

                let sync_point = DrmSyncPoint {
                    timeline: timeline
                        .data::<DrmSyncobjTimelineData>()
                        .unwrap()
                        .timeline
                        .clone(),
                    point: ((point_hi as u64) << 32) + (point_lo as u64),
                };
                with_states(&surface, |states| {
                    let mut cached = states.cached_state.get::<DrmSyncobjCachedState>();
                    let cached_state = cached.pending();
                    cached_state.release_point = Some(sync_point);
                });
            }
            _ => unreachable!(),
        }
    }

    fn destroyed(
        _state: &mut D,
        _client: wayland_server::backend::ClientId,
        resource: &WpLinuxDrmSyncobjSurfaceV1,
        data: &DrmSyncobjSurfaceData,
    ) {
        clear_syncobj_surface(resource, data);
    }
}

/// Data attached to wp_linux_drm_syncobj_timeline_v1 objects
#[derive(Debug)]
pub struct DrmSyncobjTimelineData {
    timeline: DrmTimeline,
}

impl<D: DrmSyncobjHandler> Dispatch<WpLinuxDrmSyncobjTimelineV1, DrmSyncobjTimelineData, D>
    for DrmSyncobjState
{
    fn request(
        _state: &mut D,
        _client: &Client,
        _resource: &WpLinuxDrmSyncobjTimelineV1,
        request: wp_linux_drm_syncobj_timeline_v1::Request,
        _data: &DrmSyncobjTimelineData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            wp_linux_drm_syncobj_timeline_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }

    fn destroyed(
        state: &mut D,
        _client: wayland_server::backend::ClientId,
        _resource: &WpLinuxDrmSyncobjTimelineV1,
        data: &DrmSyncobjTimelineData,
    ) {
        if let Some(state) = state.drm_syncobj_state() {
            state
                .known_timelines
                .retain(|t| t.upgrade().is_some_and(|t| !Arc::ptr_eq(&t, &data.timeline.0)))
        }
    }
}

/// Macro to delegate implementation of the drm syncobj protocol to [`DrmSyncobjState`].
///
/// You must also implement [`DrmSyncobjHandler`] to use this.
#[macro_export]
macro_rules! delegate_drm_syncobj {
    ($(@<$( $lt:tt $( : $clt:tt $(+ $dlt:tt )* )? ),+>)? $ty: ty) => {
        $crate::reexports::wayland_server::delegate_global_dispatch!($(@< $( $lt $( : $clt $(+ $dlt )* )? ),+ >)? $ty: [
            $crate::reexports::wayland_protocols::wp::linux_drm_syncobj::v1::server::wp_linux_drm_syncobj_manager_v1::WpLinuxDrmSyncobjManagerV1: $crate::wayland::drm_syncobj::DrmSyncobjGlobalData
        ] => $crate::wayland::drm_syncobj::DrmSyncobjState);
        $crate::reexports::wayland_server::delegate_dispatch!($(@< $( $lt $( : $clt $(+ $dlt )* )? ),+ >)? $ty: [
            $crate::reexports::wayland_protocols::wp::linux_drm_syncobj::v1::server::wp_linux_drm_syncobj_manager_v1::WpLinuxDrmSyncobjManagerV1: ()
        ] => $crate::wayland::drm_syncobj::DrmSyncobjState);
        $crate::reexports::wayland_server::delegate_dispatch!($(@< $( $lt $( : $clt $(+ $dlt )* )? ),+ >)? $ty: [
            $crate::reexports::wayland_protocols::wp::linux_drm_syncobj::v1::server::wp_linux_drm_syncobj_surface_v1::WpLinuxDrmSyncobjSurfaceV1: $crate::wayland::drm_syncobj::DrmSyncobjSurfaceData
        ] => $crate::wayland::drm_syncobj::DrmSyncobjState);
        $crate::reexports::wayland_server::delegate_dispatch!($(@< $( $lt $( : $clt $(+ $dlt )* )? ),+ >)? $ty: [
            $crate::reexports::wayland_protocols::wp::linux_drm_syncobj::v1::server::wp_linux_drm_syncobj_timeline_v1::WpLinuxDrmSyncobjTimelineV1: $crate::wayland::drm_syncobj::DrmSyncobjTimelineData
        ] => $crate::wayland::drm_syncobj::DrmSyncobjState);
    }
}

#[cfg(test)]
mod release_tests {
    use std::{fs::OpenOptions, io::Write, os::unix::net::UnixStream};

    use drm::control::Device;
    use wayland_server::{backend::ClientData, protocol::wl_buffer::WlBuffer, Display};

    use super::*;
    use crate::{
        backend::{
            allocator::{
                dmabuf::{Dmabuf, DmabufFlags},
                Fourcc, Modifier,
            },
            renderer::utils::Buffer,
        },
        utils::DeviceFd,
        wayland::compositor::AttachedBuffer,
    };

    struct TestClient;
    impl ClientData for TestClient {}

    struct TestState;
    impl Dispatch<WlBuffer, Dmabuf> for TestState {
        fn request(
            _state: &mut Self,
            _client: &Client,
            _resource: &WlBuffer,
            _request: wayland_server::protocol::wl_buffer::Request,
            _data: &Dmabuf,
            _dh: &DisplayHandle,
            _data_init: &mut DataInit<'_, Self>,
        ) {
            unreachable!("test client sends no requests")
        }
    }

    // These tests only exercise ownership and real kernel timeline signaling;
    // they never import pixels or modeset. A render node with timeline support
    // is optional, while the generic tracker tests run on every build host.
    fn timeline() -> Option<(DrmDeviceFd, DrmTimeline)> {
        let timeline = find_timeline();
        assert!(
            timeline.is_some() || std::env::var("SMITHAY_TEST_REQUIRE_SYNCOBJ").as_deref() != Ok("1"),
            "SMITHAY_TEST_REQUIRE_SYNCOBJ=1 requires a render node with syncobj timeline support"
        );
        if timeline.is_none() {
            // No tracing subscriber is installed by libtest. Write directly
            // so device-free component runs visibly report their limits.
            let _ = writeln!(
                std::io::stderr().lock(),
                "SKIP syncobj test: no render node with timeline support"
            );
        }
        timeline
    }

    fn find_timeline() -> Option<(DrmDeviceFd, DrmTimeline)> {
        for entry in std::fs::read_dir("/dev/dri").ok()?.flatten() {
            if !entry.file_name().to_string_lossy().starts_with("renderD") {
                continue;
            }
            let Ok(file) = OpenOptions::new().read(true).write(true).open(entry.path()) else {
                continue;
            };
            let device = DrmDeviceFd::new(DeviceFd::from(std::os::fd::OwnedFd::from(file)));
            let Ok(handle) = device.create_syncobj(false) else {
                continue;
            };
            let imported = device
                .syncobj_to_fd(handle, false)
                .and_then(|fd| DrmTimeline::new(&device, fd));
            device.destroy_syncobj(handle).unwrap();
            if let Ok(timeline) = imported {
                if timeline.query_signalled_point().is_ok() {
                    return Some((device, timeline));
                }
            }
        }
        None
    }

    fn resource() -> (Display<TestState>, UnixStream, WlBuffer) {
        let display = Display::new().unwrap();
        let mut dh = display.handle();
        let (server, client) = UnixStream::pair().unwrap();
        let connection = dh.insert_client(server, Arc::new(TestClient)).unwrap();
        // Only the wl_buffer identity matters here. No renderer accesses this
        // descriptor, and the idle client does not parse the server-created ID.
        let mut builder = Dmabuf::builder((1, 1), Fourcc::Xrgb8888, Modifier::Linear, DmabufFlags::empty());
        builder.add_plane(std::fs::File::open("/dev/null").unwrap().into(), 0, 0, 4);
        let buffer = connection
            .create_resource::<WlBuffer, Dmabuf, TestState>(&dh, 1, builder.build().unwrap())
            .unwrap();
        (display, client, buffer)
    }

    fn point(timeline: &DrmTimeline, point: u64) -> DrmSyncPoint {
        DrmSyncPoint {
            timeline: timeline.clone(),
            point,
        }
    }

    #[test]
    fn discarded_later_point_waits_for_a_retained_renderer() {
        let Some((_device, timeline)) = timeline() else {
            return;
        };
        let (_display, _client, buffer) = resource();
        let rendered = Buffer::with_explicit(buffer.clone(), point(&timeline, 1), point(&timeline, 2));
        let retained = rendered.clone();
        drop(rendered);
        let unread = AttachedBuffer::pending(buffer.clone()).commit();
        let cached = DrmSyncobjCachedState {
            acquire_point: Some(point(&timeline, 3)),
            release_point: Some(point(&timeline, 4)),
            buffer: BufferReleaseOwnership::Committed(buffer),
        };
        drop((unread, cached));
        assert_eq!(timeline.query_signalled_point().unwrap(), 0);
        drop(retained);
        assert_eq!(timeline.query_signalled_point().unwrap(), 4);
    }

    #[test]
    fn repeated_explicit_uses_defer_every_point_until_idle() {
        let Some((_device, timeline)) = timeline() else {
            return;
        };
        let (_display, _client, buffer) = resource();
        let first = Buffer::with_explicit(buffer.clone(), point(&timeline, 1), point(&timeline, 2));
        let second = Buffer::with_explicit(buffer, point(&timeline, 3), point(&timeline, 4));
        drop(first);
        assert_eq!(timeline.query_signalled_point().unwrap(), 0);
        drop(second);
        assert_eq!(timeline.query_signalled_point().unwrap(), 4);
    }

    #[test]
    fn coalesced_explicit_points_signal_only_after_the_final_owner() {
        let Some((_first_device, first_timeline)) = timeline() else {
            return;
        };
        let Some((_second_device, second_timeline)) = timeline() else {
            return;
        };
        let (_display, _client, buffer) = resource();
        let mut current = Buffer::with_explicit(
            buffer.clone(),
            point(&first_timeline, 1),
            point(&first_timeline, 2),
        );
        for (timeline, release) in [
            (&first_timeline, 100),
            (&second_timeline, 50),
            (&first_timeline, 4),
            (&second_timeline, 500),
            (&first_timeline, 1_000),
            (&second_timeline, 10),
            (&first_timeline, 8),
        ] {
            let next = Buffer::with_explicit(buffer.clone(), point(timeline, 1), point(timeline, release));
            drop(std::mem::replace(&mut current, next));
            assert_eq!(first_timeline.query_signalled_point().unwrap(), 0);
            assert_eq!(second_timeline.query_signalled_point().unwrap(), 0);
        }
        drop(current);
        assert_eq!(first_timeline.query_signalled_point().unwrap(), 1_000);
        assert_eq!(second_timeline.query_signalled_point().unwrap(), 500);
    }

    #[test]
    fn discarded_unread_commit_signals_without_waiting_for_acquire() {
        let Some((_device, timeline)) = timeline() else {
            return;
        };
        let (_display, _client, buffer) = resource();
        let unread = AttachedBuffer::pending(buffer.clone()).commit();
        let mut pending = DrmSyncobjCachedState {
            acquire_point: Some(point(&timeline, 3)),
            release_point: Some(point(&timeline, 4)),
            buffer: BufferReleaseOwnership::Prepared(buffer),
        };
        let cached = pending.commit(&_display.handle());
        drop(cached);
        assert_eq!(timeline.query_signalled_point().unwrap(), 0);
        drop(unread);
        assert_eq!(timeline.query_signalled_point().unwrap(), 4);
    }

    #[test]
    fn transferring_points_releases_the_cached_resource_identity() {
        let Some((_device, timeline)) = timeline() else {
            return;
        };
        let (mut display, _client, buffer) = resource();
        let allocation = buffer.data::<Dmabuf>().unwrap().weak();
        let mut cached = DrmSyncobjCachedState {
            acquire_point: Some(point(&timeline, 1)),
            release_point: Some(point(&timeline, 2)),
            buffer: BufferReleaseOwnership::Committed(buffer.clone()),
        };
        let points = cached.take_points(&buffer);
        display
            .handle()
            .backend_handle()
            .destroy_object::<TestState>(&buffer.id())
            .unwrap();
        drop(buffer);
        display.dispatch_clients(&mut TestState).unwrap();
        drop(display);
        assert!(
            allocation.is_gone(),
            "consumed sync state retained the dead wl_buffer"
        );
        // State left current through a null-buffer commit owns no release point.
        drop(cached);
        assert_eq!(timeline.query_signalled_point().unwrap(), 0);
        drop(points);
    }

    fn assert_uncommitted_release_point_is_discarded(prepared: bool) {
        let Some((_device, timeline)) = timeline() else {
            return;
        };
        let (_display, _client, buffer) = resource();
        let rendered = Buffer::with_explicit(buffer.clone(), point(&timeline, 1), point(&timeline, 2));
        let pending = DrmSyncobjCachedState {
            acquire_point: Some(point(&timeline, 3)),
            release_point: Some(point(&timeline, 4)),
            buffer: if prepared {
                BufferReleaseOwnership::Prepared(buffer)
            } else {
                BufferReleaseOwnership::Pending
            },
        };
        drop(pending);
        assert_eq!(timeline.query_signalled_point().unwrap(), 0);
        drop(rendered);
        assert_eq!(timeline.query_signalled_point().unwrap(), 2);
    }

    #[test]
    fn pending_release_point_never_advances_a_retained_reader() {
        assert_uncommitted_release_point_is_discarded(false);
    }

    #[test]
    fn prepared_pending_release_point_is_discarded_without_signaling() {
        assert_uncommitted_release_point_is_discarded(true);
    }

    #[test]
    fn mismatched_buffer_cannot_take_explicit_points() {
        let Some((_device, timeline)) = timeline() else {
            return;
        };
        let (_display, _client, first) = resource();
        let second = first
            .client()
            .unwrap()
            .create_resource::<WlBuffer, _, TestState>(
                &_display.handle(),
                1,
                first.data::<Dmabuf>().unwrap().clone(),
            )
            .unwrap();
        let retained = Buffer::with_implicit(first.clone());
        let mut cached = DrmSyncobjCachedState {
            acquire_point: Some(point(&timeline, 3)),
            release_point: Some(point(&timeline, 4)),
            buffer: BufferReleaseOwnership::Committed(first),
        };
        let (acquire, release) = cached.take_points(&second);
        assert!(acquire.is_none() && release.is_none());
        assert_eq!(timeline.query_signalled_point().unwrap(), 0);
        drop(retained);
        assert_eq!(timeline.query_signalled_point().unwrap(), 4);
    }

    #[test]
    fn buffer_from_another_backend_cannot_take_explicit_points() {
        let Some((_device, timeline)) = timeline() else {
            return;
        };
        let (_first_display, _first_client, first) = resource();
        let (_second_display, _second_client, second) = resource();
        if !cfg!(feature = "use_system_lib") {
            assert_eq!(first.id(), second.id(), "exercise colliding Rust backend IDs");
        }
        let retained = Buffer::with_implicit(first.clone());
        let mut cached = DrmSyncobjCachedState {
            acquire_point: Some(point(&timeline, 3)),
            release_point: Some(point(&timeline, 4)),
            buffer: BufferReleaseOwnership::Committed(first),
        };
        let (acquire, release) = cached.take_points(&second);
        assert!(acquire.is_none() && release.is_none());
        assert_eq!(timeline.query_signalled_point().unwrap(), 0);
        drop(retained);
        assert_eq!(timeline.query_signalled_point().unwrap(), 4);
    }

    mod lifecycle {
        use super::*;
        use wayland_client::{
            protocol::{wl_callback, wl_compositor, wl_registry, wl_subcompositor, wl_surface},
            Connection, Dispatch as ClientDispatch, EventQueue, Proxy, QueueHandle,
        };
        use wayland_protocols::wp::linux_drm_syncobj::v1::client::{
            wp_linux_drm_syncobj_manager_v1 as client_manager,
            wp_linux_drm_syncobj_surface_v1 as client_sync,
            wp_linux_drm_syncobj_timeline_v1 as client_timeline,
        };

        #[derive(Default)]
        struct LifecycleClient(compositor::CompositorClientState);
        impl ClientData for LifecycleClient {}

        struct LifecycleState {
            compositor: compositor::CompositorState,
            surfaces: Vec<WlSurface>,
            dmabuf: crate::wayland::dmabuf::DmabufState,
            buffers: Vec<WlBuffer>,
            shm: crate::wayland::shm::ShmState,
            syncobj: Option<DrmSyncobjState>,
        }

        impl compositor::CompositorHandler for LifecycleState {
            fn compositor_state(&mut self) -> &mut compositor::CompositorState {
                &mut self.compositor
            }

            fn client_compositor_state<'a>(
                &self,
                client: &'a Client,
            ) -> &'a compositor::CompositorClientState {
                &client.get_data::<LifecycleClient>().unwrap().0
            }

            fn new_surface(&mut self, surface: &WlSurface) {
                self.surfaces.push(surface.clone());
            }

            fn commit(&mut self, _surface: &WlSurface) {}
        }

        impl DrmSyncobjHandler for LifecycleState {
            fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState> {
                self.syncobj.as_mut()
            }
        }

        impl crate::wayland::buffer::BufferHandler for LifecycleState {
            fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
        }

        impl crate::wayland::dmabuf::DmabufHandler for LifecycleState {
            fn dmabuf_state(&mut self) -> &mut crate::wayland::dmabuf::DmabufState {
                &mut self.dmabuf
            }
            fn dmabuf_imported(
                &mut self,
                _: &crate::wayland::dmabuf::DmabufGlobal,
                _: Dmabuf,
                notifier: crate::wayland::dmabuf::ImportNotifier,
            ) {
                // Accept metadata and real protocol identities without importing
                // pixels. The fixture file is never read by a graphics renderer.
                self.buffers.push(notifier.successful::<Self>().unwrap());
            }
        }

        impl crate::wayland::shm::ShmHandler for LifecycleState {
            fn shm_state(&self) -> &crate::wayland::shm::ShmState {
                &self.shm
            }
        }

        crate::delegate_shm!(LifecycleState);
        crate::delegate_single_pixel_buffer!(LifecycleState);
        crate::delegate_compositor!(LifecycleState);
        crate::delegate_drm_syncobj!(LifecycleState);
        crate::delegate_dmabuf!(LifecycleState);

        #[derive(Default)]
        struct Events {
            globals: Vec<(u32, String)>,
            synced: bool,
        }

        impl ClientDispatch<wl_registry::WlRegistry, ()> for Events {
            fn event(
                state: &mut Self,
                _registry: &wl_registry::WlRegistry,
                event: wl_registry::Event,
                _data: &(),
                _connection: &Connection,
                _qh: &QueueHandle<Self>,
            ) {
                if let wl_registry::Event::Global { name, interface, .. } = event {
                    state.globals.push((name, interface));
                }
            }
        }

        impl ClientDispatch<wl_callback::WlCallback, ()> for Events {
            fn event(
                state: &mut Self,
                _callback: &wl_callback::WlCallback,
                _event: wl_callback::Event,
                _data: &(),
                _connection: &Connection,
                _qh: &QueueHandle<Self>,
            ) {
                state.synced = true;
            }
        }

        wayland_client::delegate_noop!(Events: ignore wl_compositor::WlCompositor);
        wayland_client::delegate_noop!(Events: ignore wl_subcompositor::WlSubcompositor);
        wayland_client::delegate_noop!(Events: ignore wl_surface::WlSurface);
        wayland_client::delegate_noop!(Events: ignore wayland_client::protocol::wl_subsurface::WlSubsurface);
        wayland_client::delegate_noop!(Events: ignore client_manager::WpLinuxDrmSyncobjManagerV1);
        wayland_client::delegate_noop!(Events: ignore client_sync::WpLinuxDrmSyncobjSurfaceV1);
        wayland_client::delegate_noop!(Events: ignore client_timeline::WpLinuxDrmSyncobjTimelineV1);

        wayland_client::delegate_noop!(Events: ignore wayland_client::protocol::wl_buffer::WlBuffer);
        wayland_client::delegate_noop!(Events: ignore wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1);
        wayland_client::delegate_noop!(Events: ignore wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1);

        wayland_client::delegate_noop!(Events: ignore wayland_client::protocol::wl_shm::WlShm);
        wayland_client::delegate_noop!(Events: ignore wayland_client::protocol::wl_shm_pool::WlShmPool);
        wayland_client::delegate_noop!(Events: ignore wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1);

        struct ClientSession {
            connection: Connection,
            queue: EventQueue<Events>,
            events: Events,
        }

        impl ClientSession {
            fn roundtrip(
                &mut self,
                display: &mut Display<LifecycleState>,
                state: &mut LifecycleState,
            ) -> Result<(), wayland_client::DispatchError> {
                self.events.synced = false;
                self.connection.display().sync(&self.queue.handle(), ());
                self.connection.flush().unwrap();
                display.dispatch_clients(state).unwrap();
                display.flush_clients().unwrap();
                while !self.events.synced {
                    self.queue.blocking_dispatch(&mut self.events)?;
                }
                Ok(())
            }

            fn global(&self, interface: &str) -> u32 {
                self.events
                    .globals
                    .iter()
                    .find(|(_, name)| name == interface)
                    .unwrap()
                    .0
            }
        }

        struct Fixture {
            display: Display<LifecycleState>,
            state: LifecycleState,
            client: ClientSession,
            parent: wl_surface::WlSurface,
            child: wl_surface::WlSurface,
            subsurface: wayland_client::protocol::wl_subsurface::WlSubsurface,
            manager: client_manager::WpLinuxDrmSyncobjManagerV1,
            role: client_sync::WpLinuxDrmSyncobjSurfaceV1,
            server_child: WlSurface,
            server_buffer: WlBuffer,
            client_buffer: wayland_client::protocol::wl_buffer::WlBuffer,
            client_dmabuf:
                wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
            registry: wl_registry::WlRegistry,
            server_client_id: wayland_server::backend::ClientId,
        }

        impl Fixture {
            fn new() -> Self {
                Self::with_device(None)
            }

            fn with_device(device: Option<DrmDeviceFd>) -> Self {
                let mut display = Display::new().unwrap();
                let mut dh = display.handle();
                let mut state = LifecycleState {
                    compositor: compositor::CompositorState::new_v6::<LifecycleState>(&dh),
                    surfaces: Vec::new(),
                    dmabuf: crate::wayland::dmabuf::DmabufState::new(),
                    buffers: Vec::new(),
                    shm: crate::wayland::shm::ShmState::new::<LifecycleState>(&dh, []),
                    syncobj: device.map(|device| DrmSyncobjState::new::<LifecycleState>(&dh, device)),
                };
                crate::wayland::single_pixel_buffer::SinglePixelBufferState::new::<LifecycleState>(&dh);
                state.dmabuf.create_global::<LifecycleState>(
                    &dh,
                    [crate::backend::allocator::Format {
                        code: Fourcc::Xrgb8888,
                        modifier: Modifier::Linear,
                    }],
                );
                if state.syncobj.is_none() {
                    dh.create_global::<LifecycleState, WpLinuxDrmSyncobjManagerV1, _>(
                        1,
                        DrmSyncobjGlobalData {
                            filter: Box::new(|_| true),
                        },
                    );
                }
                let (server, socket) = UnixStream::pair().unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                    .unwrap();
                let server_client_id = dh
                    .insert_client(server, Arc::new(LifecycleClient::default()))
                    .unwrap()
                    .id();
                let connection = Connection::from_socket(socket).unwrap();
                let queue = connection.new_event_queue();
                let registry = connection.display().get_registry(&queue.handle(), ());
                let mut client = ClientSession {
                    connection,
                    queue,
                    events: Events::default(),
                };
                client.roundtrip(&mut display, &mut state).unwrap();
                let qh = client.queue.handle();
                let compositor: wl_compositor::WlCompositor =
                    registry.bind(client.global("wl_compositor"), 6, &qh, ());
                let subcompositor: wl_subcompositor::WlSubcompositor =
                    registry.bind(client.global("wl_subcompositor"), 1, &qh, ());
                let manager: client_manager::WpLinuxDrmSyncobjManagerV1 =
                    registry.bind(client.global("wp_linux_drm_syncobj_manager_v1"), 1, &qh, ());
                let parent = compositor.create_surface(&qh, ());
                let child = compositor.create_surface(&qh, ());
                let subsurface = subcompositor.get_subsurface(&child, &parent, &qh, ());
                let role = manager.get_surface(&child, &qh, ());
                client.roundtrip(&mut display, &mut state).unwrap();
                let server_child = state.surfaces[1].clone();
                let client_dmabuf: wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1 = registry.bind(client.global("zwp_linux_dmabuf_v1"), 3, &qh, ());
                let params = client_dmabuf.create_params(&qh, ());
                let file = tempfile::tempfile().unwrap();
                file.set_len(4).unwrap();
                params.add(file.as_fd(), 0, 0, 4, 0, 0);
                let client_buffer = params.create_immed(1, 1, Fourcc::Xrgb8888 as u32,
                    wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::Flags::empty(), &qh, ());
                client.roundtrip(&mut display, &mut state).unwrap();
                let server_buffer = state.buffers[0].clone();
                Self {
                    display,
                    state,
                    client,
                    parent,
                    child,
                    subsurface,
                    manager,
                    role,
                    server_child,
                    server_buffer,
                    client_buffer,
                    client_dmabuf,
                    registry,
                    server_client_id,
                }
            }

            fn roundtrip(&mut self) -> Result<(), wayland_client::DispatchError> {
                self.client.roundtrip(&mut self.display, &mut self.state)
            }

            fn import_timeline(
                &mut self,
                device: &DrmDeviceFd,
            ) -> (DrmTimeline, client_timeline::WpLinuxDrmSyncobjTimelineV1) {
                let handle = device.create_syncobj(false).unwrap();
                let fd = device.syncobj_to_fd(handle, false).unwrap();
                device.destroy_syncobj(handle).unwrap();
                let timeline = DrmTimeline::new(device, fd.try_clone().unwrap()).unwrap();
                let object = self
                    .manager
                    .import_timeline(fd.as_fd(), &self.client.queue.handle(), ());
                self.roundtrip().unwrap();
                (timeline, object)
            }

            fn set_client_points(
                &self,
                timeline: &client_timeline::WpLinuxDrmSyncobjTimelineV1,
                acquire: u64,
                release: u64,
            ) {
                self.role
                    .set_acquire_point(timeline, (acquire >> 32) as u32, acquire as u32);
                self.role
                    .set_release_point(timeline, (release >> 32) as u32, release as u32);
            }

            fn assert_client_destroyed(&mut self) {
                // Finish destructor callbacks queued by the fatal error.
                self.display.dispatch_clients(&mut self.state).unwrap();
                assert!(!self.server_child.is_alive());
                assert!(!crate::utils::IsAlive::alive(&self.server_child));
                assert!(self
                    .display
                    .handle()
                    .backend_handle()
                    .get_client_data(self.server_client_id.clone())
                    .is_err());
            }

            fn destroy_server_surface(&mut self) {
                // post_error normally destroys the client's objects during
                // dispatch. Finish that path if teardown is still queued.
                if self.server_child.is_alive() {
                    self.display
                        .handle()
                        .backend_handle()
                        .destroy_object::<LifecycleState>(&self.server_child.id())
                        .unwrap();
                }
                self.display.dispatch_clients(&mut self.state).unwrap();
                assert!(!self.server_child.is_alive());
            }

            fn recreate_role(&mut self) {
                self.role.destroy();
                self.role = self
                    .manager
                    .get_surface(&self.child, &self.client.queue.handle(), ());
                self.roundtrip().unwrap();
            }

            fn set_pending_points(&self, timeline: &DrmTimeline, acquire: bool) {
                with_states(&self.server_child, |states| {
                    let mut cached = states.cached_state.get::<DrmSyncobjCachedState>();
                    cached.pending().acquire_point = acquire.then(|| point(timeline, 3));
                    cached.pending().release_point = Some(point(timeline, 4));
                });
            }

            fn commit_child(
                &mut self,
                timeline: &DrmTimeline,
                acquire: bool,
            ) -> Result<(), wayland_client::DispatchError> {
                with_states(&self.server_child, |states| {
                    states.cached_state.get::<SurfaceAttributes>().pending().buffer = Some(
                        BufferAssignment::NewBuffer(AttachedBuffer::pending(self.server_buffer.clone())),
                    );
                });
                self.set_pending_points(timeline, acquire);
                self.child.commit();
                self.roundtrip()
            }
        }

        #[test]
        fn recreated_sync_object_validates_commits() {
            let Some((_device, timeline)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::new();
            fixture.recreate_role();
            assert!(fixture.commit_child(&timeline, false).is_err());
            let error = fixture.client.connection.protocol_error().unwrap();
            assert_eq!(error.object_id, fixture.role.id().protocol_id());
            assert_eq!(
                error.code,
                wp_linux_drm_syncobj_surface_v1::Error::NoAcquirePoint as u32
            );
        }

        #[test]
        fn recreated_sync_object_captures_committed_identity() {
            let Some((_device, timeline)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::new();
            fixture.recreate_role();
            fixture.commit_child(&timeline, true).unwrap();
            fixture.parent.commit();
            fixture.roundtrip().unwrap();
            with_states(&fixture.server_child, |states| {
                let mut cached = states.cached_state.get::<DrmSyncobjCachedState>();
                assert!(matches!(&cached.current().buffer,
                    BufferReleaseOwnership::Committed(buffer) if buffer == &fixture.server_buffer));
            });
        }

        #[test]
        fn cached_release_survives_sync_object_destruction() {
            let Some((_device, timeline)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::new();
            fixture.commit_child(&timeline, true).unwrap();
            fixture.role.destroy();
            fixture.roundtrip().unwrap();
            assert_eq!(timeline.query_signalled_point().unwrap(), 0);
            fixture.child.destroy();
            fixture.roundtrip().unwrap();
            assert!(!fixture.server_child.is_alive()); // retain dead handle through assertion
            assert_eq!(timeline.query_signalled_point().unwrap(), 4);
        }

        #[test]
        fn sync_object_destruction_discards_pending_points() {
            let Some((_device, timeline)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::new();
            let rendered = Buffer::with_explicit(
                fixture.server_buffer.clone(),
                point(&timeline, 1),
                point(&timeline, 2),
            );
            fixture.set_pending_points(&timeline, true);
            fixture.role.destroy();
            fixture.roundtrip().unwrap();
            assert_eq!(timeline.query_signalled_point().unwrap(), 0);
            drop(rendered);
            assert_eq!(timeline.query_signalled_point().unwrap(), 2);
        }
        fn apply_parent(fixture: &mut Fixture) {
            fixture.parent.commit();
            fixture.roundtrip().unwrap();
        }

        fn replace_attachment(fixture: &mut Fixture, buffer: Option<WlBuffer>) {
            with_states(&fixture.server_child, |states| {
                states.cached_state.get::<SurfaceAttributes>().pending().buffer = Some(match buffer {
                    Some(buffer) => BufferAssignment::NewBuffer(AttachedBuffer::pending(buffer)),
                    None => BufferAssignment::Removed,
                });
            });
            fixture.child.commit();
            fixture.roundtrip().unwrap();
        }

        fn new_dma(fixture: &mut Fixture) -> WlBuffer {
            let qh = fixture.client.queue.handle();
            let params = fixture.client_dmabuf.create_params(&qh, ());
            let file = tempfile::tempfile().unwrap();
            file.set_len(4).unwrap();
            params.add(file.as_fd(), 0, 0, 4, 0, 0);
            let _buffer = params.create_immed(
                1,
                1,
                Fourcc::Xrgb8888 as u32,
                wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::Flags::empty(),
                &qh,
                (),
            );
            fixture.roundtrip().unwrap();
            fixture.state.buffers.last().unwrap().clone()
        }

        fn new_non_dma_client(
            fixture: &mut Fixture,
            shm: bool,
        ) -> wayland_client::protocol::wl_buffer::WlBuffer {
            let qh = fixture.client.queue.handle();
            let client_buffer = if shm {
                let global: wayland_client::protocol::wl_shm::WlShm =
                    fixture.registry.bind(fixture.client.global("wl_shm"), 1, &qh, ());
                let file = tempfile::tempfile().unwrap();
                file.set_len(4).unwrap();
                let pool = global.create_pool(file.as_fd(), 4, &qh, ());
                pool.create_buffer(
                    0,
                    1,
                    1,
                    4,
                    wayland_client::protocol::wl_shm::Format::Xrgb8888,
                    &qh,
                    (),
                )
            } else {
                let global: wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1 = fixture.registry.bind(
                    fixture.client.global("wp_single_pixel_buffer_manager_v1"), 1, &qh, ());
                global.create_u32_rgba_buffer(0, 0, 0, u32::MAX, &qh, ())
            };
            fixture.roundtrip().unwrap();
            client_buffer
        }

        fn new_non_dma(fixture: &mut Fixture, shm: bool) -> WlBuffer {
            let client_buffer = new_non_dma_client(fixture, shm);
            fixture
                .server_buffer
                .client()
                .unwrap()
                .object_from_protocol_id(&fixture.display.handle(), client_buffer.id().protocol_id())
                .unwrap()
        }

        #[derive(Clone, Copy, Debug)]
        enum RejectedBuffer {
            Shm,
            SinglePixel,
            ConflictingDma,
        }

        fn assert_rejected_points_are_discarded(kind: RejectedBuffer, destroy_surface: bool) {
            let Some((device, _)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::with_device(Some(device.clone()));
            let (timeline, client_timeline) = fixture.import_timeline(&device);

            // First establish a valid committed reader through actual protocol
            // requests. Rejecting a later commit must preserve its completion.
            fixture.child.attach(Some(&fixture.client_buffer), 0, 0);
            fixture.set_client_points(&client_timeline, 1, 2);
            fixture.child.commit();
            fixture.roundtrip().unwrap();
            apply_parent(&mut fixture);
            render_child(&fixture);
            let retained = crate::backend::renderer::utils::with_renderer_surface_state(
                &fixture.server_child,
                |state| state.buffer().unwrap().clone(),
            )
            .unwrap();

            let cleared = Arc::new(std::sync::atomic::AtomicBool::new(false));
            if !destroy_surface {
                // A desynchronized commit applies before the fatal error's
                // disconnect cleanup, allowing the normal post-commit phase
                // to discard the rejected sync state first.
                fixture.subsurface.set_desync();
                fixture.roundtrip().unwrap();
                let cleared = cleared.clone();
                compositor::add_post_commit_hook::<LifecycleState, _>(
                    &fixture.server_child,
                    move |_, _, surface| {
                        with_states(surface, |states| {
                            let mut cached = states.cached_state.get::<DrmSyncobjCachedState>();
                            *cached.pending() = DrmSyncobjCachedState::default();
                            *cached.current() = DrmSyncobjCachedState::default();
                            cached.discard_cached();
                        });
                        cleared.store(true, std::sync::atomic::Ordering::SeqCst);
                    },
                );
            }

            let (buffer, acquire, expected_error) = match kind {
                RejectedBuffer::Shm => (
                    new_non_dma_client(&mut fixture, true),
                    3,
                    wp_linux_drm_syncobj_surface_v1::Error::UnsupportedBuffer,
                ),
                RejectedBuffer::SinglePixel => (
                    new_non_dma_client(&mut fixture, false),
                    3,
                    wp_linux_drm_syncobj_surface_v1::Error::UnsupportedBuffer,
                ),
                RejectedBuffer::ConflictingDma => (
                    fixture.client_buffer.clone(),
                    5,
                    wp_linux_drm_syncobj_surface_v1::Error::ConflictingPoints,
                ),
            };
            fixture.child.attach(Some(&buffer), 0, 0);
            fixture.set_client_points(&client_timeline, acquire, 4);
            fixture.child.commit();
            assert!(fixture.roundtrip().is_err());
            let error = fixture.client.connection.protocol_error().unwrap();
            assert_eq!(error.object_id, fixture.role.id().protocol_id());
            assert_eq!(error.code, expected_error as u32);

            let after_rejection = timeline.query_signalled_point().unwrap();
            if !destroy_surface && !cleared.load(std::sync::atomic::Ordering::SeqCst) {
                // A fatal error can kill the client before this commit
                // submits. Missing post-commit cleanup is valid only after
                // the real surface and client destruction path has run.
                fixture.assert_client_destroyed();
            }
            fixture.destroy_server_surface();
            let after_cleanup = timeline.query_signalled_point().unwrap();
            drop(retained);
            let after_reader = timeline.query_signalled_point().unwrap();
            drop(fixture);
            let after_teardown = timeline.query_signalled_point().unwrap();
            assert_eq!(after_rejection, 0, "rejected commit completed an active reader");
            assert_eq!(
                after_cleanup, 0,
                "rejected release point was armed during cleanup"
            );
            assert_eq!(
                after_reader, 2,
                "rejected release point replaced a valid completion"
            );
            assert_eq!(
                after_teardown, 2,
                "rejected release point was armed during teardown"
            );
        }

        #[test]
        fn rejected_shm_points_are_discarded_with_cached_state() {
            assert_rejected_points_are_discarded(RejectedBuffer::Shm, false);
        }

        #[test]
        fn rejected_single_pixel_points_are_discarded_with_cached_state() {
            assert_rejected_points_are_discarded(RejectedBuffer::SinglePixel, false);
        }

        #[test]
        fn rejected_conflicting_points_are_discarded_with_cached_state() {
            assert_rejected_points_are_discarded(RejectedBuffer::ConflictingDma, false);
        }

        #[test]
        fn rejected_shm_points_are_discarded_on_surface_destruction() {
            assert_rejected_points_are_discarded(RejectedBuffer::Shm, true);
        }

        #[test]
        fn rejected_single_pixel_points_are_discarded_on_surface_destruction() {
            assert_rejected_points_are_discarded(RejectedBuffer::SinglePixel, true);
        }

        #[test]
        fn rejected_conflicting_points_are_discarded_on_surface_destruction() {
            assert_rejected_points_are_discarded(RejectedBuffer::ConflictingDma, true);
        }

        #[derive(Clone, Copy, Debug)]
        enum RejectedAttachment {
            Unchanged,
            Null,
            Shm,
            ConflictingDma,
        }

        fn assert_rejected_attachment_retires_unconsumed_points(kind: RejectedAttachment) {
            let Some((device, _)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::with_device(Some(device.clone()));
            let (timeline, client_timeline) = fixture.import_timeline(&device);
            fixture.child.attach(Some(&fixture.client_buffer), 0, 0);
            fixture.set_client_points(&client_timeline, 1, 2);
            fixture.child.commit();
            fixture.roundtrip().unwrap();
            apply_parent(&mut fixture);
            // Leave these valid points current and unconsumed. Another
            // reader of the old buffer must still delay their completion.
            let retained = Buffer::with_implicit(fixture.server_buffer.clone());
            fixture.subsurface.set_desync();
            fixture.roundtrip().unwrap();

            let expected_error = match kind {
                RejectedAttachment::Unchanged => wp_linux_drm_syncobj_surface_v1::Error::NoBuffer,
                RejectedAttachment::Null => {
                    fixture.child.attach(None, 0, 0);
                    wp_linux_drm_syncobj_surface_v1::Error::NoBuffer
                }
                RejectedAttachment::Shm => {
                    let buffer = new_non_dma_client(&mut fixture, true);
                    fixture.child.attach(Some(&buffer), 0, 0);
                    wp_linux_drm_syncobj_surface_v1::Error::UnsupportedBuffer
                }
                RejectedAttachment::ConflictingDma => {
                    fixture.child.attach(Some(&fixture.client_buffer), 0, 0);
                    wp_linux_drm_syncobj_surface_v1::Error::ConflictingPoints
                }
            };
            let observed = Arc::new(std::sync::Mutex::new(None));
            let observed_by_hook = observed.clone();
            let old_buffer = fixture.server_buffer.clone();
            compositor::add_post_commit_hook::<LifecycleState, _>(
                &fixture.server_child,
                move |_, _, surface| {
                    with_states(surface, |states| {
                        let mut sync = states.cached_state.get::<DrmSyncobjCachedState>();
                        let current = sync.current();
                        let points = (
                            current.acquire_point.as_ref().map(|point| point.point),
                            current.release_point.as_ref().map(|point| point.point),
                        );
                        let mut attrs = states.cached_state.get::<SurfaceAttributes>();
                        let attachment_matches = match (kind, attrs.current().buffer.as_ref()) {
                            (RejectedAttachment::Null, Some(BufferAssignment::Removed)) => true,
                            (RejectedAttachment::Shm, Some(BufferAssignment::NewBuffer(buffer))) => {
                                buffer.id() != old_buffer.id()
                            }
                            (
                                RejectedAttachment::Unchanged | RejectedAttachment::ConflictingDma,
                                Some(BufferAssignment::NewBuffer(buffer)),
                            ) => buffer.id() == old_buffer.id(),
                            _ => false,
                        };
                        *observed_by_hook.lock().unwrap() = Some((points, attachment_matches));
                    });
                },
            );
            let acquire = if matches!(kind, RejectedAttachment::ConflictingDma) {
                5
            } else {
                3
            };
            fixture.set_client_points(&client_timeline, acquire, 4);
            fixture.child.commit();
            assert!(fixture.roundtrip().is_err());
            let error = fixture.client.connection.protocol_error().unwrap();
            assert_eq!(error.object_id, fixture.role.id().protocol_id());
            assert_eq!(error.code, expected_error as u32);
            let after_rejection = timeline.query_signalled_point().unwrap();
            let observed = *observed.lock().unwrap();
            if observed.is_none() {
                // Some backends kill the client before the commit submits.
                // A missing observer must mean real teardown, not omission.
                fixture.assert_client_destroyed();
            }
            fixture.destroy_server_surface();
            let after_cleanup = timeline.query_signalled_point().unwrap();
            drop(retained);
            let after_reader = timeline.query_signalled_point().unwrap();
            drop(fixture);
            let after_teardown = timeline.query_signalled_point().unwrap();
            assert_eq!(after_rejection, 0, "replacement completed an active old reader");
            assert_eq!(after_cleanup, 0, "cleanup completed an active old reader");
            assert_eq!(after_reader, 2, "valid completion lost or rejected point armed");
            assert_eq!(after_teardown, 2, "teardown armed a rejected release point");
            let expected = if matches!(kind, RejectedAttachment::Unchanged) {
                (Some(1), Some(2))
            } else {
                (None, None)
            };
            if let Some(observed) = observed {
                assert_eq!(
                    observed,
                    (expected, true),
                    "rejected attachment left stale unconsumed points current: {kind:?}"
                );
            }
        }

        #[test]
        fn rejected_null_attachment_retires_unconsumed_points() {
            assert_rejected_attachment_retires_unconsumed_points(RejectedAttachment::Null);
        }

        #[test]
        fn rejected_shm_attachment_retires_unconsumed_points() {
            assert_rejected_attachment_retires_unconsumed_points(RejectedAttachment::Shm);
        }

        #[test]
        fn rejected_same_dma_attachment_retires_unconsumed_points() {
            assert_rejected_attachment_retires_unconsumed_points(RejectedAttachment::ConflictingDma);
        }

        #[test]
        fn rejected_attachment_free_commit_preserves_unconsumed_points() {
            assert_rejected_attachment_retires_unconsumed_points(RejectedAttachment::Unchanged);
        }

        #[test]
        fn valid_protocol_points_survive_attachment_free_commit_and_null_replacement() {
            let Some((device, _)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::with_device(Some(device.clone()));
            let (timeline, client_timeline) = fixture.import_timeline(&device);
            fixture.child.attach(Some(&fixture.client_buffer), 0, 0);
            fixture.set_client_points(&client_timeline, 3, 4);
            fixture.child.commit();
            fixture.roundtrip().unwrap();
            fixture.child.commit();
            fixture.roundtrip().unwrap();
            apply_parent(&mut fixture);
            render_child(&fixture);
            assert_acquire(&fixture, Some(3));
            assert_eq!(timeline.query_signalled_point().unwrap(), 0);
            fixture.child.attach(None, 0, 0);
            fixture.child.commit();
            fixture.roundtrip().unwrap();
            apply_parent(&mut fixture);
            render_child(&fixture);
            assert_eq!(timeline.query_signalled_point().unwrap(), 4);
        }

        fn render_child(fixture: &Fixture) {
            crate::backend::renderer::utils::on_commit_buffer_handler_with_shm::<LifecycleState>(
                &fixture.server_child,
                |_| {},
            );
        }

        fn assert_acquire(fixture: &Fixture, expected: Option<u64>) {
            crate::backend::renderer::utils::with_renderer_surface_state(&fixture.server_child, |state| {
                assert_eq!(state.buffer().unwrap().acquire_point().map(|p| p.point), expected);
            })
            .unwrap();
        }

        #[test]
        fn no_attachment_commit_keeps_unconsumed_acquire() {
            let Some((_device, timeline)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::new();
            fixture.commit_child(&timeline, true).unwrap();
            fixture.child.commit();
            fixture.roundtrip().unwrap();
            apply_parent(&mut fixture);
            render_child(&fixture);
            assert_acquire(&fixture, Some(3));
            assert_eq!(timeline.query_signalled_point().unwrap(), 0);
        }

        #[test]
        fn null_replacement_releases_cached_explicit() {
            let Some((_device, timeline)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::new();
            fixture.commit_child(&timeline, true).unwrap();
            replace_attachment(&mut fixture, None);
            apply_parent(&mut fixture);
            assert_eq!(
                timeline.query_signalled_point().unwrap(),
                4,
                "NULL replaced B1 but its release point remained current"
            );
        }

        #[test]
        fn null_replacement_waits_for_b1_retained_elsewhere() {
            let Some((_device, timeline)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::new();
            let retained = Buffer::with_implicit(fixture.server_buffer.clone());
            fixture.commit_child(&timeline, true).unwrap();
            replace_attachment(&mut fixture, None);
            apply_parent(&mut fixture);
            assert_eq!(timeline.query_signalled_point().unwrap(), 0);
            drop(retained);
            assert_eq!(
                timeline.query_signalled_point().unwrap(),
                4,
                "discarded B1 release was not deferred to its remaining reader"
            );
        }

        #[test]
        fn implicit_b2_after_addon_destroy_must_not_take_b1_acquire() {
            let Some((_device, timeline)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::new();
            fixture.commit_child(&timeline, true).unwrap();
            fixture.role.destroy();
            fixture.roundtrip().unwrap();
            let second = new_dma(&mut fixture);
            replace_attachment(&mut fixture, Some(second));
            apply_parent(&mut fixture);
            render_child(&fixture);
            assert_acquire(&fixture, None);
        }

        #[test]
        fn implicit_b2_release_cannot_advance_retained_b1() {
            let Some((_device, timeline)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::new();
            let retained = Buffer::with_implicit(fixture.server_buffer.clone());
            fixture.commit_child(&timeline, true).unwrap();
            fixture.role.destroy();
            fixture.roundtrip().unwrap();
            let second = new_dma(&mut fixture);
            replace_attachment(&mut fixture, Some(second));
            apply_parent(&mut fixture);
            render_child(&fixture);
            fixture.child.destroy();
            fixture.roundtrip().unwrap();
            assert_eq!(
                timeline.query_signalled_point().unwrap(),
                0,
                "dropping B2 signalled B1's release while B1 still had a reader"
            );
            drop(retained);
            assert_eq!(timeline.query_signalled_point().unwrap(), 4);
        }

        #[test]
        fn recreated_addon_no_attachment_keeps_unconsumed_acquire() {
            let Some((_device, timeline)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::new();
            fixture.commit_child(&timeline, true).unwrap();
            fixture.recreate_role();
            fixture.child.commit();
            fixture.roundtrip().unwrap();
            apply_parent(&mut fixture);
            render_child(&fixture);
            assert_acquire(&fixture, Some(3));
        }

        #[test]
        fn recreated_addon_null_replacement_releases_cached_explicit() {
            let Some((_device, timeline)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::new();
            fixture.commit_child(&timeline, true).unwrap();
            fixture.recreate_role();
            replace_attachment(&mut fixture, None);
            apply_parent(&mut fixture);
            assert_eq!(timeline.query_signalled_point().unwrap(), 4);
        }

        #[test]
        fn non_dma_replacement_after_addon_destroy_retires_cached_explicit() {
            for shm in [true, false] {
                let Some((_device, timeline)) = timeline() else {
                    return;
                };
                let mut fixture = Fixture::new();
                let retained = Buffer::with_implicit(fixture.server_buffer.clone());
                fixture.commit_child(&timeline, true).unwrap();
                fixture.role.destroy();
                fixture.roundtrip().unwrap();
                let second = new_non_dma(&mut fixture, shm);
                replace_attachment(&mut fixture, Some(second));
                apply_parent(&mut fixture);
                assert_eq!(timeline.query_signalled_point().unwrap(), 0);
                drop(retained);
                assert_eq!(timeline.query_signalled_point().unwrap(), 4);
                render_child(&fixture);
                assert_acquire(&fixture, None);
            }
        }

        #[test]
        fn active_addon_rejects_implicit_dma_replacement() {
            let mut fixture = Fixture::new();
            let second = new_dma(&mut fixture);
            with_states(&fixture.server_child, |states| {
                states.cached_state.get::<SurfaceAttributes>().pending().buffer =
                    Some(BufferAssignment::NewBuffer(AttachedBuffer::pending(second)));
            });
            fixture.child.commit();
            assert!(fixture.roundtrip().is_err());
            let error = fixture.client.connection.protocol_error().unwrap();
            assert_eq!(error.object_id, fixture.role.id().protocol_id());
            assert_eq!(
                error.code,
                wp_linux_drm_syncobj_surface_v1::Error::NoAcquirePoint as u32
            );
        }

        #[test]
        fn destroyed_addon_no_attachment_keeps_unconsumed_acquire() {
            let Some((_device, timeline)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::new();
            fixture.commit_child(&timeline, true).unwrap();
            fixture.role.destroy();
            fixture.roundtrip().unwrap();
            fixture.child.commit();
            fixture.roundtrip().unwrap();
            apply_parent(&mut fixture);
            render_child(&fixture);
            assert_acquire(&fixture, Some(3));
        }

        fn r7_server_role(fixture: &Fixture) -> WpLinuxDrmSyncobjSurfaceV1 {
            with_states(&fixture.server_child, |states| {
                states
                    .data_map
                    .get::<SyncobjSurfaceState>()
                    .unwrap()
                    .object
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .clone()
            })
        }

        fn r7_destroy_server_role(fixture: &mut Fixture) -> WpLinuxDrmSyncobjSurfaceV1 {
            let old = r7_server_role(fixture);
            fixture
                .display
                .handle()
                .backend_handle()
                .destroy_object::<LifecycleState>(&old.id())
                .unwrap();
            assert!(!old.is_alive());
            assert!(fixture.server_child.is_alive());
            old
        }

        #[test]
        fn r7_valid_client_destroy_recreate_preserves_committed_points() {
            let Some((device, _)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::with_device(Some(device.clone()));
            let (timeline, object) = fixture.import_timeline(&device);
            fixture.child.attach(Some(&fixture.client_buffer), 0, 0);
            fixture.set_client_points(&object, 1, 2);
            fixture.child.commit();
            fixture.roundtrip().unwrap();
            fixture.set_client_points(&object, 3, 4);
            fixture.roundtrip().unwrap();
            let old = r7_server_role(&fixture);
            fixture.role.destroy();
            fixture.roundtrip().unwrap();
            assert!(!old.is_alive());
            with_states(&fixture.server_child, |states| {
                assert!(states
                    .data_map
                    .get::<SyncobjSurfaceState>()
                    .unwrap()
                    .object
                    .borrow()
                    .is_none());
                let mut cached = states.cached_state.get::<DrmSyncobjCachedState>();
                assert!(cached.pending().acquire_point.is_none());
                assert!(cached.pending().release_point.is_none());
            });
            fixture.role = fixture
                .manager
                .get_surface(&fixture.child, &fixture.client.queue.handle(), ());
            fixture.roundtrip().unwrap();
            let replacement = r7_server_role(&fixture);
            assert!(replacement.is_alive());
            assert_ne!(
                old.id(),
                replacement.id(),
                "replacement must have a new resource identity"
            );
            fixture.child.commit();
            fixture.roundtrip().unwrap();
            apply_parent(&mut fixture);
            render_child(&fixture);
            assert_acquire(&fixture, Some(1));
            let retained = crate::backend::renderer::utils::with_renderer_surface_state(
                &fixture.server_child,
                |state| state.buffer().unwrap().clone(),
            )
            .unwrap();
            fixture.child.attach(None, 0, 0);
            fixture.child.commit();
            fixture.roundtrip().unwrap();
            apply_parent(&mut fixture);
            render_child(&fixture);
            assert_eq!(timeline.query_signalled_point().unwrap(), 0);
            drop(retained);
            assert_eq!(timeline.query_signalled_point().unwrap(), 2);
        }

        #[test]
        fn r7_backend_destroy_clears_association() {
            let mut fixture = Fixture::new();
            r7_destroy_server_role(&mut fixture);
            fixture.roundtrip().unwrap();
            with_states(&fixture.server_child, |states| {
                assert!(
                    states
                        .data_map
                        .get::<SyncobjSurfaceState>()
                        .unwrap()
                        .object
                        .borrow()
                        .is_none(),
                    "backend destruction left a dead addon associated with a live wl_surface"
                );
            });
        }

        #[test]
        fn r7_backend_destroy_discards_pending_points() {
            let Some((device, _)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::with_device(Some(device.clone()));
            let (timeline, object) = fixture.import_timeline(&device);
            fixture.set_client_points(&object, 1, 2);
            fixture.roundtrip().unwrap();
            r7_destroy_server_role(&mut fixture);
            fixture.roundtrip().unwrap();
            with_states(&fixture.server_child, |states| {
                let mut cached = states.cached_state.get::<DrmSyncobjCachedState>();
                assert!(
                    cached.pending().acquire_point.is_none(),
                    "pending acquire survives backend destruction"
                );
                assert!(
                    cached.pending().release_point.is_none(),
                    "pending release survives backend destruction"
                );
            });
            assert_eq!(timeline.query_signalled_point().unwrap(), 0);
        }

        #[test]
        fn r7_backend_destroy_permits_new_get_surface() {
            let mut fixture = Fixture::new();
            let old = r7_destroy_server_role(&mut fixture);
            fixture.role = fixture
                .manager
                .get_surface(&fixture.child, &fixture.client.queue.handle(), ());
            let result = fixture.roundtrip();
            assert!(
                result.is_ok(),
                "get_surface rejected after backend destruction: {:?}; protocol error: {:?}",
                result,
                fixture.client.connection.protocol_error()
            );
            let replacement = r7_server_role(&fixture);
            assert_ne!(old.id(), replacement.id());
            assert!(replacement.is_alive());
        }

        #[test]
        fn r7_batched_client_recreation_keeps_new_pending_points() {
            let Some((device, _)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::with_device(Some(device.clone()));
            let (_timeline, object) = fixture.import_timeline(&device);
            let old = r7_server_role(&fixture);
            fixture.role.destroy();
            fixture.role = fixture
                .manager
                .get_surface(&fixture.child, &fixture.client.queue.handle(), ());
            fixture.set_client_points(&object, 3, 4);
            fixture.roundtrip().unwrap();
            let replacement = r7_server_role(&fixture);
            assert_ne!(old.id(), replacement.id());
            assert!(replacement.is_alive());
            with_states(&fixture.server_child, |states| {
                let mut cached = states.cached_state.get::<DrmSyncobjCachedState>();
                assert_eq!(cached.pending().acquire_point.as_ref().unwrap().point, 3);
                assert_eq!(cached.pending().release_point.as_ref().unwrap().point, 4);
            });
        }

        #[test]
        fn r7_backend_destroy_before_callback_discards_pending_on_implicit_commit() {
            let Some((device, _)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::with_device(Some(device.clone()));
            let (timeline, object) = fixture.import_timeline(&device);
            fixture.child.attach(Some(&fixture.client_buffer), 0, 0);
            fixture.set_client_points(&object, 1, 2);
            fixture.child.commit();
            fixture.roundtrip().unwrap();
            fixture.set_client_points(&object, 3, 4);
            fixture.roundtrip().unwrap();
            r7_destroy_server_role(&mut fixture);
            // There has been no readable-client dispatch since destruction.
            // The next commit precedes Rust's queued destroyed callback.
            fixture.child.attach(Some(&fixture.client_buffer), 0, 0);
            fixture.child.commit();
            fixture.roundtrip().unwrap();
            apply_parent(&mut fixture);
            render_child(&fixture);
            assert_acquire(&fixture, None);
            let retained = crate::backend::renderer::utils::with_renderer_surface_state(
                &fixture.server_child,
                |state| state.buffer().unwrap().clone(),
            )
            .unwrap();
            assert_eq!(timeline.query_signalled_point().unwrap(), 0);
            fixture.child.attach(None, 0, 0);
            fixture.child.commit();
            fixture.roundtrip().unwrap();
            apply_parent(&mut fixture);
            render_child(&fixture);
            assert_eq!(timeline.query_signalled_point().unwrap(), 0);
            drop(retained);
            assert_eq!(timeline.query_signalled_point().unwrap(), 2);
        }

        #[test]
        fn r7_backend_recreation_before_callback_keeps_new_pending_points() {
            let Some((device, _)) = timeline() else {
                return;
            };
            let mut fixture = Fixture::with_device(Some(device.clone()));
            let (_timeline, object) = fixture.import_timeline(&device);
            let old = r7_server_role(&fixture);
            fixture
                .display
                .handle()
                .backend_handle()
                .destroy_object::<LifecycleState>(&old.id())
                .unwrap();
            // Queue replacement and its points before dispatching the old
            // resource's deferred destroyed callback on either backend.
            fixture.role = fixture
                .manager
                .get_surface(&fixture.child, &fixture.client.queue.handle(), ());
            fixture.set_client_points(&object, 3, 4);
            fixture.roundtrip().unwrap();
            let replacement = r7_server_role(&fixture);
            assert_ne!(old.id(), replacement.id());
            assert!(replacement.is_alive());
            with_states(&fixture.server_child, |states| {
                let mut cached = states.cached_state.get::<DrmSyncobjCachedState>();
                assert_eq!(cached.pending().acquire_point.as_ref().unwrap().point, 3);
                assert_eq!(cached.pending().release_point.as_ref().unwrap().point, 4);
            });
        }
    }
}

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
    compositor::{self, with_states, BufferAssignment, Cacheable, HookId, SurfaceAttributes},
    dmabuf::get_dmabuf,
};
use crate::backend::drm::DrmDeviceFd;

mod sync_point;
pub use sync_point::*;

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
    Pending,
    // A precommit hook has identified the buffer, but no commit owns it yet.
    Prepared(wayland_server::protocol::wl_buffer::WlBuffer),
    Committed(wayland_server::protocol::wl_buffer::WlBuffer),
}

// This state and its one destruction hook belong to the wl_surface. Destroying
// or recreating its protocol add-on must not orphan committed cached points.
#[derive(Debug, Default)]
struct SyncobjSurfaceState {
    object: RefCell<Option<WpLinuxDrmSyncobjSurfaceV1>>,
}

impl DrmSyncobjCachedState {
    pub(crate) fn take_points(&mut self) -> (Option<DrmSyncPoint>, Option<DrmSyncPoint>) {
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
        if self.acquire_point.is_some() && self.release_point.is_some() {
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
        let pending = cached.pending();
        let new_buffer = pending.buffer.as_ref().and_then(|buffer| match buffer {
            BufferAssignment::NewBuffer(buffer) => Some(buffer),
            _ => None,
        });
        if let Some(data) = states.data_map.get::<SyncobjSurfaceState>() {
            if let Some(syncobj_surface) = data.object.borrow().as_ref() {
                let mut cached = states.cached_state.get::<DrmSyncobjCachedState>();
                let pending = cached.pending();
                pending.buffer = match (pending.release_point.as_ref(), new_buffer) {
                    (Some(_), Some(buffer)) => BufferReleaseOwnership::Prepared((**buffer).clone()),
                    _ => BufferReleaseOwnership::Pending,
                };
                if pending.acquire_point.is_some() && new_buffer.is_none() {
                    syncobj_surface.post_error(
                        wp_linux_drm_syncobj_surface_v1::Error::NoBuffer as u32,
                        "acquire point without buffer".to_string(),
                    );
                } else if pending.acquire_point.is_some() && pending.release_point.is_none() {
                    syncobj_surface.post_error(
                        wp_linux_drm_syncobj_surface_v1::Error::NoReleasePoint as u32,
                        "acquire point without release point".to_string(),
                    );
                } else if pending.acquire_point.is_none() && pending.release_point.is_some() {
                    syncobj_surface.post_error(
                        wp_linux_drm_syncobj_surface_v1::Error::NoAcquirePoint as u32,
                        "release point without acquire point".to_string(),
                    );
                } else if let (Some(acquire), Some(release)) =
                    (pending.acquire_point.as_ref(), pending.release_point.as_ref())
                {
                    if acquire.timeline == release.timeline && release.point <= acquire.point {
                        syncobj_surface.post_error(
                            wp_linux_drm_syncobj_surface_v1::Error::ConflictingPoints as u32,
                            format!(
                                "release point {} is not greater than acquire point {}",
                                release.point, acquire.point
                            ),
                        );
                    }
                    if let Some(buffer) = new_buffer {
                        if get_dmabuf(buffer).is_err() {
                            syncobj_surface.post_error(
                                wp_linux_drm_syncobj_surface_v1::Error::UnsupportedBuffer as u32,
                                "sync points with non-dmabuf buffer".to_string(),
                            );
                        }
                    }
                }
            }
        }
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
                        Some(data) => (data.object.borrow().is_some(), false),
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
                let commit_hook_id = compositor::add_pre_commit_hook::<D, _>(&surface, commit_hook);
                if install_cleanup {
                    compositor::add_destruction_hook::<D, _>(&surface, destruction_hook);
                }
                let syncobj_surface = data_init.init::<_, _>(
                    id,
                    DrmSyncobjSurfaceData {
                        surface: surface.downgrade(),
                        commit_hook_id,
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
    commit_hook_id: HookId,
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
                if let Ok(surface) = data.surface.upgrade() {
                    compositor::remove_pre_commit_hook(&surface, data.commit_hook_id.clone());
                    with_states(&surface, |states| {
                        *states
                            .data_map
                            .get::<SyncobjSurfaceState>()
                            .unwrap()
                            .object
                            .borrow_mut() = None;
                        // The protocol permits discarding uncommitted points.
                        // Never signal them: a later point can implicitly
                        // signal an earlier commit that is still being read.
                        let mut cached = states.cached_state.get::<DrmSyncobjCachedState>();
                        *cached.pending() = DrmSyncobjCachedState::default();
                    });
                }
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
    use std::{fs::OpenOptions, os::unix::net::UnixStream};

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
            tracing::warn!("Skipped real syncobj release test: no render node with timeline support");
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
            tracing::warn!("Skipped real syncobj release test: no render node with timeline support");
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
            tracing::warn!("Skipped real syncobj release test: no render node with timeline support");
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
            tracing::warn!("Skipped real syncobj release test: no render node with timeline support");
            return;
        };
        let (mut display, _client, buffer) = resource();
        let allocation = buffer.data::<Dmabuf>().unwrap().weak();
        let mut cached = DrmSyncobjCachedState {
            acquire_point: Some(point(&timeline, 1)),
            release_point: Some(point(&timeline, 2)),
            buffer: BufferReleaseOwnership::Committed(buffer.clone()),
        };
        let points = cached.take_points();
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
            tracing::warn!("Skipped real syncobj release test: no render node with timeline support");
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

    mod lifecycle {
        use super::*;
        use wayland_client::{
            protocol::{wl_callback, wl_compositor, wl_registry, wl_subcompositor, wl_surface},
            Connection, Dispatch as ClientDispatch, EventQueue, Proxy, QueueHandle,
        };
        use wayland_protocols::wp::linux_drm_syncobj::v1::client::{
            wp_linux_drm_syncobj_manager_v1 as client_manager, wp_linux_drm_syncobj_surface_v1 as client_sync,
        };

        #[derive(Default)]
        struct LifecycleClient(compositor::CompositorClientState);
        impl ClientData for LifecycleClient {}

        struct LifecycleState {
            compositor: compositor::CompositorState,
            surfaces: Vec<WlSurface>,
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
                None
            }
        }

        impl crate::wayland::buffer::BufferHandler for LifecycleState {
            fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
        }

        crate::delegate_compositor!(LifecycleState);
        crate::delegate_drm_syncobj!(LifecycleState);
        wayland_server::delegate_dispatch!(LifecycleState: [WlBuffer: Dmabuf] => crate::wayland::dmabuf::DmabufState);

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
            manager: client_manager::WpLinuxDrmSyncobjManagerV1,
            role: client_sync::WpLinuxDrmSyncobjSurfaceV1,
            server_child: WlSurface,
            server_buffer: WlBuffer,
        }

        impl Fixture {
            fn new() -> Self {
                let mut display = Display::new().unwrap();
                let mut dh = display.handle();
                let mut state = LifecycleState {
                    compositor: compositor::CompositorState::new_v6::<LifecycleState>(&dh),
                    surfaces: Vec::new(),
                };
                dh.create_global::<LifecycleState, WpLinuxDrmSyncobjManagerV1, _>(
                    1,
                    DrmSyncobjGlobalData {
                        filter: Box::new(|_| true),
                    },
                );
                let (server, socket) = UnixStream::pair().unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                    .unwrap();
                let server_client = dh
                    .insert_client(server, Arc::new(LifecycleClient::default()))
                    .unwrap();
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
                subcompositor.get_subsurface(&child, &parent, &qh, ());
                let role = manager.get_surface(&child, &qh, ());
                client.roundtrip(&mut display, &mut state).unwrap();
                let server_child = state.surfaces[1].clone();
                // Pixel import is outside this lifecycle fixture. Inject the same
                // pending attachment and points that the protocol handlers store,
                // then drive commit, validation and teardown through the client.
                let mut builder =
                    Dmabuf::builder((1, 1), Fourcc::Xrgb8888, Modifier::Linear, DmabufFlags::empty());
                builder.add_plane(std::fs::File::open("/dev/null").unwrap().into(), 0, 0, 4);
                let server_buffer = server_client
                    .create_resource::<WlBuffer, _, LifecycleState>(&dh, 1, builder.build().unwrap())
                    .unwrap();
                Self {
                    display,
                    state,
                    client,
                    parent,
                    child,
                    manager,
                    role,
                    server_child,
                    server_buffer,
                }
            }

            fn roundtrip(&mut self) -> Result<(), wayland_client::DispatchError> {
                self.client.roundtrip(&mut self.display, &mut self.state)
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
    }
}

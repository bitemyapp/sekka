//! Buffer management traits.
//!
//! This module provides the [`BufferHandler`] trait to notify compositors that a
//! [`WlBuffer`](wayland_server::protocol::wl_buffer::WlBuffer) managed by
//! Smithay has been destroyed.

use wayland_server::protocol::wl_buffer;

/// Handler trait for associating data with a [`WlBuffer`](wayland_server::protocol::wl_buffer::WlBuffer).
///
/// This trait primarily allows compositors to be told when a buffer is destroyed.
///
/// # For buffer abstractions
///
/// Buffer abstractions (such as [`shm`](crate::wayland::shm)) should require this trait in their
/// [`delegate_dispatch`](wayland_server::delegate_dispatch) implementations to notify the compositor when a
/// buffer is destroyed.
///
/// Buffers owned by EGL or another foreign implementation do not dispatch this
/// callback through Smithay. A foreign owner that enters Rust from a native
/// destruction callback must wrap its teardown in
/// [`with_buffer_release_silenced`](crate::wayland::compositor::with_buffer_release_silenced)
/// before dropping or recommitting retained attachments. An earlier native
/// listener can run before the backend marks the foreign resource dead, so
/// [`Resource::is_alive`](wayland_server::Resource::is_alive) alone is insufficient
/// in that callback.
pub trait BufferHandler {
    /// Called when the buffer resource is destroyed, including client
    /// disconnect and server-initiated destruction.
    ///
    /// At this point the buffer is no longer usable by Smithay.
    fn buffer_destroyed(&mut self, buffer: &wl_buffer::WlBuffer);
}

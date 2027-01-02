//! Foreign resource destruction callbacks before and after backend liveness.
use super::*;
use std::{ffi::c_void, io::Read, os::unix::net::UnixStream, ptr};
use wayland_server::{backend::ClientData, Display};
use wayland_sys::{common::wl_list, ffi_dispatch, server::*};

struct ClientState;
impl ClientData for ClientState {}

#[repr(C)]
struct Context {
    listener: wl_listener,
    retained: Option<AttachedBuffer>,
    resource: Option<wl_buffer::WlBuffer>,
    alive_at_drop: Option<bool>,
    silence: bool,
}
impl Context {
    fn finish(&mut self) {
        self.alive_at_drop = Some(self.resource.as_ref().unwrap().is_alive());
        let buffer = self.resource.as_ref().unwrap().clone();
        if self.silence {
            with_buffer_release_silenced(&buffer, || {
                drop(self.retained.take());
                // Reentrant teardown must not create a fresh releasing busy interval.
                drop(AttachedBuffer::pending(buffer.clone()).commit());
                self.retained = Some(AttachedBuffer::pending(buffer.clone()).commit());
            });
            drop(self.retained.take());
        } else {
            drop(self.retained.take());
        }
    }
}
unsafe extern "C" fn notify(listener: *mut wl_listener, _: *mut c_void) {
    unsafe {
        ffi_dispatch!(wayland_server_handle(), wl_list_remove, &mut (*listener).link);
    }
    // repr(C), listener is the first field; allocation outlives destruction.
    unsafe {
        (&mut *(listener as *mut Context)).finish();
    }
}
unsafe extern "C" fn destructor(resource: *mut wl_resource) {
    let context = unsafe { ffi_dispatch!(wayland_server_handle(), wl_resource_get_user_data, resource) };
    unsafe {
        (&mut *(context as *mut Context)).finish();
    }
}

#[derive(Debug, Clone, Copy)]
enum Mode {
    Live,
    ListenerBefore,
    ListenerBeforeSilenced,
    ListenerAfter,
    Destructor,
}

fn run(mode: Mode) -> (Option<bool>, usize) {
    let display = Display::<()>::new().unwrap();
    let mut dh = display.handle();
    let (server, mut socket) = UnixStream::pair().unwrap();
    let client = dh.insert_client(server, Arc::new(ClientState)).unwrap();
    let native_client = unsafe {
        let head = ffi_dispatch!(
            wayland_server_handle(),
            wl_display_get_client_list,
            dh.backend_handle().display_ptr()
        );
        ffi_dispatch!(wayland_server_handle(), wl_client_from_link, (*head).next)
    };
    // C-managed wl_buffer, as produced by EGL's wl_drm implementation. Its
    // user-data/implementation are deliberately outside Rust ownership.
    let raw = unsafe {
        ffi_dispatch!(
            wayland_server_handle(),
            wl_resource_create,
            native_client,
            wl_buffer::WlBuffer::interface().c_ptr.unwrap(),
            1,
            2
        )
    };
    assert!(!raw.is_null());
    let mut context = Box::new(Context {
        listener: wl_listener {
            link: wl_list {
                prev: ptr::null_mut(),
                next: ptr::null_mut(),
            },
            notify,
        },
        retained: None,
        resource: None,
        alive_at_drop: None,
        silence: matches!(mode, Mode::ListenerBeforeSilenced),
    });
    if matches!(mode, Mode::ListenerBefore | Mode::ListenerBeforeSilenced) {
        unsafe {
            ffi_dispatch!(
                wayland_server_handle(),
                wl_resource_add_destroy_listener,
                raw,
                &mut context.listener
            );
        }
    }
    // Supported safe lookup installs wayland-backend's foreign liveness
    // listener; no caller-side unsafe ObjectId::from_ptr lifetime assumption.
    let buffer = client
        .object_from_protocol_id::<wl_buffer::WlBuffer>(&dh, 2)
        .unwrap();
    assert!(buffer.object_data().is_none());
    context.retained = Some(AttachedBuffer::pending(buffer.clone()).commit());
    context.resource = Some(buffer);
    if matches!(mode, Mode::ListenerAfter) {
        unsafe {
            ffi_dispatch!(
                wayland_server_handle(),
                wl_resource_add_destroy_listener,
                raw,
                &mut context.listener
            );
        }
    }
    if matches!(mode, Mode::Destructor) {
        unsafe {
            ffi_dispatch!(
                wayland_server_handle(),
                wl_resource_set_user_data,
                raw,
                &mut *context as *mut Context as *mut c_void
            );
            ffi_dispatch!(
                wayland_server_handle(),
                wl_resource_set_destructor,
                raw,
                Some(destructor)
            );
        }
    }
    if matches!(mode, Mode::Live) {
        context.finish();
    }
    unsafe {
        ffi_dispatch!(wayland_server_handle(), wl_resource_destroy, raw);
        ffi_dispatch!(wayland_server_handle(), wl_client_flush, native_client);
    }
    assert!(!context.resource.as_ref().unwrap().is_alive());
    socket.set_nonblocking(true).unwrap();
    let mut wire = Vec::new();
    let mut chunk = [0; 256];
    loop {
        match socket.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => wire.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(e) => panic!("read: {e}"),
        }
    }
    let mut releases = 0;
    let mut cursor = 0;
    while cursor < wire.len() {
        let sender = u32::from_ne_bytes(wire[cursor..cursor + 4].try_into().unwrap());
        let word = u32::from_ne_bytes(wire[cursor + 4..cursor + 8].try_into().unwrap());
        let length = (word >> 16) as usize;
        assert!(length >= 8 && cursor + length <= wire.len());
        if sender == 2 && word & 0xffff == 0 {
            releases += 1;
        }
        cursor += length;
    }
    let result = (context.alive_at_drop, releases);
    drop(context);
    drop(client);
    drop(dh);
    drop(display);
    result
}

#[test]
fn native_foreign_buffer_live_control() {
    assert_eq!(run(Mode::Live), (Some(true), 1));
}
#[test]
fn native_foreign_buffer_listener_before_backend() {
    assert_eq!(run(Mode::ListenerBefore), (Some(true), 1));
}
#[test]
fn native_foreign_buffer_listener_before_backend_silenced() {
    assert_eq!(run(Mode::ListenerBeforeSilenced), (Some(true), 0));
}
#[test]
fn native_foreign_buffer_listener_after_backend() {
    assert_eq!(run(Mode::ListenerAfter), (Some(false), 0));
}
#[test]
fn native_foreign_buffer_owner_destructor_control() {
    assert_eq!(run(Mode::Destructor), (Some(false), 0));
}

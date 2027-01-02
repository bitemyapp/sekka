//! Observe the native image's final unref without reading potentially released pixels.

use super::*;
use std::ffi::c_void;

fn on_destroy<F: FnOnce() + Send + 'static>(image: &Image<'_, '_>, observe: F) {
    unsafe extern "C" fn observe_destruction<F: FnOnce()>(
        _: *mut pixman::ffi::pixman_image_t,
        data: *mut c_void,
    ) {
        // SAFETY: on_destroy transfers this box to Pixman's single final callback.
        let observe = unsafe { Box::from_raw(data.cast::<F>()) };
        observe();
    }

    // SAFETY: the image is live, and the callback owns its observation until final unref.
    // Test observations only record results; assertions run after leaving the C callback.
    unsafe {
        pixman::ffi::pixman_image_set_destroy_function(
            image.as_ptr(),
            Some(observe_destruction::<F>),
            Box::into_raw(Box::new(observe)).cast(),
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn image_destruction_precedes_dmabuf_unmap() {
    use crate::backend::allocator::dmabuf::DmabufFlags;

    fn is_mapped(address: usize) -> bool {
        let mut residency = 0;
        // SAFETY: mincore queries the mapping without dereferencing its address;
        // the one-byte result covers the single page being queried.
        unsafe { libc::mincore(address as *mut c_void, 1, &mut residency) == 0 }
    }

    // A regular memfd exercises DmabufMapping's actual mmap/munmap ownership
    // without requiring a GPU or issuing DMA-BUF synchronization ioctls.
    let fd = rustix::fs::memfd_create(c"pixman-image-destruction", rustix::fs::MemfdFlags::CLOEXEC).unwrap();
    rustix::fs::ftruncate(&fd, 4).unwrap();
    let mut builder = Dmabuf::builder(
        (1, 1),
        DrmFourcc::Argb8888,
        DrmModifier::Linear,
        DmabufFlags::empty(),
    );
    assert!(builder.add_plane(fd, 0, 0, 4));
    let dmabuf = builder.build().unwrap();
    let mapping = dmabuf.map_plane(0, DmabufMappingMode::READ).unwrap();
    let address = mapping.ptr() as usize;
    assert!(is_mapped(address));
    // SAFETY: the mapping holds a complete pixel and is transferred into the
    // same PixmanImageInner as the image. No test path reads its pixels.
    let image =
        unsafe { Image::from_raw_mut(FormatCode::A8R8G8B8, 1, 1, mapping.ptr().cast(), 4, false) }.unwrap();
    let called = Arc::new(AtomicBool::new(false));
    let mapped_at_destruction = Arc::new(AtomicBool::new(false));
    on_destroy(&image, {
        let called = called.clone();
        let mapped_at_destruction = mapped_at_destruction.clone();
        move || {
            mapped_at_destruction.store(is_mapped(address), Ordering::SeqCst);
            called.store(true, Ordering::SeqCst);
        }
    });
    let texture = PixmanTexture(PixmanImage(Arc::new(PixmanImageInner {
        #[cfg(feature = "wayland_frontend")]
        buffer: None,
        dmabuf: Some(PixmanDmabufMapping {
            dmabuf: dmabuf.weak(),
            _mapping: mapping,
        }),
        image: Mutex::new(image),
        _flipped: false,
    })));
    let last = texture.clone();
    drop(texture);
    assert!(!called.load(Ordering::SeqCst));
    drop(last);
    assert!(called.load(Ordering::SeqCst));
    assert!(
        mapped_at_destruction.load(Ordering::SeqCst),
        "DMA-BUF mapping was unmapped before pixman_image_unref"
    );
}

#[cfg(feature = "wayland_frontend")]
mod shm {
    use super::*;
    use std::{os::fd::AsFd, os::unix::net::UnixStream};
    use wayland_client::{
        protocol::{wl_buffer as client_buffer, wl_callback, wl_registry, wl_shm, wl_shm_pool},
        Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    };
    use wayland_server::{backend::ClientData, Client, Display};

    use crate::wayland::{
        buffer::BufferHandler,
        compositor::AttachedBuffer,
        shm::{ShmHandler, ShmState, ShmUse},
    };

    struct State(ShmState);
    impl ShmHandler for State {
        fn shm_state(&self) -> &ShmState {
            &self.0
        }
    }
    impl BufferHandler for State {
        fn buffer_destroyed(&mut self, _: &wl_buffer::WlBuffer) {}
    }
    crate::delegate_shm!(State);

    struct StateClient;
    impl ClientData for StateClient {}

    #[derive(Default)]
    struct Events {
        shm_global: Option<u32>,
        synced: bool,
        releases: usize,
    }
    impl Dispatch<wl_registry::WlRegistry, ()> for Events {
        fn event(
            state: &mut Self,
            _: &wl_registry::WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global { name, interface, .. } = event {
                if interface == "wl_shm" {
                    state.shm_global = Some(name);
                }
            }
        }
    }
    impl Dispatch<wl_callback::WlCallback, ()> for Events {
        fn event(
            state: &mut Self,
            _: &wl_callback::WlCallback,
            _: wl_callback::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            state.synced = true;
        }
    }
    impl Dispatch<client_buffer::WlBuffer, ()> for Events {
        fn event(
            state: &mut Self,
            _: &client_buffer::WlBuffer,
            _: client_buffer::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            state.releases += 1;
        }
    }
    wayland_client::delegate_noop!(Events: ignore wl_shm::WlShm);
    wayland_client::delegate_noop!(Events: ignore wl_shm_pool::WlShmPool);

    fn roundtrip(
        display: &mut Display<State>,
        state: &mut State,
        connection: &Connection,
        queue: &mut EventQueue<Events>,
        events: &mut Events,
    ) {
        events.synced = false;
        connection.display().sync(&queue.handle(), ());
        connection.flush().unwrap();
        display.dispatch_clients(state).unwrap();
        display.flush_clients().unwrap();
        while !events.synced {
            queue.blocking_dispatch(events).unwrap();
        }
    }

    #[test]
    fn image_destruction_precedes_shm_release() {
        let mut display = Display::new().unwrap();
        let mut dh = display.handle();
        let mut state = State(ShmState::new::<State>(&dh, []));
        let (server, socket) = UnixStream::pair().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        let client: Client = dh.insert_client(server, Arc::new(StateClient)).unwrap();
        let connection = Connection::from_socket(socket).unwrap();
        let mut queue = connection.new_event_queue();
        let mut events = Events::default();
        let registry = connection.display().get_registry(&queue.handle(), ());
        roundtrip(&mut display, &mut state, &connection, &mut queue, &mut events);
        let shm: wl_shm::WlShm = registry.bind(events.shm_global.unwrap(), 1, &queue.handle(), ());
        let file = tempfile::tempfile().unwrap();
        file.set_len(4).unwrap();
        let pool = shm.create_pool(file.as_fd(), 4, &queue.handle(), ());
        let buffer = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, &queue.handle(), ());
        pool.destroy();
        roundtrip(&mut display, &mut state, &connection, &mut queue, &mut events);
        let buffer: wl_buffer::WlBuffer = client
            .object_from_protocol_id(&dh, buffer.id().protocol_id())
            .unwrap();
        let attachment = AttachedBuffer::pending(buffer.clone()).commit();
        let mut renderer = PixmanRenderer::new().unwrap();
        let texture = renderer.import_shm_buffer(&buffer, None, &[]).unwrap();
        let called = Arc::new(AtomicBool::new(false));
        let reading_at_destruction = Arc::new(AtomicBool::new(false));
        let PixmanTexture(PixmanImage(inner)) = &texture;
        on_destroy(&inner.image.lock().unwrap(), {
            let called = called.clone();
            let reading_at_destruction = reading_at_destruction.clone();
            let buffer = buffer.clone();
            move || {
                // The resource reference keeps user data addressable, but does
                // not retain a read. Only PixmanImageInner should own one now.
                reading_at_destruction.store(ShmUse::borrow(&buffer).is_some(), Ordering::SeqCst);
                called.store(true, Ordering::SeqCst);
            }
        });
        let last = texture.clone();
        drop(attachment);
        drop(texture);
        roundtrip(&mut display, &mut state, &connection, &mut queue, &mut events);
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(events.releases, 0);
        drop(last);
        assert!(called.load(Ordering::SeqCst));
        assert!(
            reading_at_destruction.load(Ordering::SeqCst),
            "SHM read was released before pixman_image_unref"
        );
        assert!(ShmUse::borrow(&buffer).is_none());
        roundtrip(&mut display, &mut state, &connection, &mut queue, &mut events);
        assert_eq!(events.releases, 1);
    }
}

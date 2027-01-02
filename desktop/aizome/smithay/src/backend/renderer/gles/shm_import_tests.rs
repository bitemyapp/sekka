//! Real GLES uploads from client-created SHM pools. The ordinary unit gate can
//! run without EGL; the hardware gate sets SMITHAY_TEST_REQUIRE_GLES=1.

use super::*;
use std::{fs::File, io::Write, os::fd::AsFd, os::unix::net::UnixStream};
use wayland_client::{
    protocol::{wl_callback, wl_compositor, wl_registry, wl_shm, wl_surface},
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_server::{backend::ClientData, protocol::wl_surface::WlSurface, Client, Display};

use crate::{
    backend::egl::{EGLDevice, EGLDisplay},
    wayland::{
        buffer::BufferHandler,
        compositor::{with_states, CompositorClientState, CompositorHandler, CompositorState, SurfaceData},
        shm::{BufferAccessError, ShmHandler, ShmState},
    },
};

const WIDTH: i32 = 64;
const HEIGHT: i32 = 64;

type CacheMap = HashMap<ContextId<GlesTexture>, Arc<GlesTextureInternal>>;

#[derive(Default)]
struct ClientState(CompositorClientState);
impl ClientData for ClientState {}

struct State {
    compositor: CompositorState,
    shm: ShmState,
    surface: Option<WlSurface>,
}

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().0
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        self.surface = Some(surface.clone());
    }

    fn commit(&mut self, _: &WlSurface) {}
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _: &wl_buffer::WlBuffer) {}
}

crate::delegate_compositor!(State);
crate::delegate_shm!(State);

#[derive(Default)]
struct Events {
    globals: Vec<(u32, String)>,
    synced: bool,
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
            state.globals.push((name, interface));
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

wayland_client::delegate_noop!(Events: ignore wl_compositor::WlCompositor);
wayland_client::delegate_noop!(Events: ignore wl_surface::WlSurface);
wayland_client::delegate_noop!(Events: ignore wl_shm::WlShm);
wayland_client::delegate_noop!(Events: ignore wayland_client::protocol::wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(Events: ignore wayland_client::protocol::wl_buffer::WlBuffer);

struct Fixture {
    display: Display<State>,
    state: State,
    client: Client,
    connection: Connection,
    queue: EventQueue<Events>,
    events: Events,
    shm: wl_shm::WlShm,
}

impl Fixture {
    fn new() -> Self {
        let mut display = Display::new().unwrap();
        let mut dh = display.handle();
        let mut state = State {
            compositor: CompositorState::new_v6::<State>(&dh),
            shm: ShmState::new::<State>(&dh, []),
            surface: None,
        };
        let (server, socket) = UnixStream::pair().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        let client = dh
            .insert_client(server, Arc::new(ClientState::default()))
            .unwrap();
        let connection = Connection::from_socket(socket).unwrap();
        let mut queue = connection.new_event_queue();
        let registry = connection.display().get_registry(&queue.handle(), ());
        let mut events = Events::default();
        roundtrip(&connection, &mut queue, &mut events, &mut display, &mut state);
        let global = |interface| {
            events
                .globals
                .iter()
                .find(|(_, name)| name == interface)
                .unwrap()
                .0
        };
        let compositor: wl_compositor::WlCompositor =
            registry.bind(global("wl_compositor"), 6, &queue.handle(), ());
        let shm = registry.bind(global("wl_shm"), 1, &queue.handle(), ());
        compositor.create_surface(&queue.handle(), ());
        roundtrip(&connection, &mut queue, &mut events, &mut display, &mut state);
        Self {
            display,
            state,
            client,
            connection,
            queue,
            events,
            shm,
        }
    }

    fn buffer(&mut self, pixel: [u8; 4]) -> (wl_buffer::WlBuffer, File) {
        let mut file = tempfile::tempfile().unwrap();
        let bytes = pixel.repeat((WIDTH * HEIGHT) as usize);
        file.write_all(&bytes).unwrap();
        let pool = self
            .shm
            .create_pool(file.as_fd(), bytes.len() as i32, &self.queue.handle(), ());
        let buffer = pool.create_buffer(
            0,
            WIDTH,
            HEIGHT,
            WIDTH * 4,
            wl_shm::Format::Argb8888,
            &self.queue.handle(),
            (),
        );
        roundtrip(
            &self.connection,
            &mut self.queue,
            &mut self.events,
            &mut self.display,
            &mut self.state,
        );
        let buffer = self
            .client
            .object_from_protocol_id(&self.display.handle(), buffer.id().protocol_id())
            .unwrap();
        (buffer, file)
    }

    fn with_surface<T>(&self, f: impl FnOnce(&SurfaceData) -> T) -> T {
        with_states(self.state.surface.as_ref().unwrap(), f)
    }
}

fn roundtrip(
    connection: &Connection,
    queue: &mut EventQueue<Events>,
    events: &mut Events,
    display: &mut Display<State>,
    state: &mut State,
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

#[expect(
    clippy::disallowed_macros,
    reason = "The test harness captures driver/skip diagnostics without a tracing subscriber"
)]
fn renderer() -> Option<GlesRenderer> {
    let mut failures = Vec::new();
    match EGLDevice::enumerate() {
        Ok(devices) => {
            for device in devices {
                let attempt = unsafe { EGLDisplay::new(device) }
                    .and_then(|display| EGLContext::new(&display))
                    .map_err(|error| format!("{error:?}"))
                    .and_then(|context| {
                        unsafe { GlesRenderer::new(context) }.map_err(|error| format!("{error:?}"))
                    });
                match attempt {
                    Ok(renderer) => {
                        unsafe { renderer.egl.make_current().unwrap() };
                        for name in [ffi::VENDOR, ffi::RENDERER, ffi::VERSION] {
                            let value = unsafe { renderer.gl.GetString(name) };
                            assert!(!value.is_null());
                            let value = unsafe { CStr::from_ptr(value.cast()) };
                            eprintln!("GLES SHM test: {}", value.to_string_lossy());
                        }
                        return Some(renderer);
                    }
                    Err(error) => failures.push(error),
                }
            }
        }
        Err(error) => failures.push(format!("{error:?}")),
    }
    assert!(
        std::env::var("SMITHAY_TEST_REQUIRE_GLES").as_deref() != Ok("1"),
        "SMITHAY_TEST_REQUIRE_GLES=1 requires a usable EGL/GLES device: {failures:?}"
    );
    eprintln!("SKIP real GLES SHM import test: no usable EGL/GLES device: {failures:?}");
    None
}

fn assert_cached(surface: &SurfaceData, renderer: &GlesRenderer, expected: Option<&GlesTexture>) {
    let cache = surface
        .data_map
        .get::<Arc<Mutex<CacheMap>>>()
        .unwrap()
        .lock()
        .unwrap();
    match expected {
        Some(texture) => assert!(Arc::ptr_eq(
            cache.get(&renderer.context_id()).unwrap(),
            &texture.0
        )),
        None => assert!(
            !cache.contains_key(&renderer.context_id()),
            "a failed guarded upload must leave no texture available for a partial update"
        ),
    }
}

fn pixels(renderer: &mut GlesRenderer, texture: &GlesTexture) -> Vec<u8> {
    let mapping = renderer
        .copy_texture(
            texture,
            Rectangle::from_size((WIDTH, HEIGHT).into()),
            Fourcc::Abgr8888,
        )
        .unwrap();
    let pixels = renderer.map_texture(&mapping).unwrap();
    assert_eq!(pixels.len(), (WIDTH * HEIGHT * 4) as usize);
    pixels.to_vec()
}

fn assert_pixels(renderer: &mut GlesRenderer, texture: &GlesTexture, pixel: [u8; 4]) {
    for actual in pixels(renderer, texture).as_chunks::<4>().0 {
        assert_eq!(*actual, pixel);
    }
}

#[test]
fn shm_import_success_reuses_texture_and_uploads_partial_damage() {
    let Some(mut renderer) = renderer() else { return };
    let mut fixture = Fixture::new();
    let (first, _first_file) = fixture.buffer([0x11, 0x22, 0x33, 0xff]);
    let (second, _second_file) = fixture.buffer([0x44, 0x55, 0x66, 0xff]);
    fixture.with_surface(|surface| {
        let first = renderer.import_shm_buffer(&first, Some(surface), &[]).unwrap();
        assert_cached(surface, &renderer, Some(&first));
        assert_pixels(&mut renderer, &first, [0x33, 0x22, 0x11, 0xff]);
        let damage = Rectangle::from_size((WIDTH / 2, HEIGHT).into());
        let second = renderer
            .import_shm_buffer(&second, Some(surface), &[damage])
            .unwrap();
        assert!(
            Arc::ptr_eq(&first.0, &second.0),
            "a valid upload must reuse the surface texture"
        );
        assert_cached(surface, &renderer, Some(&second));
        for (index, actual) in pixels(&mut renderer, &second)
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
        {
            let expected = if index % (WIDTH as usize) < (WIDTH / 2) as usize {
                [0x66, 0x55, 0x44, 0xff]
            } else {
                [0x33, 0x22, 0x11, 0xff]
            };
            assert_eq!(*actual, expected);
        }
    });
}

fn failed_access_does_not_cache(reuse: bool) {
    let Some(mut renderer) = renderer() else { return };
    let mut fixture = Fixture::new();
    let (valid, _valid_file) = fixture.buffer([0x11, 0x22, 0x33, 0xff]);
    let (broken, broken_file) = fixture.buffer([0x44, 0x55, 0x66, 0xff]);
    fixture.with_surface(|surface| {
        let previous = reuse.then(|| renderer.import_shm_buffer(&valid, Some(surface), &[]).unwrap());
        if let Some(previous) = &previous {
            assert_cached(surface, &renderer, Some(previous));
            assert_pixels(&mut renderer, previous, [0x33, 0x22, 0x11, 0xff]);
        }
        // Truncate only after wl_shm.create_pool/create_buffer were dispatched.
        // The GLES driver reads the real mapping inside with_buffer_contents;
        // Linux raises SIGBUS and the outer guard rejects the completed closure.
        broken_file.set_len(0).unwrap();
        let damage = Rectangle::from_size((WIDTH, HEIGHT).into());
        let result = renderer.import_shm_buffer(&broken, Some(surface), &[damage]);
        assert!(
            matches!(
                result,
                Err(GlesError::BufferAccessError(BufferAccessError::BadMap))
            ),
            "the driver must exercise the outer SIGBUS guard: {result:?}"
        );
        assert_cached(surface, &renderer, None);
    });
}

#[test]
fn shm_import_sigbus_does_not_publish_new_texture() {
    failed_access_does_not_cache(false);
}

#[test]
fn shm_import_sigbus_evicts_reused_texture() {
    failed_access_does_not_cache(true);
}

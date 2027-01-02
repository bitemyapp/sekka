//! Exercise resource teardown through the real Wayland dispatch paths.
use super::*;
use crate::wayland::{
    buffer::BufferHandler,
    shm::{ShmBufferUserData, ShmHandler, ShmState},
    single_pixel_buffer::{SinglePixelBufferState, SinglePixelBufferUserData},
};
use std::{net::Shutdown, os::fd::AsFd, os::unix::net::UnixStream};
use wayland_client::{
    protocol::{wl_buffer as client_buffer, wl_callback, wl_registry, wl_shm, wl_shm_pool},
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1;
use wayland_server::{backend::ClientData, Display};

struct State {
    shm: ShmState,
    destroyed: Vec<u32>,
    hooks: Vec<usize>,
    retained: Option<AttachedBuffer>,
    reenter: bool,
}
impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}
impl BufferHandler for State {
    fn buffer_destroyed(&mut self, buffer: &wl_buffer::WlBuffer) {
        self.destroyed.push(buffer.id().protocol_id());
        if self.reenter {
            drop(self.retained.take());
            drop(AttachedBuffer::pending(buffer.clone()).commit());
            // A sentinel must survive even when all other readers finish in
            // the callback, or this commit can rearm a legacy release.
            assert!(OPAQUE_BUFFER_USES
                .lock()
                .unwrap()
                .0
                .iter()
                .any(|busy| busy.resource == RetainedBufferLookup::of(buffer)));
            self.retained = Some(AttachedBuffer::pending(buffer.clone()).commit());
        }
    }
}
crate::delegate_shm!(State);
crate::delegate_single_pixel_buffer!(State);

#[derive(Default)]
struct Events {
    globals: Vec<(u32, String)>,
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
wayland_client::delegate_noop!(Events: ignore WpSinglePixelBufferManagerV1);
impl ClientData for StateClient {}
struct StateClient;
struct Fixture {
    display: Display<State>,
    state: State,
    client: Client,
    socket: UnixStream,
    connection: Connection,
    queue: EventQueue<Events>,
    events: Events,
    shm: wl_shm::WlShm,
    single_pixel: WpSinglePixelBufferManagerV1,
}
impl Fixture {
    fn new() -> Self {
        let mut display = Display::new().unwrap();
        let mut dh = display.handle();
        let mut state = State {
            shm: ShmState::new::<State>(&dh, []),
            destroyed: vec![],
            hooks: vec![0; 3],
            retained: None,
            reenter: false,
        };
        SinglePixelBufferState::new::<State>(&dh);
        let (server, socket) = UnixStream::pair().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        let client = dh.insert_client(server, Arc::new(StateClient)).unwrap();
        let connection = Connection::from_socket(socket.try_clone().unwrap()).unwrap();
        let mut queue = connection.new_event_queue();
        let registry = connection.display().get_registry(&queue.handle(), ());
        let mut events = Events::default();
        Self::dispatch(&mut display, &mut state, &connection, &mut queue, &mut events);
        let global = |interface| {
            events
                .globals
                .iter()
                .find(|(_, name)| name == interface)
                .unwrap()
                .0
        };
        let shm = registry.bind(global("wl_shm"), 1, &queue.handle(), ());
        let single_pixel = registry.bind(
            global("wp_single_pixel_buffer_manager_v1"),
            1,
            &queue.handle(),
            (),
        );
        Self {
            display,
            state,
            client,
            socket,
            connection,
            queue,
            events,
            shm,
            single_pixel,
        }
    }
    fn dispatch(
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
    fn roundtrip(&mut self) {
        Self::dispatch(
            &mut self.display,
            &mut self.state,
            &self.connection,
            &mut self.queue,
            &mut self.events,
        );
    }
    fn server_buffer(&self, buffer: &client_buffer::WlBuffer) -> wl_buffer::WlBuffer {
        self.client
            .object_from_protocol_id(&self.display.handle(), buffer.id().protocol_id())
            .unwrap()
    }
    fn single_pixel(&mut self) -> (client_buffer::WlBuffer, wl_buffer::WlBuffer) {
        let buffer = self
            .single_pixel
            .create_u32_rgba_buffer(1, 2, 3, u32::MAX, &self.queue.handle(), ());
        self.roundtrip();
        let server = self.server_buffer(&buffer);
        (buffer, server)
    }
    fn shm(&mut self) -> (client_buffer::WlBuffer, wl_buffer::WlBuffer) {
        let file = tempfile::tempfile().unwrap();
        file.set_len(4).unwrap();
        let pool = self.shm.create_pool(file.as_fd(), 4, &self.queue.handle(), ());
        let buffer = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, &self.queue.handle(), ());
        pool.destroy();
        self.roundtrip();
        let server = self.server_buffer(&buffer);
        (buffer, server)
    }
}

#[test]
fn shm_removes_only_the_requested_destruction_hook() {
    for removed in 0..3 {
        let mut f = Fixture::new();
        let (client, buffer) = f.shm();
        let data = buffer.data::<ShmBufferUserData>().unwrap();
        let ids: Vec<_> = (0..3)
            .map(|index| {
                data.add_destruction_hook(move |state, _| {
                    state.downcast_mut::<State>().unwrap().hooks[index] += 1;
                })
            })
            .collect();
        data.remove_destruction_hook(ids[removed].clone());
        data.remove_destruction_hook(ids[removed].clone());
        client.destroy();
        f.roundtrip();
        let mut expected = vec![1; 3];
        expected[removed] = 0;
        assert_eq!(f.state.hooks, expected, "removed hook {removed}");
        assert_eq!(f.state.destroyed, [buffer.id().protocol_id()]);
    }
}
#[test]
fn shm_missing_destruction_hook_is_a_noop() {
    let mut f = Fixture::new();
    let (client, buffer) = f.shm();
    let (_, other) = f.shm();
    let other_data = other.data::<ShmBufferUserData>().unwrap();
    let missing = other_data.add_destruction_hook(|_, _| {});
    let data = buffer.data::<ShmBufferUserData>().unwrap();
    for index in 0..3 {
        data.add_destruction_hook(move |state, _| state.downcast_mut::<State>().unwrap().hooks[index] += 1);
    }
    data.remove_destruction_hook(missing);
    client.destroy();
    f.roundtrip();
    assert_eq!(f.state.hooks, [1, 1, 1]);
    assert_eq!(f.state.destroyed, [buffer.id().protocol_id()]);
}

#[test]
fn single_pixel_live_final_reader_releases_once() {
    let mut f = Fixture::new();
    let (_, buffer) = f.single_pixel();
    let first = AttachedBuffer::pending(buffer.clone()).commit();
    let last = AttachedBuffer::pending(buffer.clone()).commit();
    drop(first);
    f.roundtrip();
    assert_eq!(f.events.releases, 0);
    drop(last);
    f.roundtrip();
    assert_eq!(f.events.releases, 1);
    assert!(f.state.destroyed.is_empty());
}

#[derive(Clone, Copy)]
enum Destruction {
    Request,
    Server,
    Disconnect,
}

fn assert_single_pixel_destroyed(mode: Destruction) {
    let mut f = Fixture::new();
    let (client, buffer) = f.single_pixel();
    f.state.retained = Some(AttachedBuffer::pending(buffer.clone()).commit());
    f.state.reenter = true;
    match mode {
        Destruction::Request => {
            client.destroy();
            f.roundtrip();
        }
        Destruction::Server => {
            f.display
                .handle()
                .backend_handle()
                .destroy_object::<State>(&buffer.id())
                .unwrap();
            f.roundtrip();
        }
        Destruction::Disconnect => {
            f.socket.shutdown(Shutdown::Both).unwrap();
        }
    }
    f.display.dispatch_clients(&mut f.state).unwrap();
    f.display.dispatch_clients(&mut f.state).unwrap();
    assert_eq!(f.state.destroyed, [buffer.id().protocol_id()]);
    assert!(!buffer.is_alive());
    drop(f.state.retained.take());
    assert!(!OPAQUE_BUFFER_USES
        .lock()
        .unwrap()
        .0
        .iter()
        .any(|busy| busy.resource == RetainedBufferLookup::of(&buffer)));
    if !matches!(mode, Destruction::Disconnect) {
        f.roundtrip();
        assert_eq!(f.events.releases, 0);
    }
}
#[test]
fn single_pixel_request_destroy_notifies_once() {
    assert_single_pixel_destroyed(Destruction::Request);
}
#[test]
fn single_pixel_server_destroy_notifies_once() {
    assert_single_pixel_destroyed(Destruction::Server);
}
#[test]
fn single_pixel_disconnect_notifies_once() {
    assert_single_pixel_destroyed(Destruction::Disconnect);
}

#[test]
fn single_pixel_destroy_callback_silences_reentrant_readers_while_resource_is_alive() {
    let mut f = Fixture::new();
    let (_, buffer) = f.single_pixel();
    f.state.retained = Some(AttachedBuffer::pending(buffer.clone()).commit());
    f.state.reenter = true;
    // Cleanup may run before the backend invalidates the resource. Keep that
    // ordering as a control independent of backend choice.
    <SinglePixelBufferState as wayland_server::Dispatch<
        wl_buffer::WlBuffer,
        SinglePixelBufferUserData,
        State,
    >>::destroyed(
        &mut f.state,
        f.client.id(),
        &buffer,
        buffer.data::<SinglePixelBufferUserData>().unwrap(),
    );
    assert!(buffer.is_alive());
    drop(f.state.retained.take());
    f.roundtrip();
    assert_eq!(f.events.releases, 0);
    assert_eq!(f.state.destroyed, [buffer.id().protocol_id()]);
    f.state.reenter = false;
}

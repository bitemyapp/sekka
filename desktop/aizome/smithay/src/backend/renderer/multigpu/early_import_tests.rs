//! Exercise early import over applied protocol trees, including an independently
//! copied SHM ancestor. Require a real device with SMITHAY_TEST_REQUIRE_GLES=1.

use super::*;
use std::{fs::File, io::Write, os::fd::AsFd, os::unix::net::UnixStream};
use wayland_client::{
    protocol::{
        wl_callback, wl_compositor, wl_registry, wl_shm, wl_subcompositor, wl_subsurface, wl_surface,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_server::{backend::ClientData, Client, Display};

use crate::{
    backend::{
        allocator::{dmabuf::DmabufFlags, gbm::GbmDevice},
        renderer::{
            gles::GlesRenderer,
            utils::{on_commit_buffer_handler_with_shm, RendererSurfaceStateUserData},
        },
    },
    wayland::{
        buffer::BufferHandler,
        compositor::{
            get_children, with_states, AttachedBuffer, BufferAssignment, CompositorClientState,
            CompositorHandler, CompositorState, SurfaceAttributes,
        },
        dmabuf::DmabufState,
        shm::{ShmHandler, ShmState},
    },
};

type Manager = GpuManager<gbm::GbmGlesBackend<GlesRenderer, Arc<File>>>;

#[derive(Default)]
struct ClientState(CompositorClientState);
impl ClientData for ClientState {}

struct State {
    compositor: CompositorState,
    shm: ShmState,
}

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().0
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
wayland_server::delegate_dispatch!(State: [wl_buffer::WlBuffer: Dmabuf] => DmabufState);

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
wayland_client::delegate_noop!(Events: ignore wl_subcompositor::WlSubcompositor);
wayland_client::delegate_noop!(Events: ignore wl_subsurface::WlSubsurface);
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
    parent: wl_surface::WlSurface,
    child: wl_surface::WlSurface,
    _role: wl_subsurface::WlSubsurface,
}

impl Fixture {
    fn new() -> Self {
        let display = Display::new().unwrap();
        let mut dh = display.handle();
        let state = State {
            compositor: CompositorState::new_v6::<State>(&dh),
            shm: ShmState::new::<State>(&dh, []),
        };
        let (server, socket) = UnixStream::pair().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        let client = dh
            .insert_client(server, Arc::new(ClientState::default()))
            .unwrap();
        let connection = Connection::from_socket(socket).unwrap();
        let queue = connection.new_event_queue();
        let registry = connection.display().get_registry(&queue.handle(), ());
        let mut fixture = Self::globals(display, state, client, connection, queue, registry);
        fixture.roundtrip();
        fixture
    }

    fn globals(
        mut display: Display<State>,
        mut state: State,
        client: Client,
        connection: Connection,
        mut queue: EventQueue<Events>,
        registry: wl_registry::WlRegistry,
    ) -> Self {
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
        let subcompositor: wl_subcompositor::WlSubcompositor =
            registry.bind(global("wl_subcompositor"), 1, &queue.handle(), ());
        let shm = registry.bind(global("wl_shm"), 1, &queue.handle(), ());
        let parent = compositor.create_surface(&queue.handle(), ());
        let child = compositor.create_surface(&queue.handle(), ());
        let role = subcompositor.get_subsurface(&child, &parent, &queue.handle(), ());
        Self {
            display,
            state,
            client,
            connection,
            queue,
            events,
            shm,
            parent,
            child,
            _role: role,
        }
    }

    fn roundtrip(&mut self) {
        roundtrip(
            &self.connection,
            &mut self.queue,
            &mut self.events,
            &mut self.display,
            &mut self.state,
        );
    }

    fn surface(&self, surface: &wl_surface::WlSurface) -> WlSurface {
        self.client
            .object_from_protocol_id(&self.display.handle(), surface.id().protocol_id())
            .unwrap()
    }

    fn shm_parent(&mut self) {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&[0x33, 0x22, 0x11, 0xff].repeat(16 * 16)).unwrap();
        let pool = self
            .shm
            .create_pool(file.as_fd(), 16 * 16 * 4, &self.queue.handle(), ());
        let buffer = pool.create_buffer(
            0,
            16,
            16,
            16 * 4,
            wl_shm::Format::Argb8888,
            &self.queue.handle(),
            (),
        );
        self.parent.attach(Some(&buffer), 0, 0);
    }

    fn dma_attachment(&self, surface: &wl_surface::WlSurface, allocation: Dmabuf) {
        // Give the renderer a genuine DMA-BUF-backed wl_buffer. Creation is
        // independent of linux-dmabuf validation so only early_import can pick
        // a source node; a successful protocol import would already pick one.
        let buffer = self
            .client
            .create_resource::<wl_buffer::WlBuffer, _, State>(&self.display.handle(), 1, allocation)
            .unwrap();
        with_states(&self.surface(surface), |states| {
            states.cached_state.get::<SurfaceAttributes>().pending().buffer =
                Some(BufferAssignment::NewBuffer(AttachedBuffer::pending(buffer)));
        });
    }

    fn apply(&mut self, manager: &mut Manager, node: DrmNode) {
        self.child.commit();
        self.parent.commit();
        self.roundtrip();
        let parent = self.surface(&self.parent);
        assert_eq!(get_children(&parent), vec![self.surface(&self.child)]);
        // The compositor uses precisely this order for each applied root.
        on_commit_buffer_handler_with_shm::<State>(&parent, |upload| {
            upload.copy(&mut manager.single_renderer(&node).unwrap()).unwrap();
        });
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
    reason = "The test harness captures device/skip diagnostics without a tracing subscriber"
)]
fn manager() -> Option<(Manager, DrmNode)> {
    let mut failures = Vec::new();
    for path in std::fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
    {
        if !path.file_name().unwrap().to_string_lossy().starts_with("renderD") {
            continue;
        }
        let attempt: Result<(Manager, DrmNode), String> = (|| {
            let file = Arc::new(
                File::options()
                    .read(true)
                    .write(true)
                    .open(&path)
                    .map_err(|e| format!("{e:?}"))?,
            );
            let node = DrmNode::from_file(&file).map_err(|e| format!("{e:?}"))?;
            let gbm = GbmDevice::new(file).map_err(|e| format!("{e:?}"))?;
            let mut api = gbm::GbmGlesBackend::default();
            api.add_node(node, gbm).map_err(|e| format!("{e:?}"))?;
            let manager = GpuManager::new(api).map_err(|e| format!("{e:?}"))?;
            if manager.devices.is_empty() {
                return Err("no GLES renderer".into());
            }
            Ok((manager, node))
        })();
        match attempt {
            Ok(manager) => {
                eprintln!("early-import GLES device: {}", path.display());
                return Some(manager);
            }
            Err(error) => failures.push(error),
        }
    }
    assert!(
        std::env::var("SMITHAY_TEST_REQUIRE_GLES").as_deref() != Ok("1"),
        "SMITHAY_TEST_REQUIRE_GLES=1 requires a GBM/GLES device: {failures:?}"
    );
    eprintln!("SKIP real GLES early-import test: no GBM/GLES device: {failures:?}");
    None
}

fn allocation(manager: &mut Manager) -> Dmabuf {
    let buffer = manager.devices[0]
        .allocator()
        .create_buffer(16, 16, Fourcc::Argb8888, &[Modifier::Linear])
        .unwrap();
    buffer.set_node(None);
    buffer
}

#[test]
fn copied_shm_parent_early_imports_applied_dma_child() {
    let Some((mut manager, node)) = manager() else {
        return;
    };
    let mut fixture = Fixture::new();
    fixture.shm_parent();
    let child = allocation(&mut manager);
    fixture.dma_attachment(&fixture.child, child.clone());
    fixture.apply(&mut manager, node);
    let parent = fixture.surface(&fixture.parent);
    with_states(&parent, |states| {
        let data = states
            .data_map
            .get::<RendererSurfaceStateUserData>()
            .unwrap()
            .lock()
            .unwrap();
        assert!(data.is_mapped() && data.is_shm());
        assert!(
            data.buffer().is_none(),
            "the parent must have independent copied content"
        );
        assert!(
            !data.textures.is_empty(),
            "the eager copy must populate the parent cache"
        );
    });
    assert_eq!(
        child.node(),
        None,
        "commit processing must not pre-import the child"
    );
    manager.early_import(node, &parent).unwrap();
    let early_node = child.node();
    // Draw-time import is a recovery path, so the regression is lost warmup,
    // not an unimportable buffer. Exercise that path even on the broken code.
    with_states(&fixture.surface(&fixture.child), |states| {
        let data = states
            .data_map
            .get::<RendererSurfaceStateUserData>()
            .unwrap()
            .lock()
            .unwrap();
        manager
            .single_renderer(&node)
            .unwrap()
            .import_dma_buffer(data.buffer().unwrap(), Some(states), &[])
            .unwrap();
    });
    assert_eq!(child.node(), Some(node), "draw-time import must remain available");
    assert_eq!(
        early_node,
        Some(node),
        "a copied SHM ancestor must not prune its DMA-BUF child"
    );
}

#[test]
fn unmapped_parent_does_not_early_import_dma_child() {
    let Some((mut manager, node)) = manager() else {
        return;
    };
    let mut fixture = Fixture::new();
    let child = allocation(&mut manager);
    fixture.dma_attachment(&fixture.child, child.clone());
    fixture.apply(&mut manager, node);
    manager
        .early_import(node, &fixture.surface(&fixture.parent))
        .unwrap();
    assert_eq!(
        child.node(),
        None,
        "children of an unmapped parent must remain cold"
    );
}

#[test]
fn failed_parent_import_does_not_early_import_dma_child() {
    let Some((mut manager, node)) = manager() else {
        return;
    };
    let mut fixture = Fixture::new();
    let mut builder = Dmabuf::builder((16, 16), Fourcc::Argb8888, Modifier::Linear, DmabufFlags::empty());
    builder.add_plane(File::open("/dev/null").unwrap().into(), 0, 0, 16 * 4);
    fixture.dma_attachment(&fixture.parent, builder.build().unwrap());
    let child = allocation(&mut manager);
    fixture.dma_attachment(&fixture.child, child.clone());
    fixture.apply(&mut manager, node);
    assert!(manager
        .early_import(node, &fixture.surface(&fixture.parent))
        .is_err());
    assert_eq!(
        child.node(),
        None,
        "a failed ancestor import must stop descendant imports"
    );
}

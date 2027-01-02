use super::*;
use std::{os::unix::net::UnixStream, sync::Arc};
use wayland_client::{
    protocol::{
        wl_callback as callback, wl_compositor as compositor, wl_registry as registry,
        wl_subcompositor as subcompositor, wl_subsurface as subsurface, wl_surface as surface,
    },
    Connection, Dispatch as ClientDispatch, EventQueue, QueueHandle,
};
use wayland_server::{backend::ClientData, Client, Display};

use crate::wayland::compositor::{self as api, CompositorClientState};

#[derive(Default)]
struct ClientState(CompositorClientState);
impl ClientData for ClientState {}

struct State {
    compositor: CompositorState,
    surfaces: Vec<WlSurface>,
    expected: Vec<(WlSurface, i32, Point<i32, Logical>, usize)>,
    notifications: Vec<(&'static str, WlSurface)>,
}

impl State {
    fn observe(&mut self, kind: &'static str, surface: &WlSurface) {
        for (surface, scale, location, children) in &self.expected {
            PrivateSurfaceData::with_states(surface, |states| {
                assert_eq!(
                    states
                        .cached_state
                        .get::<SurfaceAttributes>()
                        .current()
                        .buffer_scale,
                    *scale,
                    "every transaction state must precede {kind}"
                );
                assert_eq!(
                    states
                        .cached_state
                        .get::<SubsurfaceCachedState>()
                        .current()
                        .location,
                    *location,
                    "parent positions must precede {kind}"
                );
                assert_eq!(
                    states.cached_state.get::<ChildOrder>().current().children.len(),
                    *children,
                    "parent membership must precede {kind}"
                );
            });
        }
        self.notifications.push((kind, surface.clone()));
    }
}

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().0
    }
    fn new_surface(&mut self, surface: &WlSurface) {
        self.surfaces.push(surface.clone());
        api::add_post_commit_hook::<Self, _>(surface, |state, _, surface| state.observe("hook", surface));
    }
    fn commit(&mut self, surface: &WlSurface) {
        self.observe("commit", surface);
    }
    fn commit_synchronized(&mut self, surface: &WlSurface) {
        self.observe("synchronized", surface);
    }
}

crate::delegate_compositor!(State);

#[derive(Default)]
struct Events {
    globals: Vec<(u32, String)>,
    synced: bool,
}
impl ClientDispatch<registry::WlRegistry, ()> for Events {
    fn event(
        state: &mut Self,
        _: &registry::WlRegistry,
        event: registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let registry::Event::Global { name, interface, .. } = event {
            state.globals.push((name, interface));
        }
    }
}
impl ClientDispatch<callback::WlCallback, ()> for Events {
    fn event(
        state: &mut Self,
        _: &callback::WlCallback,
        _: callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.synced = true;
    }
}
wayland_client::delegate_noop!(Events: ignore compositor::WlCompositor);
wayland_client::delegate_noop!(Events: ignore subcompositor::WlSubcompositor);
wayland_client::delegate_noop!(Events: ignore surface::WlSurface);
wayland_client::delegate_noop!(Events: ignore subsurface::WlSubsurface);

struct Fixture {
    display: Display<State>,
    state: State,
    connection: Connection,
    queue: EventQueue<Events>,
    events: Events,
    compositor: compositor::WlCompositor,
    subcompositor: subcompositor::WlSubcompositor,
}

impl Fixture {
    fn new() -> Self {
        let display = Display::new().unwrap();
        let mut dh = display.handle();
        let state = State {
            compositor: CompositorState::new_v6::<State>(&dh),
            surfaces: Vec::new(),
            expected: Vec::new(),
            notifications: Vec::new(),
        };
        let (server, socket) = UnixStream::pair().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        dh.insert_client(server, Arc::new(ClientState::default()))
            .unwrap();
        let connection = Connection::from_socket(socket).unwrap();
        let queue = connection.new_event_queue();
        let registry = connection.display().get_registry(&queue.handle(), ());
        // The globals are needed before Fixture's typed handles can be built.
        let mut display = display;
        let mut state = state;
        let mut queue = queue;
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
        let compositor = registry.bind(global("wl_compositor"), 6, &queue.handle(), ());
        let subcompositor = registry.bind(global("wl_subcompositor"), 1, &queue.handle(), ());
        Self {
            display,
            state,
            connection,
            queue,
            events,
            compositor,
            subcompositor,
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

    fn surface(&mut self) -> (surface::WlSurface, WlSurface) {
        let surface = self.compositor.create_surface(&self.queue.handle(), ());
        self.roundtrip();
        (surface, self.state.surfaces.last().unwrap().clone())
    }

    fn role(&self, child: &surface::WlSurface, parent: &surface::WlSurface) -> subsurface::WlSubsurface {
        self.subcompositor
            .get_subsurface(child, parent, &self.queue.handle(), ())
    }
}

fn assert_only_anchor(parent: &WlSurface, anchor: &WlSurface) {
    assert_eq!(PrivateSurfaceData::get_children(parent), vec![anchor.clone()]);
    PrivateSurfaceData::with_states(parent, |states| {
        let mut order = states.cached_state.get::<ChildOrder>();
        for snapshot in [order.pending().children.clone(), order.current().children.clone()] {
            assert_eq!(
                snapshot.len(),
                2,
                "teardown must not retain historical order entries"
            );
            assert_eq!(snapshot.iter().filter(|entry| entry.is_none()).count(), 1);
            let role = snapshot.iter().flatten().next().unwrap().upgrade().unwrap();
            assert_eq!(role.data::<SubsurfaceUserData>().unwrap().surface(), anchor);
        }
        let mut positions = states.cached_state.get::<ChildPositions>();
        assert!(
            positions.pending().0.is_empty(),
            "teardown must remove pending positions"
        );
        assert!(positions.current().0.is_empty());
    });
}

fn churn_children(surface_first: bool, applied: bool) {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (anchor, server_anchor) = f.surface();
    let _anchor_role = f.role(&anchor, &parent);
    parent.commit();
    f.roundtrip();
    for _ in 0..32 {
        let (child, _) = f.surface();
        let role = f.role(&child, &parent);
        role.set_position(10, 20);
        if applied {
            parent.commit();
        }
        f.roundtrip();
        // Cover a position request that has never been submitted as well.
        role.set_position(30, 40);
        if surface_first {
            // Invalid under wl_surface's role-before-surface rule. The
            // implementation still must bound metadata during defensive teardown.
            child.destroy();
            f.roundtrip();
            role.destroy();
        } else {
            role.destroy();
            f.roundtrip();
            child.destroy();
        }
        f.roundtrip();
        assert_only_anchor(&server_parent, &server_anchor);
    }
}

#[test]
fn role_first_teardown_removes_unsubmitted_child_metadata() {
    churn_children(false, false);
}
#[test]
fn role_first_teardown_removes_applied_child_metadata() {
    churn_children(false, true);
}
#[test]
fn surface_first_teardown_removes_unsubmitted_child_metadata() {
    churn_children(true, false);
}
#[test]
fn surface_first_teardown_removes_applied_child_metadata() {
    churn_children(true, true);
}

#[test]
fn delayed_parent_snapshot_does_not_restore_destroyed_child_metadata() {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (anchor, server_anchor) = f.surface();
    let _anchor_role = f.role(&anchor, &parent);
    parent.commit();
    f.roundtrip();
    let (child, _) = f.surface();
    let role = f.role(&child, &parent);
    role.set_position(10, 20);
    let barrier = api::Barrier::new(false);
    api::add_blocker(&server_parent, barrier.clone());
    parent.commit();
    f.roundtrip();
    role.destroy();
    child.destroy();
    f.roundtrip();
    barrier.signal();
    server_parent
        .client()
        .unwrap()
        .get_data::<ClientState>()
        .unwrap()
        .0
        .blocker_cleared(&mut f.state, &f.display.handle());
    assert_only_anchor(&server_parent, &server_anchor);
}

#[test]
fn all_transaction_states_precede_hooks_and_callbacks() {
    let mut f = Fixture::new();
    let (root, server_root) = f.surface();
    let (left, server_left) = f.surface();
    let (right, server_right) = f.surface();
    let (leaf, server_leaf) = f.surface();
    let (cousin, server_cousin) = f.surface();
    let left_role = f.role(&left, &root);
    let right_role = f.role(&right, &root);
    let leaf_role = f.role(&leaf, &left);
    let cousin_role = f.role(&cousin, &right);
    for (role, x) in [
        (&left_role, 10),
        (&right_role, 20),
        (&leaf_role, 30),
        (&cousin_role, 40),
    ] {
        role.set_position(x, x);
    }
    for (surface, scale) in [(&root, 2), (&left, 3), (&right, 4), (&leaf, 5), (&cousin, 6)] {
        surface.set_buffer_scale(scale);
    }
    leaf.commit();
    cousin.commit();
    left.commit();
    right.commit();
    f.roundtrip();
    assert!(f.state.notifications.is_empty());
    f.state.expected = vec![
        (server_root.clone(), 2, (0, 0).into(), 3),
        (server_left.clone(), 3, (10, 10).into(), 2),
        (server_right.clone(), 4, (20, 20).into(), 2),
        (server_leaf.clone(), 5, (30, 30).into(), 1),
        (server_cousin.clone(), 6, (40, 40).into(), 1),
    ];
    root.commit();
    f.roundtrip();
    for descendant in [&server_left, &server_right, &server_leaf, &server_cousin] {
        assert_eq!(
            f.state
                .notifications
                .iter()
                .filter(|(kind, surface)| *kind == "hook" && surface == descendant)
                .count(),
            1
        );
        assert_eq!(
            f.state
                .notifications
                .iter()
                .filter(|(kind, surface)| *kind == "synchronized" && surface == descendant)
                .count(),
            1
        );
    }
    assert_eq!(f.state.notifications.len(), 10);
    assert_eq!(f.state.notifications.last(), Some(&("commit", server_root)));
}

#[test]
fn detached_descendant_keeps_independent_notification_after_all_states_apply() {
    let mut f = Fixture::new();
    let (root, server_root) = f.surface();
    let (attached, server_attached) = f.surface();
    let (detached, server_detached) = f.surface();
    let attached_role = f.role(&attached, &root);
    let detached_role = f.role(&detached, &root);
    attached_role.set_position(10, 10);
    detached_role.set_position(20, 20);
    attached.set_buffer_scale(3);
    detached.set_buffer_scale(4);
    root.set_buffer_scale(2);
    attached.commit();
    detached.commit();
    let barrier = api::Barrier::new(false);
    api::add_blocker(&server_root, barrier.clone());
    root.commit();
    f.roundtrip();
    detached_role.destroy();
    f.roundtrip();
    assert!(f.state.notifications.is_empty());
    f.state.expected = vec![
        (server_root.clone(), 2, (0, 0).into(), 2),
        (server_attached.clone(), 3, (10, 10).into(), 1),
        (server_detached.clone(), 4, (0, 0).into(), 1),
    ];
    barrier.signal();
    server_root
        .client()
        .unwrap()
        .get_data::<ClientState>()
        .unwrap()
        .0
        .blocker_cleared(&mut f.state, &f.display.handle());
    assert_eq!(
        f.state.notifications,
        vec![
            ("hook", server_attached.clone()),
            ("synchronized", server_attached),
            ("hook", server_detached.clone()),
            ("commit", server_detached),
            ("hook", server_root.clone()),
            ("commit", server_root),
        ]
    );
}

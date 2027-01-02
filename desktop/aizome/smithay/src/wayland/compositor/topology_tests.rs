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
            let data = snapshot.iter().flatten().next().unwrap().upgrade_data().unwrap();
            assert_eq!(data.udata.surface(), anchor);
        }
        let mut positions = states.cached_state.get::<ChildPositions>();
        assert!(
            positions.pending().0.is_empty(),
            "teardown must remove pending positions"
        );
        assert!(positions.current().0.is_empty());
    });
}

fn assert_subsurface_error(mut f: Fixture, expected: wl_subcompositor::Error) {
    f.connection.display().sync(&f.queue.handle(), ());
    f.connection.flush().unwrap();
    f.display.dispatch_clients(&mut f.state).unwrap();
    f.display.flush_clients().unwrap();
    assert!(f.queue.blocking_dispatch(&mut f.events).is_err());
    let error = f.connection.protocol_error().unwrap();
    assert_eq!(error.object_interface, "wl_subcompositor");
    assert_eq!(error.code, expected as u32);
}

#[test]
fn subsurface_self_parent_reports_bad_parent() {
    let mut f = Fixture::new();
    let (child, _) = f.surface();
    let _invalid = f.role(&child, &child);
    assert_subsurface_error(f, wl_subcompositor::Error::BadParent);
}
#[test]
fn subsurface_ancestor_cycle_reports_bad_parent() {
    for depth in [1, 3] {
        let mut f = Fixture::new();
        let (root, _) = f.surface();
        let mut descendant = root.clone();
        for _ in 0..depth {
            let (child, _) = f.surface();
            let _role = f.role(&child, &descendant);
            descendant = child;
        }
        f.roundtrip();
        let _invalid = f.role(&root, &descendant);
        assert_subsurface_error(f, wl_subcompositor::Error::BadParent);
    }
}
#[test]
fn subsurface_existing_interface_reports_bad_surface() {
    let mut f = Fixture::new();
    let (parent, _) = f.surface();
    let (child, _) = f.surface();
    let _role = f.role(&child, &parent);
    f.roundtrip();
    let _invalid = f.role(&child, &parent);
    assert_subsurface_error(f, wl_subcompositor::Error::BadSurface);
}
#[test]
fn subsurface_invalid_parent_keeps_precedence_over_role_conflicts() {
    // The protocol does not specify precedence for multiply invalid input.
    // Preserve the existing parent-before-role validation order.
    for existing_interface in [false, true] {
        let mut f = Fixture::new();
        let (parent, _) = f.surface();
        let (child, server_child) = f.surface();
        if existing_interface {
            let _role = f.role(&child, &parent);
            f.roundtrip();
        } else {
            api::give_role(&server_child, "test-other-role").unwrap();
        }
        let _invalid = f.role(&child, &child);
        assert_subsurface_error(f, wl_subcompositor::Error::BadParent);
    }
}
#[test]
fn subsurface_conflicting_role_reports_bad_surface() {
    let mut f = Fixture::new();
    let (parent, _) = f.surface();
    let (child, server_child) = f.surface();
    api::give_role(&server_child, "test-other-role").unwrap();
    let _invalid = f.role(&child, &parent);
    assert_subsurface_error(f, wl_subcompositor::Error::BadSurface);
}
#[test]
fn subsurface_valid_nested_tree_is_accepted() {
    let mut f = Fixture::new();
    let (root, server_root) = f.surface();
    let (child, server_child) = f.surface();
    let (grandchild, server_grandchild) = f.surface();
    let _child = f.role(&child, &root);
    let _grandchild = f.role(&grandchild, &child);
    f.roundtrip();
    assert_eq!(api::get_parent(&server_child), Some(server_root));
    assert_eq!(api::get_parent(&server_grandchild), Some(server_child));
    assert!(f.connection.protocol_error().is_none());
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

#[test]
fn blocked_root_keeps_its_child_claim_after_desync() {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (child, server_child) = f.surface();
    let role = f.role(&child, &parent);
    child.set_buffer_scale(3);
    child.commit();
    let barrier = api::Barrier::new(false);
    api::add_blocker(&server_parent, barrier.clone());
    parent.commit();
    f.roundtrip();

    // Retrying an unchanged root constraint may avoid re-indexing its
    // dependencies, but the initial submission must still own this update.
    role.set_desync();
    f.roundtrip();
    assert!(f.state.notifications.is_empty());
    PrivateSurfaceData::with_states(&server_child, |states| {
        assert_eq!(
            states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .buffer_scale,
            1
        );
    });

    f.state.expected = vec![
        (server_parent.clone(), 1, (0, 0).into(), 2),
        (server_child.clone(), 3, (0, 0).into(), 1),
    ];
    barrier.signal();
    server_parent
        .client()
        .unwrap()
        .get_data::<ClientState>()
        .unwrap()
        .0
        .blocker_cleared(&mut f.state, &f.display.handle());
    assert_eq!(
        f.state.notifications,
        vec![
            ("hook", server_child.clone()),
            ("synchronized", server_child),
            ("hook", server_parent.clone()),
            ("commit", server_parent),
        ]
    );
}

#[test]
fn recreated_role_outside_applied_tree_gets_independent_notification() {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (child, server_child) = f.surface();
    let old_role = f.role(&child, &parent);
    let (leaf, server_leaf) = f.surface();
    let _leaf_role = f.role(&leaf, &child);
    leaf.set_buffer_scale(3);
    leaf.commit();
    child.set_buffer_scale(2);
    child.commit();
    let barrier = api::Barrier::new(false);
    api::add_blocker(&server_parent, barrier.clone());
    parent.commit();
    f.roundtrip();
    old_role.destroy();
    let _replacement = f.role(&child, &parent);
    f.roundtrip();
    f.state.expected = vec![
        (server_parent.clone(), 1, (0, 0).into(), 1),
        (server_child.clone(), 2, (0, 0).into(), 2),
        (server_leaf.clone(), 3, (0, 0).into(), 1),
    ];
    barrier.signal();
    server_parent
        .client()
        .unwrap()
        .get_data::<ClientState>()
        .unwrap()
        .0
        .blocker_cleared(&mut f.state, &f.display.handle());
    assert_eq!(
        f.state.notifications,
        vec![
            ("hook", server_child.clone()),
            ("hook", server_leaf.clone()),
            ("synchronized", server_leaf),
            ("commit", server_child),
            ("hook", server_parent.clone()),
            ("commit", server_parent),
        ]
    );
}

fn dead_transaction_member_retries_survivor(parent_dies: bool, live_blocked: bool, server_destroy: bool) {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (child, server_child) = f.surface();
    let role = f.role(&child, &parent);
    f.roundtrip();
    let dead = if parent_dies {
        &server_parent
    } else {
        &server_child
    };
    let survivor = if parent_dies {
        &server_child
    } else {
        &server_parent
    };
    let destruction_observation = Arc::new(std::sync::Mutex::new(None));
    let observed = destruction_observation.clone();
    api::add_destruction_hook::<State, _>(dead, move |_, surface| {
        *observed.lock().unwrap() = Some((
            surface.is_alive(),
            crate::utils::IsAlive::alive(surface),
            surface.client().is_some(),
        ));
    });
    let dead_barrier = api::Barrier::new(false);
    let live_barrier = api::Barrier::new(false);
    api::add_blocker(dead, dead_barrier);
    if live_blocked {
        api::add_blocker(survivor, live_barrier.clone());
    }
    parent.set_buffer_scale(2);
    child.set_buffer_scale(3);
    child.commit();
    parent.commit();
    f.roundtrip();
    assert!(f.state.notifications.is_empty());
    if !parent_dies {
        // Destroy the child role first, as required by wl_surface.destroy.
        role.destroy();
        f.roundtrip();
        assert!(f.state.notifications.is_empty());
    }
    if server_destroy {
        f.display
            .handle()
            .backend_handle()
            .destroy_object::<State>(&dead.id())
            .unwrap();
    } else if parent_dies {
        parent.destroy();
    } else {
        child.destroy();
    }
    f.roundtrip();
    let observation = destruction_observation.lock().unwrap().unwrap();
    assert_eq!(
        observation.0,
        !cfg!(feature = "use_system_lib") && !server_destroy
    );
    assert_eq!(observation.2, !cfg!(feature = "use_system_lib"));
    assert!(
        !observation.1,
        "Smithay marks the surface dead before destruction hooks"
    );
    if live_blocked {
        assert!(
            f.state.notifications.is_empty(),
            "a dead member must not bypass a live blocker"
        );
        live_barrier.signal();
        survivor
            .client()
            .unwrap()
            .get_data::<ClientState>()
            .unwrap()
            .0
            .blocker_cleared(&mut f.state, &f.display.handle());
    }
    let expected_scale = if parent_dies { 3 } else { 2 };
    PrivateSurfaceData::with_states(survivor, |states| {
        assert_eq!(
            states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .buffer_scale,
            expected_scale,
            "surface death must retry the surviving transaction member"
        );
    });
    assert_eq!(
        f.state.notifications,
        vec![("hook", survivor.clone()), ("commit", survivor.clone())]
    );
    assert!(!crate::utils::IsAlive::alive(dead));
}

#[test]
fn client_destroyed_child_retries_parent_transaction() {
    dead_transaction_member_retries_survivor(false, false, false);
    dead_transaction_member_retries_survivor(false, true, false);
}
#[test]
fn client_destroyed_parent_retries_child_transaction() {
    dead_transaction_member_retries_survivor(true, false, false);
    dead_transaction_member_retries_survivor(true, true, false);
}
#[test]
fn server_destroyed_child_retries_parent_transaction() {
    dead_transaction_member_retries_survivor(false, true, true);
    dead_transaction_member_retries_survivor(false, false, true);
}
#[test]
fn server_destroyed_parent_retries_child_transaction() {
    dead_transaction_member_retries_survivor(true, true, true);
    dead_transaction_member_retries_survivor(true, false, true);
}

#[test]
fn orphan_cannot_get_another_role_until_its_existing_interface_is_destroyed() {
    let mut f = Fixture::new();
    let (old_parent, _) = f.surface();
    let (new_parent, _) = f.surface();
    let (child, _) = f.surface();
    let _old_role = f.role(&child, &old_parent);
    old_parent.destroy();
    f.roundtrip();
    let _invalid_role = f.role(&child, &new_parent);
    f.connection.display().sync(&f.queue.handle(), ());
    f.connection.flush().unwrap();
    f.display.dispatch_clients(&mut f.state).unwrap();
    f.display.flush_clients().unwrap();
    assert!(f.queue.blocking_dispatch(&mut f.events).is_err());
    let error = f.connection.protocol_error().unwrap();
    assert_eq!(error.object_interface, "wl_subcompositor");
    assert_eq!(error.code, wl_subcompositor::Error::BadSurface as u32);
}

#[test]
fn orphan_interface_still_rejects_self_stacking() {
    let mut f = Fixture::new();
    let (parent, _) = f.surface();
    let (child, _) = f.surface();
    let role = f.role(&child, &parent);
    parent.destroy();
    f.roundtrip();
    role.place_below(&child);
    f.connection.display().sync(&f.queue.handle(), ());
    f.connection.flush().unwrap();
    f.display.dispatch_clients(&mut f.state).unwrap();
    f.display.flush_clients().unwrap();
    assert!(f.queue.blocking_dispatch(&mut f.events).is_err());
    let error = f.connection.protocol_error().unwrap();
    assert_eq!(error.object_interface, "wl_subsurface");
    assert_eq!(error.code, wl_subsurface::Error::BadSurface as u32);
}

#[test]
fn orphan_interface_destroy_allows_a_new_binding() {
    let mut f = Fixture::new();
    let (old_parent, _) = f.surface();
    let (new_parent, server_parent) = f.surface();
    let (child, server_child) = f.surface();
    let old_role = f.role(&child, &old_parent);
    old_parent.destroy();
    f.roundtrip();
    f.state.notifications.clear();
    old_role.set_position(90, 100);
    old_role.set_desync();
    old_role.set_sync();
    child.set_buffer_scale(2);
    child.commit();
    f.roundtrip();
    assert_eq!(api::get_parent(&server_child), None);
    assert!(!is_effectively_sync(&server_child));
    assert_eq!(
        f.state.notifications,
        vec![("hook", server_child.clone()), ("commit", server_child.clone())]
    );
    old_role.destroy();
    f.roundtrip();
    let new_role = f.role(&child, &new_parent);
    new_role.set_position(30, 40);
    child.set_buffer_scale(3);
    f.state.notifications.clear();
    child.commit();
    f.roundtrip();
    assert!(f.state.notifications.is_empty());
    assert_eq!(api::get_parent(&server_child), Some(server_parent.clone()));
    assert!(is_effectively_sync(&server_child));
    f.state.expected = vec![(server_child.clone(), 3, (30, 40).into(), 1)];
    new_parent.commit();
    f.roundtrip();
    assert!(f
        .state
        .notifications
        .contains(&("synchronized", server_child.clone())));
    let mut visible = Vec::new();
    api::with_surface_tree_upward(
        &server_parent,
        (),
        |_, _, _| api::TraversalAction::DoChildren(()),
        |surface, _, _| visible.push(surface.clone()),
        |_, _, _| true,
    );
    assert_eq!(visible, vec![server_parent, server_child]);
}

#[test]
fn delayed_old_role_snapshots_cannot_reposition_or_restack_a_new_role() {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (child, server_child) = f.surface();
    let old_role = f.role(&child, &parent);
    old_role.set_position(90, 100);
    old_role.place_below(&parent);
    let barrier = api::Barrier::new(false);
    api::add_blocker(&server_parent, barrier.clone());
    parent.commit();
    f.roundtrip();
    old_role.destroy();
    f.roundtrip();
    let new_role = f.role(&child, &parent);
    new_role.set_position(30, 40);
    f.roundtrip();
    barrier.signal();
    server_parent
        .client()
        .unwrap()
        .get_data::<ClientState>()
        .unwrap()
        .0
        .blocker_cleared(&mut f.state, &f.display.handle());
    assert_eq!(api::get_parent(&server_child), Some(server_parent.clone()));
    PrivateSurfaceData::with_states(&server_child, |states| {
        assert_eq!(
            states
                .cached_state
                .get::<SubsurfaceCachedState>()
                .current()
                .location,
            (0, 0).into()
        );
    });
    let mut visible = Vec::new();
    api::with_surface_tree_upward(
        &server_parent,
        (),
        |_, _, _| api::TraversalAction::DoChildren(()),
        |surface, _, _| visible.push(surface.clone()),
        |_, _, _| true,
    );
    assert_eq!(
        visible,
        vec![server_parent.clone()],
        "the old role cannot make the new association visible"
    );
    f.state.expected = vec![(server_child.clone(), 1, (30, 40).into(), 1)];
    parent.commit();
    f.roundtrip();
    let mut visible = Vec::new();
    api::with_surface_tree_upward(
        &server_parent,
        (),
        |_, _, _| api::TraversalAction::DoChildren(()),
        |surface, _, _| visible.push(surface.clone()),
        |_, _, _| true,
    );
    assert_eq!(visible, vec![server_parent, server_child]);
}

#[test]
fn destroyed_child_snapshot_cannot_show_a_replacement() {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (old, _) = f.surface();
    let old_role = f.role(&old, &parent);
    let barrier = api::Barrier::new(false);
    api::add_blocker(&server_parent, barrier.clone());
    parent.commit();
    f.roundtrip();
    old_role.destroy();
    old.destroy();
    f.roundtrip();
    let (replacement, server_replacement) = f.surface();
    let _new_role = f.role(&replacement, &parent);
    f.roundtrip();
    barrier.signal();
    server_parent
        .client()
        .unwrap()
        .get_data::<ClientState>()
        .unwrap()
        .0
        .blocker_cleared(&mut f.state, &f.display.handle());
    let mut visible = Vec::new();
    api::with_surface_tree_downward(
        &server_parent,
        (),
        |_, _, _| api::TraversalAction::DoChildren(()),
        |surface, _, _| visible.push(surface.clone()),
        |_, _, _| true,
    );
    assert_eq!(visible, vec![server_parent.clone()]);
    parent.commit();
    f.roundtrip();
    let mut visible = Vec::new();
    api::with_surface_tree_downward(
        &server_parent,
        (),
        |_, _, _| api::TraversalAction::DoChildren(()),
        |surface, _, _| visible.push(surface.clone()),
        |_, _, _| true,
    );
    assert_eq!(visible, vec![server_replacement, server_parent]);
}

#[test]
fn destroyed_role_is_absent_during_same_dispatch_parent_commit_hook() {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (child, server_child) = f.surface();
    let role = f.role(&child, &parent);
    parent.commit();
    f.roundtrip();
    let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hook_observed = observed.clone();
    api::add_post_commit_hook::<State, _>(&server_parent, move |_, _, surface| {
        let mut seen = hook_observed.lock().unwrap();
        api::with_surface_tree_downward(
            surface,
            (),
            |_, _, _| api::TraversalAction::DoChildren(()),
            |surface, _, _| seen.push(surface.id()),
            |_, _, _| true,
        );
    });
    role.destroy();
    parent.commit();
    f.roundtrip();
    assert!(
        !observed.lock().unwrap().contains(&server_child.id()),
        "a destroyed role is invisible before deferred destruction callbacks finish"
    );
}

#[test]
fn server_destroyed_role_is_absent_before_destructor_dispatch() {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (child, server_child) = f.surface();
    let _role = f.role(&child, &parent);
    parent.commit();
    f.roundtrip();
    let role = PrivateSurfaceData::with_states(&server_parent, |states| {
        states
            .cached_state
            .get::<ChildOrder>()
            .current()
            .children
            .iter()
            .flatten()
            .next()
            .unwrap()
            .id
            .clone()
    });
    f.display
        .handle()
        .backend_handle()
        .destroy_object::<State>(&role)
        .unwrap();
    let mut seen = Vec::new();
    api::with_surface_tree_downward(
        &server_parent,
        (),
        |_, _, _| api::TraversalAction::DoChildren(()),
        |surface, _, _| seen.push(surface.clone()),
        |_, _, _| true,
    );
    assert!(
        !seen.contains(&server_child),
        "backend role destruction takes effect before deferred destructor dispatch"
    );
}

#[test]
fn other_deferred_dead_roles_retire_their_own_metadata() {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (left, server_left) = f.surface();
    let (right, server_right) = f.surface();
    let _left_role = f.role(&left, &parent);
    let right_role = f.role(&right, &parent);
    parent.commit();
    f.roundtrip();
    let role = PrivateSurfaceData::with_states(&server_parent, |states| {
        states
            .cached_state
            .get::<ChildOrder>()
            .current()
            .children
            .iter()
            .flatten()
            .find(|entry| entry.upgrade_data().unwrap().udata.surface() == &server_left)
            .unwrap()
            .id
            .clone()
    });
    f.display
        .handle()
        .backend_handle()
        .destroy_object::<State>(&role)
        .unwrap();
    right_role.destroy();
    parent.commit();
    f.roundtrip();
    assert_eq!(api::get_parent(&server_left), None);
    assert_eq!(api::get_parent(&server_right), None);
    assert!(PrivateSurfaceData::get_children(&server_parent).is_empty());
    PrivateSurfaceData::with_states(&server_parent, |states| {
        let mut order = states.cached_state.get::<ChildOrder>();
        assert_eq!(order.pending().children.len(), 1);
        assert_eq!(order.current().children.len(), 1);
    });
    let _left_new = f.role(&left, &parent);
    let _right_new = f.role(&right, &parent);
    parent.commit();
    f.roundtrip();
    let mut seen = Vec::new();
    api::with_surface_tree_downward(
        &server_parent,
        (),
        |_, _, _| api::TraversalAction::DoChildren(()),
        |surface, _, _| seen.push(surface.clone()),
        |_, _, _| true,
    );
    assert_eq!(seen, vec![server_right, server_left, server_parent]);
}

#[test]
fn delayed_order_does_not_keep_destroyed_role_user_data_alive() {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (child, _) = f.surface();
    let role = f.role(&child, &parent);
    parent.commit();
    f.roundtrip();
    let data = PrivateSurfaceData::with_states(&server_parent, |states| {
        states
            .cached_state
            .get::<ChildOrder>()
            .current()
            .children
            .iter()
            .flatten()
            .next()
            .unwrap()
            .upgrade_data()
            .map(|data| Arc::downgrade(&data))
            .unwrap()
    });
    assert!(data.upgrade().is_some());
    let barrier = api::Barrier::new(false);
    api::add_blocker(&server_parent, barrier.clone());
    role.place_below(&parent);
    parent.commit();
    f.roundtrip();
    role.destroy();
    f.roundtrip();
    assert!(
        data.upgrade().is_none(),
        "cached order only weakly references the existing role allocation"
    );
    barrier.signal();
    server_parent
        .client()
        .unwrap()
        .get_data::<ClientState>()
        .unwrap()
        .0
        .blocker_cleared(&mut f.state, &f.display.handle());
    let mut seen = Vec::new();
    api::with_surface_tree_downward(
        &server_parent,
        (),
        |_, _, _| api::TraversalAction::DoChildren(()),
        |surface, _, _| seen.push(surface.clone()),
        |_, _, _| true,
    );
    assert_eq!(seen, vec![server_parent]);
}

fn current_handle(parent: &WlSurface) -> SubsurfaceHandle {
    PrivateSurfaceData::with_states(parent, |states| {
        states
            .cached_state
            .get::<ChildOrder>()
            .current()
            .children
            .iter()
            .flatten()
            .next()
            .unwrap()
            .clone()
    })
}

#[test]
fn subsurface_lookup_matches_weak_liveness_through_client_kill() {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (child, _) = f.surface();
    let _role = f.role(&child, &parent);
    parent.commit();
    f.roundtrip();
    let entry = current_handle(&server_parent);
    let role = WlSubsurface::from_id(&f.display.handle(), entry.id.clone()).unwrap();
    let weak = role.downgrade();
    let client_id = role.client().unwrap().id();
    drop(role);
    assert_eq!(entry.upgrade_data().is_some(), weak.upgrade().is_ok());
    f.display.handle().backend_handle().kill_client(
        client_id.clone(),
        wayland_server::backend::DisconnectReason::ConnectionClosed,
    );
    // Rust defers client-map cleanup; match each backend's existing weak semantics.
    assert_eq!(entry.upgrade_data().is_some(), weak.upgrade().is_ok());
    f.display.dispatch_clients(&mut f.state).unwrap();
    assert_eq!(entry.upgrade_data().is_some(), weak.upgrade().is_ok());
    // This public call performs Rust cleanup even if epoll has no events.
    let _ = f
        .display
        .backend()
        .dispatch_single_client(&mut f.state, client_id);
    assert!(entry.upgrade_data().is_none());
    assert!(weak.upgrade().is_err());
}

#[test]
fn subsurface_lookup_matches_weak_liveness_through_socket_disconnect() {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (child, _) = f.surface();
    let _role = f.role(&child, &parent);
    parent.commit();
    f.roundtrip();
    let entry = current_handle(&server_parent);
    let weak = WlSubsurface::from_id(&f.display.handle(), entry.id.clone())
        .unwrap()
        .downgrade();
    let socket = UnixStream::from(f.connection.backend().poll_fd().try_clone_to_owned().unwrap());
    socket.shutdown(std::net::Shutdown::Both).unwrap();
    assert_eq!(entry.upgrade_data().is_some(), weak.upgrade().is_ok());
    f.display.dispatch_clients(&mut f.state).unwrap();
    assert!(entry.upgrade_data().is_none());
    assert!(weak.upgrade().is_err());
}

#[test]
fn subsurface_lookup_dies_with_display_and_does_not_keep_it_alive() {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (child, _) = f.surface();
    let _role = f.role(&child, &parent);
    parent.commit();
    f.roundtrip();
    let entry = current_handle(&server_parent);
    let weak = WlSubsurface::from_id(&f.display.handle(), entry.id.clone())
        .unwrap()
        .downgrade();
    drop(f);
    assert!(entry.upgrade_data().is_none());
    assert!(weak.upgrade().is_err());
}

#[test]
fn subsurface_lookup_does_not_resolve_a_recreated_role() {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (child, _) = f.surface();
    let role = f.role(&child, &parent);
    parent.commit();
    f.roundtrip();
    let old = current_handle(&server_parent);
    role.destroy();
    f.roundtrip();
    let _new_role = f.role(&child, &parent);
    parent.commit();
    f.roundtrip();
    let new = current_handle(&server_parent);
    assert!(old.upgrade_data().is_none());
    assert!(new.upgrade_data().is_some());
    assert!(old != new);
}

#[test]
fn subsurface_handle_keeps_the_original_weak_storage_size() {
    use std::mem::size_of;
    assert_eq!(
        size_of::<SubsurfaceHandle>(),
        size_of::<wayland_server::Weak<WlSubsurface>>()
    );
    assert_eq!(
        size_of::<Option<SubsurfaceHandle>>(),
        size_of::<Option<wayland_server::Weak<WlSubsurface>>>()
    );
}

#[test]
fn subsurface_backend_data_replacement_updates_tree_lookup() {
    use wayland_client::Proxy;
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (left, server_left) = f.surface();
    let (right, server_right) = f.surface();
    let left_role = f.role(&left, &parent);
    let right_role = f.role(&right, &parent);
    parent.commit();
    f.roundtrip();
    let client = server_parent.client().unwrap();
    let left_role = client
        .object_from_protocol_id::<WlSubsurface>(&f.display.handle(), left_role.id().protocol_id())
        .unwrap();
    let right_role = client
        .object_from_protocol_id::<WlSubsurface>(&f.display.handle(), right_role.id().protocol_id())
        .unwrap();
    let backend = f.display.handle().backend_handle();
    // Holding the old allocation makes stale remembered-data lookups observable.
    let old = backend.get_object_data::<State>(left_role.id()).unwrap();
    let replacement = backend.get_object_data::<State>(right_role.id()).unwrap();
    backend
        .set_object_data::<State>(left_role.id(), replacement)
        .unwrap();
    let mut visible = Vec::new();
    api::with_surface_tree_downward(
        &server_parent,
        (),
        |_, _, _| api::TraversalAction::DoChildren(()),
        |surface, _, _| visible.push(surface.clone()),
        |_, _, _| true,
    );
    backend.set_object_data::<State>(left_role.id(), old).unwrap();
    assert_eq!(
        visible,
        vec![server_right, server_parent],
        "lookup must consult current backend data and validate the role identity"
    );
    assert!(!visible.contains(&server_left));
}

struct ForeignSubsurfaceData;
impl wayland_server::backend::ObjectData<State> for ForeignSubsurfaceData {
    fn request(
        self: Arc<Self>,
        _: &wayland_server::backend::Handle,
        _: &mut State,
        _: wayland_server::backend::ClientId,
        _: wayland_server::backend::protocol::Message<
            wayland_server::backend::ObjectId,
            std::os::fd::OwnedFd,
        >,
    ) -> Option<Arc<dyn wayland_server::backend::ObjectData<State>>> {
        unreachable!("no requests use replacement data")
    }
    fn destroyed(
        self: Arc<Self>,
        _: &wayland_server::backend::Handle,
        _: &mut State,
        _: wayland_server::backend::ClientId,
        _: wayland_server::backend::ObjectId,
    ) {
    }
}

#[test]
fn subsurface_lookup_reports_unexpected_backend_data_without_poisoning_lock() {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (child, server_child) = f.surface();
    let _role = f.role(&child, &parent);
    parent.commit();
    f.roundtrip();
    let entry = current_handle(&server_parent);
    let backend = f.display.handle().backend_handle();
    let old = backend.get_object_data::<State>(entry.id.clone()).unwrap();
    backend
        .set_object_data::<State>(entry.id.clone(), Arc::new(ForeignSubsurfaceData))
        .unwrap();
    let fresh_role = WlSubsurface::from_id(&f.display.handle(), entry.id.clone()).unwrap();
    assert!(fresh_role.data::<SubsurfaceUserData>().is_none());
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| entry.upgrade_data()));
    assert!(
        panic.is_err(),
        "unexpected user-data types are compositor invariant failures"
    );
    backend.set_object_data::<State>(entry.id.clone(), old).unwrap();
    assert_eq!(entry.upgrade_data().unwrap().udata.surface(), &server_child);
}

// Diagnostic control: dropping the last backend owner is allowed without
// reentering the surface APIs whose locks traversal holds.
#[test]
fn traversal_observes_backend_owner_drop_between_children() {
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (left, _) = f.surface();
    let (right, _) = f.surface();
    let _left_role = f.role(&left, &parent);
    let _right_role = f.role(&right, &parent);
    parent.commit();
    f.roundtrip();
    let mut owner = Some(f);
    let mut seen = Vec::new();
    api::with_surface_tree_downward(
        &server_parent,
        (),
        |_, _, _| api::TraversalAction::DoChildren(()),
        |surface, _, _| {
            seen.push(surface.clone());
            drop(owner.take());
        },
        |_, _, _| true,
    );
    assert_eq!(
        seen.len(),
        2,
        "after owner drop only the entered child and parent should be processed"
    );
}

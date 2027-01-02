
#[test]
fn proposal_retention_and_representation_diagnostic() {
    use std::mem::size_of;
    println!("PROPOSAL_SIZE handle={} option_handle={} weak_role={} option_weak_role={} surface={} role_id={}", size_of::<SubsurfaceHandle>(), size_of::<Option<SubsurfaceHandle>>(), size_of::<wayland_server::Weak<WlSubsurface>>(), size_of::<Option<wayland_server::Weak<WlSubsurface>>>(), size_of::<WlSurface>(), size_of::<ObjectId>());
    let mut f = Fixture::new();
    let (parent, server_parent) = f.surface();
    let (child, server_child) = f.surface();
    let role = f.role(&child, &parent);
    parent.commit();
    f.roundtrip();
    let data = Arc::downgrade(&f.display.handle().backend_handle().get_object_data::<State>(server_child.id()).unwrap());
    let barrier = api::Barrier::new(false);
    api::add_blocker(&server_parent, barrier.clone());
    role.place_below(&parent);
    parent.commit();
    f.roundtrip();
    role.destroy();
    child.destroy();
    f.roundtrip();
    f.state.surfaces.clear();
    f.state.expected.clear();
    f.state.notifications.clear();
    drop(server_child);
    println!("PROPOSAL_CHILD_ALLOCATION_AFTER_TEARDOWN={}", data.upgrade().is_some());
    PrivateSurfaceData::with_states(&server_parent, |states| {
        let mut order = states.cached_state.get::<ChildOrder>();
        println!("PROPOSAL_LIVE_ORDER_COUNTS pending={} current={}", order.pending().children.len(), order.current().children.len());
    });
    barrier.signal();
    server_parent.client().unwrap().get_data::<ClientState>().unwrap().0.blocker_cleared(&mut f.state, &f.display.handle());
    println!("PROPOSAL_CHILD_ALLOCATION_AFTER_UNBLOCK={}", data.upgrade().is_some());
    assert!(data.upgrade().is_none(), "completed old snapshot must release dead child allocation");
}

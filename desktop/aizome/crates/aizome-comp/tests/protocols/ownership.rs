//! Subsurface roles, parent topology snapshots, and buffer reads have
//! separate lifetimes. Changing one must not strand another or make a
//! pending child visible before its parent submits the addition.

use super::*;
use wayland_protocols::wp::linux_dmabuf::zv1::client::{zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1};

const APP_ID: &str = "org.example.ownership";
const BACKGROUND: u32 = 0x2266cc;
const CHILD: u32 = 0x22aa44;
const SIBLING: u32 = 0xaa2244;
const CHILD_SIZE: (i32, i32) = (60, 40);
const CHILD_POSITION: (i32, i32) = (100, 80);
const CHILD_CENTER: (i32, i32) = (CHILD_SIZE.0 / 2, CHILD_SIZE.1 / 2);
const DMA_SIZE: i32 = 64;

fn orphan_recreation_requires_destroying_the_existing_interface(renderer: &str) {
    let (c, _) = start_with_renderer(renderer);
    let mut a = Client::new(&c, APP_ID);
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let parent = a.compositor.create_surface(&a.qh, ());
    let child = a.compositor.create_surface(&a.qh, ());
    let _old_role = sc.get_subsurface(&child, &parent, &a.qh, ());
    parent.destroy();
    a.roundtrip();
    let _invalid_role = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    // Core XML forbids a second interface even after the old parent dies.
    assert!(a.queue.roundtrip(&mut a.state).is_err(), "an orphan still has an existing wl_subsurface object");
    let error = a.conn.protocol_error().unwrap();
    assert_eq!(error.object_interface, "wl_subcompositor");
    assert_eq!(error.code, wl_subcompositor::Error::BadSurface as u32);
    assert!(matches!(c.request(Request::Version), Response::Version { .. }));
}

#[test]
fn orphan_recreation_requires_role_destruction_gles() {
    orphan_recreation_requires_destroying_the_existing_interface("gles");
}

#[test]
fn orphan_recreation_requires_role_destruction_pixman() {
    orphan_recreation_requires_destroying_the_existing_interface("pixman");
}

fn orphan_interface_still_rejects_self_stacking(renderer: &str) {
    let (c, _) = start_with_renderer(renderer);
    let mut a = Client::new(&c, APP_ID);
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let parent = a.compositor.create_surface(&a.qh, ());
    let child = a.compositor.create_surface(&a.qh, ());
    let role = sc.get_subsurface(&child, &parent, &a.qh, ());
    parent.destroy();
    a.roundtrip();
    role.place_above(&child);
    assert!(a.queue.roundtrip(&mut a.state).is_err());
    let error = a.conn.protocol_error().unwrap();
    assert_eq!(error.object_interface, "wl_subsurface");
    assert_eq!(error.code, wl_subsurface::Error::BadSurface as u32);
    assert!(matches!(c.request(Request::Version), Response::Version { .. }));
}

#[test]
fn orphan_interface_still_rejects_self_stacking_gles() {
    orphan_interface_still_rejects_self_stacking("gles");
}

#[test]
fn orphan_interface_still_rejects_self_stacking_pixman() {
    orphan_interface_still_rejects_self_stacking("pixman");
}

fn orphan_destroy_permits_recreation(renderer: &str) {
    let (c, _) = start_with_renderer(renderer);
    let mut a = Client::new(&c, APP_ID);
    let g = c.window(APP_ID).unwrap().geometry;
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let parent = a.compositor.create_surface(&a.qh, ());
    let child = a.compositor.create_surface(&a.qh, ());
    let old_role = sc.get_subsurface(&child, &parent, &a.qh, ());
    parent.destroy();
    a.roundtrip();
    old_role.set_position(10, 20);
    old_role.set_sync();
    old_role.set_desync();
    a.roundtrip();
    old_role.destroy();
    let role = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    role.set_position(CHILD_POSITION.0, CHILD_POSITION.1);
    let image = a.buffer(CHILD_SIZE.0, CHILD_SIZE.1, CHILD);
    commit_buffer(&child, &image, CHILD_SIZE);
    a.roundtrip();
    let sample = || {
        c.settle();
        c.screenshot().px(g.x + CHILD_POSITION.0 + CHILD_CENTER.0, g.y + CHILD_POSITION.1 + CHILD_CENTER.1)
    };
    assert_eq!(sample(), rgb(BACKGROUND), "the new role starts synchronized and waits for parent membership");
    a.surface.commit();
    a.roundtrip();
    assert_eq!(sample(), rgb(CHILD), "the new role applies its own position and content");
    role.place_below(&a.surface);
    a.surface.commit();
    a.roundtrip();
    assert_eq!(sample(), rgb(BACKGROUND), "the new role owns stacking");
    role.place_above(&a.surface);
    role.set_desync();
    a.surface.commit();
    a.roundtrip();
    let replacement = a.buffer(CHILD_SIZE.0, CHILD_SIZE.1, SIBLING);
    commit_buffer(&child, &replacement, CHILD_SIZE);
    a.roundtrip();
    assert_eq!(sample(), rgb(SIBLING), "the new role owns desynchronized commits");
}

#[test]
fn orphan_destroy_permits_recreation_gles() {
    orphan_destroy_permits_recreation("gles");
}

#[test]
fn orphan_destroy_permits_recreation_pixman() {
    orphan_destroy_permits_recreation("pixman");
}

fn delayed_old_role_snapshot_cannot_alias_recreation(renderer: &str) {
    let (c, _) = start_with_renderer(renderer);
    let mut a = Client::new(&c, APP_ID);
    let g = c.window(APP_ID).unwrap().geometry;
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let old_role = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    old_role.set_position(10, 20);
    old_role.place_below(&a.surface);
    let manager: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let timer = manager.get_timer(&a.surface, &a.qh, ());
    delay_commit(&timer, Duration::from_secs(2));
    a.surface.commit();
    a.roundtrip();
    old_role.destroy();
    let role = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    role.set_desync();
    role.set_position(CHILD_POSITION.0, CHILD_POSITION.1);
    let image = a.buffer(CHILD_SIZE.0, CHILD_SIZE.1, CHILD);
    commit_buffer(&child, &image, CHILD_SIZE);
    a.roundtrip();
    std::thread::sleep(Duration::from_millis(2200));
    a.roundtrip();
    c.settle();
    let img = c.screenshot();
    for (x, y) in [(0, 0), (10, 20), CHILD_POSITION] {
        assert_px(
            &img,
            g.x + x + CHILD_CENTER.0,
            g.y + y + CHILD_CENTER.1,
            rgb(BACKGROUND),
            "the historical role cannot expose the new association",
        );
    }
    a.surface.commit();
    a.roundtrip();
    wait_for_pixel(&c, g.x + CHILD_POSITION.0 + CHILD_CENTER.0, g.y + CHILD_POSITION.1 + CHILD_CENTER.1, CHILD);
    timer.destroy();
}

#[test]
fn delayed_old_role_snapshot_cannot_alias_recreation_gles() {
    delayed_old_role_snapshot_cannot_alias_recreation("gles");
}

#[test]
fn delayed_old_role_snapshot_cannot_alias_recreation_pixman() {
    delayed_old_role_snapshot_cannot_alias_recreation("pixman");
}

fn releases(buffer: &wl_buffer::WlBuffer) -> usize {
    buffer.data::<AtomicUsize>().unwrap().load(Ordering::Relaxed)
}

fn commit_buffer(surface: &wl_surface::WlSurface, buffer: &wl_buffer::WlBuffer, size: (i32, i32)) {
    surface.attach(Some(buffer), 0, 0);
    surface.damage_buffer(0, 0, size.0, size.1);
    surface.commit();
}

fn wait_for_release(client: &mut Client, buffer: &wl_buffer::WlBuffer, expected: usize) {
    client.wait("the buffer's final read to end", |_| releases(buffer) >= expected);
    assert_eq!(releases(buffer), expected, "one release when the buffer becomes idle");
}

fn delay_commit(timer: &wp_commit_timer_v1::WpCommitTimerV1, delay: Duration) {
    use aizome_comp_core::smithay::reexports::rustix::time::{ClockId, clock_gettime};

    let now = clock_gettime(ClockId::Monotonic);
    let at = Duration::new(now.tv_sec as u64, now.tv_nsec as u32) + delay;
    timer.set_timestamp((at.as_secs() >> 32) as u32, at.as_secs() as u32, at.subsec_nanos());
}

fn wait_for_pixel(c: &Compositor, x: i32, y: i32, color: u32) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let img = c.screenshot();
        if near(img.px(x, y), rgb(color)) {
            return;
        }
        assert!(Instant::now() < deadline, "the delayed commit did not appear: {:?}", img.px(x, y));
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[derive(Clone, Copy, Debug)]
enum Detachment {
    ChildRoleBeforeCommit,
    ChildRoleAfterCommit,
    ParentRole,
    ParentSurface,
    EndInheritedSynchronization,
}

/// The null attachment must replace the child's read even when the role
/// that originally made it synchronized has disappeared.
fn detached_child_releases_its_replaced_buffer(renderer: &str, detachment: Detachment) {
    let (c, _) = start_with_renderer(renderer);
    let mut a = Client::new(&c, APP_ID);
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let parent = a.compositor.create_surface(&a.qh, ());
    let parent_role = sc.get_subsurface(&parent, &a.surface, &a.qh, ());
    let child = a.compositor.create_surface(&a.qh, ());
    let owner = if matches!(detachment, Detachment::ChildRoleBeforeCommit) { &a.surface } else { &parent };
    let role = sc.get_subsurface(&child, owner, &a.qh, ());
    role.set_desync();
    let image = a.buffer(CHILD_SIZE.0, CHILD_SIZE.1, CHILD);
    if matches!(detachment, Detachment::ChildRoleBeforeCommit) {
        role.destroy();
    }
    commit_buffer(&child, &image, CHILD_SIZE);
    a.roundtrip();
    match detachment {
        Detachment::ChildRoleAfterCommit => role.destroy(),
        Detachment::ParentRole => parent_role.destroy(),
        Detachment::ParentSurface => {
            parent_role.destroy();
            parent.destroy();
        }
        Detachment::EndInheritedSynchronization => parent_role.set_desync(),
        Detachment::ChildRoleBeforeCommit => {}
    }
    child.attach(None, 0, 0);
    child.commit();
    a.roundtrip();
    wait_for_release(&mut a, &image, 1);

    if !matches!(detachment, Detachment::ChildRoleBeforeCommit | Detachment::ChildRoleAfterCommit) {
        role.destroy();
    }
    child.destroy();
    a.roundtrip();
    assert_eq!(releases(&image), 1, "surface teardown must not release the buffer twice ({detachment:?})");
}

#[test]
fn child_role_destroyed_before_commit_releases_replacement_gles() {
    detached_child_releases_its_replaced_buffer("gles", Detachment::ChildRoleBeforeCommit);
}

#[test]
fn child_role_destroyed_before_commit_releases_replacement_pixman() {
    detached_child_releases_its_replaced_buffer("pixman", Detachment::ChildRoleBeforeCommit);
}

#[test]
fn child_role_destroyed_after_commit_releases_replacement_gles() {
    detached_child_releases_its_replaced_buffer("gles", Detachment::ChildRoleAfterCommit);
}

#[test]
fn child_role_destroyed_after_commit_releases_replacement_pixman() {
    detached_child_releases_its_replaced_buffer("pixman", Detachment::ChildRoleAfterCommit);
}

#[test]
fn parent_role_destroyed_releases_child_replacement_gles() {
    detached_child_releases_its_replaced_buffer("gles", Detachment::ParentRole);
}

#[test]
fn parent_role_destroyed_releases_child_replacement_pixman() {
    detached_child_releases_its_replaced_buffer("pixman", Detachment::ParentRole);
}

#[test]
fn parent_surface_destroyed_releases_child_replacement_gles() {
    detached_child_releases_its_replaced_buffer("gles", Detachment::ParentSurface);
}

#[test]
fn parent_surface_destroyed_releases_child_replacement_pixman() {
    detached_child_releases_its_replaced_buffer("pixman", Detachment::ParentSurface);
}

#[test]
fn ending_inherited_sync_releases_child_replacement_gles() {
    detached_child_releases_its_replaced_buffer("gles", Detachment::EndInheritedSynchronization);
}

#[test]
fn ending_inherited_sync_releases_child_replacement_pixman() {
    detached_child_releases_its_replaced_buffer("pixman", Detachment::EndInheritedSynchronization);
}

#[derive(Clone, Copy, Debug)]
enum ChildMode {
    Synchronized,
    DesynchronizedBeforeCommit,
    DesynchronizedAfterCommit,
}

/// A child can apply its own content independently; adding it to the
/// visible tree and applying its position still require a parent commit.
fn child_addition_waits_for_parent(renderer: &str, mode: ChildMode) {
    let (c, _) = start_with_renderer(renderer);
    let mut a = Client::new(&c, APP_ID);
    let g = c.window(APP_ID).unwrap().geometry;
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let role = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    role.set_position(CHILD_POSITION.0, CHILD_POSITION.1);
    let image = a.buffer(CHILD_SIZE.0, CHILD_SIZE.1, CHILD);
    if matches!(mode, ChildMode::DesynchronizedBeforeCommit) {
        role.set_desync();
    }
    commit_buffer(&child, &image, CHILD_SIZE);
    let sample = || {
        c.settle();
        let img = c.screenshot();
        [
            img.px(g.x + CHILD_CENTER.0, g.y + CHILD_CENTER.1),
            img.px(g.x + CHILD_POSITION.0 + CHILD_CENTER.0, g.y + CHILD_POSITION.1 + CHILD_CENTER.1),
        ]
    };
    a.roundtrip();
    assert_eq!(sample(), [rgb(BACKGROUND); 2], "a child commit cannot submit its addition ({mode:?})");
    if matches!(mode, ChildMode::DesynchronizedAfterCommit) {
        role.set_desync();
    }
    a.roundtrip();
    assert_eq!(sample(), [rgb(BACKGROUND); 2], "changing sync mode cannot submit the addition ({mode:?})");
    a.surface.commit();
    a.roundtrip();
    assert_eq!(sample(), [rgb(BACKGROUND), rgb(CHILD)], "the parent submits the addition and position together");
}

#[test]
fn synchronized_child_addition_waits_for_parent_gles() {
    child_addition_waits_for_parent("gles", ChildMode::Synchronized);
}

#[test]
fn synchronized_child_addition_waits_for_parent_pixman() {
    child_addition_waits_for_parent("pixman", ChildMode::Synchronized);
}

#[test]
fn child_desynchronized_before_commit_waits_for_parent_addition_gles() {
    child_addition_waits_for_parent("gles", ChildMode::DesynchronizedBeforeCommit);
}

#[test]
fn child_desynchronized_before_commit_waits_for_parent_addition_pixman() {
    child_addition_waits_for_parent("pixman", ChildMode::DesynchronizedBeforeCommit);
}

#[test]
fn child_desynchronized_after_commit_waits_for_parent_addition_gles() {
    child_addition_waits_for_parent("gles", ChildMode::DesynchronizedAfterCommit);
}

#[test]
fn child_desynchronized_after_commit_waits_for_parent_addition_pixman() {
    child_addition_waits_for_parent("pixman", ChildMode::DesynchronizedAfterCommit);
}

fn stacking_waits_for_parent_commit(renderer: &str) {
    let (c, _) = start_with_renderer(renderer);
    let mut a = Client::new(&c, APP_ID);
    let g = c.window(APP_ID).unwrap().geometry;
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let lower = a.compositor.create_surface(&a.qh, ());
    let lower_role = sc.get_subsurface(&lower, &a.surface, &a.qh, ());
    let upper = a.compositor.create_surface(&a.qh, ());
    let upper_role = sc.get_subsurface(&upper, &a.surface, &a.qh, ());
    lower_role.set_desync();
    upper_role.set_desync();
    let lower_image = a.buffer(CHILD_SIZE.0, CHILD_SIZE.1, SIBLING);
    let upper_image = a.buffer(CHILD_SIZE.0, CHILD_SIZE.1, CHILD);
    commit_buffer(&lower, &lower_image, CHILD_SIZE);
    commit_buffer(&upper, &upper_image, CHILD_SIZE);
    a.surface.commit();
    a.roundtrip();
    let sample = || {
        c.settle();
        c.screenshot().px(g.x + CHILD_CENTER.0, g.y + CHILD_CENTER.1)
    };
    assert_eq!(sample(), rgb(CHILD), "the last-added child starts above its sibling");

    lower_role.place_above(&upper);
    lower.commit();
    a.roundtrip();
    assert_eq!(sample(), rgb(CHILD), "the child's own commit cannot apply a pending stack change");
    a.surface.commit();
    a.roundtrip();
    assert_eq!(sample(), rgb(SIBLING), "the parent applies place_above");

    lower_role.place_below(&upper);
    upper.commit();
    a.roundtrip();
    assert_eq!(sample(), rgb(SIBLING), "a sibling's commit cannot apply place_below");
    a.surface.commit();
    a.roundtrip();
    assert_eq!(sample(), rgb(CHILD), "the parent applies place_below");
}

#[test]
fn child_stacking_waits_for_parent_commit_gles() {
    stacking_waits_for_parent_commit("gles");
}

#[test]
fn child_stacking_waits_for_parent_commit_pixman() {
    stacking_waits_for_parent_commit("pixman");
}

#[derive(Clone, Copy, Debug)]
enum StackPlacement {
    Above,
    Below,
}

fn self_placement_is_a_protocol_error(renderer: &str, placement: StackPlacement) {
    let (c, _) = start_with_renderer(renderer);
    let mut a = Client::new(&c, APP_ID);
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let role = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    match placement {
        StackPlacement::Above => role.place_above(&child),
        StackPlacement::Below => role.place_below(&child),
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while a.queue.roundtrip(&mut a.state).is_ok() {
        assert!(Instant::now() < deadline, "placing a child {placement:?} itself did not produce a protocol error");
    }
    let error = a.conn.protocol_error().expect("the client was disconnected with a protocol error");
    assert_eq!(error.object_interface, "wl_subsurface");
    assert_eq!(error.code, wl_subsurface::Error::BadSurface as u32);
    assert!(matches!(c.request(Request::Version), Response::Version { .. }), "the compositor still answers IPC");
}

#[test]
fn child_cannot_place_itself_above_gles() {
    self_placement_is_a_protocol_error("gles", StackPlacement::Above);
}

#[test]
fn child_cannot_place_itself_above_pixman() {
    self_placement_is_a_protocol_error("pixman", StackPlacement::Above);
}

#[test]
fn child_cannot_place_itself_below_gles() {
    self_placement_is_a_protocol_error("gles", StackPlacement::Below);
}

#[test]
fn child_cannot_place_itself_below_pixman() {
    self_placement_is_a_protocol_error("pixman", StackPlacement::Below);
}

fn timed_parent_delays_child_addition(renderer: &str) {
    let (c, _) = start_with_renderer(renderer);
    let mut a = Client::new(&c, APP_ID);
    let g = c.window(APP_ID).unwrap().geometry;
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let role = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    role.set_position(CHILD_POSITION.0, CHILD_POSITION.1);
    role.set_desync();
    let image = a.buffer(CHILD_SIZE.0, CHILD_SIZE.1, CHILD);
    commit_buffer(&child, &image, CHILD_SIZE);
    let manager: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let timer = manager.get_timer(&a.surface, &a.qh, ());
    let delay = Duration::from_secs(2);
    let submitted = Instant::now();
    delay_commit(&timer, delay);
    a.surface.commit();
    a.roundtrip();
    let (x, y) = (g.x + CHILD_POSITION.0 + CHILD_CENTER.0, g.y + CHILD_POSITION.1 + CHILD_CENTER.1);
    assert_px(&c.screenshot(), x, y, rgb(BACKGROUND), "a submitted but timed parent has not added its child");
    wait_for_pixel(&c, x, y, CHILD);
    assert!(submitted.elapsed() >= delay - Duration::from_millis(20), "the addition bypassed its parent's timer");
    timer.destroy();
}

#[test]
fn timed_parent_delays_child_addition_gles() {
    timed_parent_delays_child_addition("gles");
}

#[test]
fn timed_parent_delays_child_addition_pixman() {
    timed_parent_delays_child_addition("pixman");
}

/// A waiting parent snapshot names the old role. Applying it cannot
/// resurrect that role or add a replacement role created in the meantime.
fn recreated_role_waits_for_its_own_parent_commit(renderer: &str) {
    const NEXT_BACKGROUND: u32 = 0x604030;
    let (c, _) = start_with_renderer(renderer);
    let mut a = Client::new(&c, APP_ID);
    let g = c.window(APP_ID).unwrap().geometry;
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let old_role = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    let image = a.buffer(CHILD_SIZE.0, CHILD_SIZE.1, CHILD);
    commit_buffer(&child, &image, CHILD_SIZE);
    let manager: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let timer = manager.get_timer(&a.surface, &a.qh, ());
    let next_background = a.buffer(300, 200, NEXT_BACKGROUND);
    delay_commit(&timer, Duration::from_secs(2));
    commit_buffer(&a.surface, &next_background, (300, 200));

    old_role.destroy();
    let new_role = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    new_role.set_position(CHILD_POSITION.0, CHILD_POSITION.1);
    new_role.set_desync();
    a.roundtrip();
    // The parent buffer is a marker for its old topology snapshot applying.
    wait_for_pixel(&c, g.x + 250, g.y + 150, NEXT_BACKGROUND);
    let img = c.screenshot();
    assert_px(
        &img,
        g.x + CHILD_CENTER.0,
        g.y + CHILD_CENTER.1,
        rgb(NEXT_BACKGROUND),
        "the old snapshot cannot restore a destroyed role",
    );
    assert_px(
        &img,
        g.x + CHILD_POSITION.0 + CHILD_CENTER.0,
        g.y + CHILD_POSITION.1 + CHILD_CENTER.1,
        rgb(NEXT_BACKGROUND),
        "the replacement role is still pending",
    );

    a.surface.commit();
    a.roundtrip();
    c.settle();
    let img = c.screenshot();
    assert_px(
        &img,
        g.x + CHILD_CENTER.0,
        g.y + CHILD_CENTER.1,
        rgb(NEXT_BACKGROUND),
        "the old child position stays empty",
    );
    assert_px(
        &img,
        g.x + CHILD_POSITION.0 + CHILD_CENTER.0,
        g.y + CHILD_POSITION.1 + CHILD_CENTER.1,
        rgb(CHILD),
        "the next parent commit submits the replacement role",
    );
    timer.destroy();
}

#[test]
fn recreated_role_waits_for_its_own_parent_commit_gles() {
    recreated_role_waits_for_its_own_parent_commit("gles");
}

#[test]
fn recreated_role_waits_for_its_own_parent_commit_pixman() {
    recreated_role_waits_for_its_own_parent_commit("pixman");
}

#[derive(Clone, Copy)]
enum FormerParent {
    Attached,
    RoleDestroyed,
    SurfaceDestroyed,
}

/// The child's first commit remains usable after its role changes, even
/// while the former parent retains a snapshot of that commit.
fn reparented_child_keeps_its_first_image(renderer: &str, former_parent: FormerParent) {
    let (c, current) = start_with_renderer(renderer);
    let mut a = Client::new(&c, APP_ID);
    let w = c.window(APP_ID).unwrap();
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let parent = a.compositor.create_surface(&a.qh, ());
    let parent_role = sc.get_subsurface(&parent, &a.surface, &a.qh, ());
    let child = a.compositor.create_surface(&a.qh, ());
    let old_role = sc.get_subsurface(&child, &parent, &a.qh, ());
    let image = a.buffer(CHILD_SIZE.0, CHILD_SIZE.1, CHILD);
    commit_buffer(&child, &image, CHILD_SIZE);
    parent.commit();
    old_role.destroy();
    if !matches!(former_parent, FormerParent::Attached) {
        parent_role.destroy();
    }
    if matches!(former_parent, FormerParent::SurfaceDestroyed) {
        parent.destroy();
    }
    let role = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    a.roundtrip();
    assert!(releases(&image) <= current, "a retained image stays busy until it can be copied");
    // There is deliberately no second child commit.
    a.surface.commit();
    a.roundtrip();
    c.settle();
    assert_px(
        &c.screenshot(),
        w.geometry.x + CHILD_CENTER.0,
        w.geometry.y + CHILD_CENTER.1,
        rgb(CHILD),
        "the new parent applied the first image",
    );
    assert_eq!(releases(&image), current);
    role.destroy();
    child.destroy();
    a.roundtrip();
    assert_eq!(releases(&image), 1);
}

#[test]
fn reparented_child_keeps_image_with_attached_former_parent_gles() {
    reparented_child_keeps_its_first_image("gles", FormerParent::Attached);
}

#[test]
fn reparented_child_keeps_image_with_attached_former_parent_pixman() {
    reparented_child_keeps_its_first_image("pixman", FormerParent::Attached);
}

#[test]
fn reparented_child_keeps_image_after_former_parent_role_destruction_gles() {
    reparented_child_keeps_its_first_image("gles", FormerParent::RoleDestroyed);
}

#[test]
fn reparented_child_keeps_image_after_former_parent_role_destruction_pixman() {
    reparented_child_keeps_its_first_image("pixman", FormerParent::RoleDestroyed);
}

#[test]
fn reparented_child_keeps_image_after_former_parent_surface_destruction_gles() {
    reparented_child_keeps_its_first_image("gles", FormerParent::SurfaceDestroyed);
}

#[test]
fn reparented_child_keeps_image_after_former_parent_surface_destruction_pixman() {
    reparented_child_keeps_its_first_image("pixman", FormerParent::SurfaceDestroyed);
}

wayland_client::delegate_noop!(Probe: ignore zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1);
wayland_client::delegate_noop!(Probe: ignore zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1);

/// Allocate actual DMA-BUF storage through the render node, as the image
/// copy capture tests do. SHM buffers do not exercise retained GL imports.
fn dmabuf_buffer(a: &Client) -> wl_buffer::WlBuffer {
    use aizome_comp_core::smithay::reexports::gbm;

    let node = std::fs::read_dir("/dev/dri")
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.file_name().is_some_and(|name| name.as_encoded_bytes().starts_with(b"renderD")))
        .min()
        .expect("a DMA-BUF test requires a render node");
    let file = std::fs::OpenOptions::new().read(true).write(true).open(node).unwrap();
    let gbm = gbm::Device::new(file).unwrap();
    let bo = gbm
        .create_buffer_object::<()>(
            DMA_SIZE as u32,
            DMA_SIZE as u32,
            gbm::Format::Xrgb8888,
            gbm::BufferObjectFlags::RENDERING,
        )
        .unwrap();
    let dmabuf: zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1 = a.globals.bind(&a.qh, 3..=4, ()).unwrap();
    let params = dmabuf.create_params(&a.qh, ());
    let modifier: u64 = bo.modifier().into();
    params.add(
        bo.fd_for_plane(0).unwrap().as_fd(),
        0,
        bo.offset(0),
        bo.stride_for_plane(0),
        (modifier >> 32) as u32,
        modifier as u32,
    );
    let buffer = params.create_immed(
        DMA_SIZE,
        DMA_SIZE,
        u32::from_le_bytes(*b"XR24"),
        zwp_linux_buffer_params_v1::Flags::empty(),
        &a.qh,
        AtomicUsize::default(),
    );
    params.destroy();
    buffer
}

#[derive(Clone, Copy)]
enum ParentSubmission {
    KeepReplacementCached,
    ApplyReplacement,
}

fn replaced_cached_dmabuf_is_released(submission: ParentSubmission) {
    let (c, _) = start_with_renderer("gles");
    let mut a = Client::new(&c, APP_ID);
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let role = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    let buffer = dmabuf_buffer(&a);
    commit_buffer(&child, &buffer, (DMA_SIZE, DMA_SIZE));
    a.roundtrip();
    assert_eq!(releases(&buffer), 0, "a cached read keeps the buffer busy");
    child.attach(None, 0, 0);
    child.commit();
    if matches!(submission, ParentSubmission::ApplyReplacement) {
        a.surface.commit();
    }
    a.roundtrip();
    // Cancellation may discard unused snapshots as soon as the role dies;
    // no particular earlier release point is required for those snapshots.
    role.destroy();
    child.destroy();
    a.roundtrip();
    wait_for_release(&mut a, &buffer, 1);
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&buffer), 1, "a later parent commit cannot release the same read again");
}

#[test]
fn cached_dmabuf_replacement_released_without_parent_commit_gles() {
    replaced_cached_dmabuf_is_released(ParentSubmission::KeepReplacementCached);
}

#[test]
fn cached_dmabuf_replacement_released_after_parent_commit_gles() {
    replaced_cached_dmabuf_is_released(ParentSubmission::ApplyReplacement);
}

#[test]
fn repeated_commits_of_one_dmabuf_release_once_when_detached_gles() {
    let (c, _) = start_with_renderer("gles");
    let mut a = Client::new(&c, APP_ID);
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let role = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    let buffer = dmabuf_buffer(&a);
    for _ in 0..3 {
        commit_buffer(&child, &buffer, (DMA_SIZE, DMA_SIZE));
        a.surface.commit();
        a.roundtrip();
        c.settle();
        let _ = c.screenshot();
        a.roundtrip();
        assert_eq!(releases(&buffer), 0, "replacing a read with the same buffer must not make it idle");
    }
    child.attach(None, 0, 0);
    child.commit();
    a.surface.commit();
    a.roundtrip();
    c.settle();
    let _ = c.screenshot();
    wait_for_release(&mut a, &buffer, 1);
    role.destroy();
    child.destroy();
    a.roundtrip();
    assert_eq!(releases(&buffer), 1, "teardown does not repeat the final release");
}

#[test]
fn destroying_cached_dmabuf_use_keeps_rendered_child_busy_gles() {
    let (c, _) = start_with_renderer("gles");
    let mut a = Client::new(&c, APP_ID);
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let visible = a.compositor.create_surface(&a.qh, ());
    let visible_role = sc.get_subsurface(&visible, &a.surface, &a.qh, ());
    let buffer = dmabuf_buffer(&a);
    commit_buffer(&visible, &buffer, (DMA_SIZE, DMA_SIZE));
    a.surface.commit();
    a.roundtrip();
    c.settle();
    let _ = c.screenshot();
    a.roundtrip();
    assert_eq!(releases(&buffer), 0, "the visible GL import retains the DMA-BUF");

    let cached = a.compositor.create_surface(&a.qh, ());
    let cached_role = sc.get_subsurface(&cached, &a.surface, &a.qh, ());
    commit_buffer(&cached, &buffer, (DMA_SIZE, DMA_SIZE));
    a.roundtrip();
    cached_role.destroy();
    cached.destroy();
    a.roundtrip();
    assert_eq!(releases(&buffer), 0, "destroying one cached use cannot end another child's retained read");

    visible_role.destroy();
    visible.destroy();
    a.surface.commit();
    a.roundtrip();
    c.settle();
    let _ = c.screenshot();
    wait_for_release(&mut a, &buffer, 1);
}

#[test]
fn pending_only_dmabuf_attachment_has_no_release_gles() {
    let (c, _) = start_with_renderer("gles");
    let mut a = Client::new(&c, APP_ID);
    let child = a.compositor.create_surface(&a.qh, ());
    let buffer = dmabuf_buffer(&a);
    child.attach(Some(&buffer), 0, 0);
    a.roundtrip();
    assert_eq!(releases(&buffer), 0, "attach alone never starts a read");
    child.destroy();
    a.roundtrip();
    c.settle();
    a.roundtrip();
    assert_eq!(releases(&buffer), 0, "destroying an uncommitted attachment must not invent a release");
}

fn traced_buffer_events(c: &Compositor, id: u32) -> (usize, usize) {
    let rust = format!("wl_buffer@{id}.");
    let sys = format!("wl_buffer#{id}.");
    let (mut released, mut destroyed) = (0, 0);
    for line in c.log_text().lines() {
        if let Some((_, event)) = line.split_once(&rust).or_else(|| line.split_once(&sys)) {
            released += usize::from(event.starts_with("release("));
            destroyed += usize::from(event.starts_with("destroy"));
        }
    }
    (released, destroyed)
}

#[test]
fn destroyed_dmabuf_has_no_release_event_after_surface_teardown_gles() {
    let (c, _) = start_with_renderer_env("gles", &[("WAYLAND_DEBUG", "server")]);
    let mut a = Client::new(&c, APP_ID);
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let role = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    let buffer = dmabuf_buffer(&a);
    commit_buffer(&child, &buffer, (DMA_SIZE, DMA_SIZE));
    a.surface.commit();
    a.roundtrip();
    c.settle();
    let _ = c.screenshot();
    a.roundtrip();
    assert_eq!(releases(&buffer), 0);
    let id = buffer.id().protocol_id();
    let (released, destroyed) = traced_buffer_events(&c, id);
    assert_eq!(released, 0, "the retained DMA-BUF has not been released");
    buffer.destroy();
    a.roundtrip();
    assert_eq!(traced_buffer_events(&c, id), (released, destroyed + 1), "the server observed wl_buffer.destroy");

    role.destroy();
    child.destroy();
    a.surface.commit();
    a.roundtrip();
    c.settle();
    let _ = c.screenshot();
    a.roundtrip();
    assert_eq!(
        traced_buffer_events(&c, id),
        (released, destroyed + 1),
        "teardown cannot send release to a dead wl_buffer"
    );
}

/// Applying an old parent snapshot cannot let a recreated role suppress
/// the child's buffer update when that role is outside the applied tree.
#[derive(Clone, Copy)]
enum ReplacementLifetime {
    Keep,
    DestroyAfterApply,
    DestroyBeforeApply,
    Absent,
}

fn recreated_role_progresses_without_parent_commit(
    renderer: &str,
    removed: bool,
    middle: bool,
    replacement: ReplacementLifetime,
) {
    const NEXT_BACKGROUND: u32 = 0x604030;
    let (c, current) = start_with_renderer(renderer);
    let mut a = Client::new(&c, APP_ID);
    let g = c.window(APP_ID).unwrap().geometry;
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let middle_surface = if middle {
        let surface = a.compositor.create_surface(&a.qh, ());
        let role = sc.get_subsurface(&surface, &a.surface, &a.qh, ());
        let image = a.buffer(120, 90, BACKGROUND);
        commit_buffer(&surface, &image, (120, 90));
        Some((surface, role))
    } else {
        None
    };
    let parent = middle_surface.as_ref().map_or(&a.surface, |(surface, _)| surface);
    let child = a.compositor.create_surface(&a.qh, ());
    let old_role = sc.get_subsurface(&child, parent, &a.qh, ());
    let first = a.buffer(CHILD_SIZE.0, CHILD_SIZE.1, CHILD);
    commit_buffer(&child, &first, CHILD_SIZE);
    if middle {
        parent.commit();
    }
    a.surface.commit();
    a.roundtrip();
    wait_for_pixel(&c, g.x + CHILD_CENTER.0, g.y + CHILD_CENTER.1, CHILD);
    a.roundtrip();
    assert_eq!(releases(&first), current, "renderer control before the delayed transaction");
    let next = a.buffer(CHILD_SIZE.0, CHILD_SIZE.1, SIBLING);
    if removed {
        child.attach(None, 0, 0);
        child.commit();
    } else {
        commit_buffer(&child, &next, CHILD_SIZE);
    }
    if let Some((parent, _)) = &middle_surface {
        parent.commit();
    }
    let manager: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let timer = manager.get_timer(&a.surface, &a.qh, ());
    let marker = a.buffer(300, 200, NEXT_BACKGROUND);
    delay_commit(&timer, Duration::from_secs(2));
    commit_buffer(&a.surface, &marker, (300, 200));
    old_role.destroy();
    let parent = middle_surface.as_ref().map_or(&a.surface, |(surface, _)| surface);
    let new_role = if matches!(replacement, ReplacementLifetime::Absent) {
        None
    } else {
        Some(sc.get_subsurface(&child, parent, &a.qh, ()))
    };
    if matches!(replacement, ReplacementLifetime::DestroyBeforeApply) {
        new_role.as_ref().unwrap().destroy();
    }
    a.roundtrip();
    wait_for_pixel(&c, g.x + 250, g.y + 150, NEXT_BACKGROUND);
    assert_px(
        &c.screenshot(),
        g.x + CHILD_CENTER.0,
        g.y + CHILD_CENTER.1,
        rgb(if middle { BACKGROUND } else { NEXT_BACKGROUND }),
        "the replacement role is not submitted",
    );
    if matches!(replacement, ReplacementLifetime::DestroyAfterApply) {
        new_role.as_ref().unwrap().destroy();
        a.roundtrip();
    }
    // Replacing or removing first ends all legitimate reads of it. Pixman
    // may continue reading next, but cannot keep the superseded first.
    wait_for_release(&mut a, &first, 1);
    if !removed && renderer == "gles" {
        wait_for_release(&mut a, &next, 1);
    }
    timer.destroy();
}

macro_rules! coverage_case {
    ($name:ident, $renderer:literal, $removed:literal, $middle:literal, $replacement:ident) => {
        #[test]
        fn $name() {
            recreated_role_progresses_without_parent_commit(
                $renderer,
                $removed,
                $middle,
                ReplacementLifetime::$replacement,
            );
        }
    };
}
coverage_case!(coverage_gles_buffer_direct_keep, "gles", false, false, Keep);
coverage_case!(coverage_gles_buffer_direct_destroy_after_apply, "gles", false, false, DestroyAfterApply);
coverage_case!(coverage_gles_buffer_direct_destroy_before_apply, "gles", false, false, DestroyBeforeApply);
coverage_case!(coverage_gles_buffer_direct_absent, "gles", false, false, Absent);
coverage_case!(coverage_gles_buffer_middle_keep, "gles", false, true, Keep);
coverage_case!(coverage_gles_buffer_middle_destroy_after_apply, "gles", false, true, DestroyAfterApply);
coverage_case!(coverage_gles_buffer_middle_destroy_before_apply, "gles", false, true, DestroyBeforeApply);
coverage_case!(coverage_gles_buffer_middle_absent, "gles", false, true, Absent);
coverage_case!(coverage_gles_removed_direct_keep, "gles", true, false, Keep);
coverage_case!(coverage_gles_removed_direct_destroy_after_apply, "gles", true, false, DestroyAfterApply);
coverage_case!(coverage_gles_removed_direct_destroy_before_apply, "gles", true, false, DestroyBeforeApply);
coverage_case!(coverage_gles_removed_direct_absent, "gles", true, false, Absent);
coverage_case!(coverage_gles_removed_middle_keep, "gles", true, true, Keep);
coverage_case!(coverage_gles_removed_middle_destroy_after_apply, "gles", true, true, DestroyAfterApply);
coverage_case!(coverage_gles_removed_middle_destroy_before_apply, "gles", true, true, DestroyBeforeApply);
coverage_case!(coverage_gles_removed_middle_absent, "gles", true, true, Absent);
coverage_case!(coverage_pixman_buffer_direct_keep, "pixman", false, false, Keep);
coverage_case!(coverage_pixman_buffer_direct_destroy_after_apply, "pixman", false, false, DestroyAfterApply);
coverage_case!(coverage_pixman_buffer_direct_destroy_before_apply, "pixman", false, false, DestroyBeforeApply);
coverage_case!(coverage_pixman_buffer_direct_absent, "pixman", false, false, Absent);
coverage_case!(coverage_pixman_buffer_middle_keep, "pixman", false, true, Keep);
coverage_case!(coverage_pixman_buffer_middle_destroy_after_apply, "pixman", false, true, DestroyAfterApply);
coverage_case!(coverage_pixman_buffer_middle_destroy_before_apply, "pixman", false, true, DestroyBeforeApply);
coverage_case!(coverage_pixman_buffer_middle_absent, "pixman", false, true, Absent);
coverage_case!(coverage_pixman_removed_direct_keep, "pixman", true, false, Keep);
coverage_case!(coverage_pixman_removed_direct_destroy_after_apply, "pixman", true, false, DestroyAfterApply);
coverage_case!(coverage_pixman_removed_direct_destroy_before_apply, "pixman", true, false, DestroyBeforeApply);
coverage_case!(coverage_pixman_removed_direct_absent, "pixman", true, false, Absent);
coverage_case!(coverage_pixman_removed_middle_keep, "pixman", true, true, Keep);
coverage_case!(coverage_pixman_removed_middle_destroy_after_apply, "pixman", true, true, DestroyAfterApply);
coverage_case!(coverage_pixman_removed_middle_destroy_before_apply, "pixman", true, true, DestroyBeforeApply);
coverage_case!(coverage_pixman_removed_middle_absent, "pixman", true, true, Absent);

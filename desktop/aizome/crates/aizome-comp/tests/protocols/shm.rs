//! Under wl_compositor v6 clients can reuse the memory as soon as they
//! receive wl_buffer.release. We return a buffer once when it becomes idle.
//! GLES can copy it during commit. Pixman keeps reading until replacement,
//! detach or destruction. Cached and skipped uses also keep a buffer busy.

use super::*;

fn releases(buffer: &wl_buffer::WlBuffer) -> usize {
    buffer.data::<AtomicUsize>().unwrap().load(Ordering::Relaxed)
}

/// The client no longer sees events after destroy. Check the server trace
/// for a stray release before wl_display.delete_id (Rust and libwayland backends).
fn destroy_traced(c: &Compositor, a: &mut Client, buffer: wl_buffer::WlBuffer) {
    let id = buffer.id().protocol_id();
    let rust = format!("wl_buffer@{id}.");
    let sys = format!("wl_buffer#{id}.");
    let counts = || {
        let (mut released, mut destroyed) = (0, 0);
        for line in c.log_text().lines() {
            if let Some((_, event)) = line.split_once(&rust).or_else(|| line.split_once(&sys)) {
                released += usize::from(event.starts_with("release("));
                destroyed += usize::from(event.starts_with("destroy"));
            }
        }
        (released, destroyed)
    };
    // A previous client could have used the same numeric ID.
    let (released, destroyed) = counts();
    assert!(released >= releases(&buffer), "missing server trace for wl_buffer {id}");
    buffer.destroy();
    a.roundtrip();
    assert_eq!(counts(), (released, destroyed + 1), "expected only a destroy for wl_buffer {id}");
}

/// This valid one-row buffer exceeds the render node's maximum texture
/// width. A failed GL call must leave the committed read in Smithay.
#[test]
fn failed_upload_keeps_the_buffer_until_replacement_gles() {
    let (c, _) = start_with_renderer("gles");
    let mut a = Client::new(&c, "org.example.probe");
    let wide = a.buffer(1 << 20, 1, 0x22aa44);
    a.surface.attach(Some(&wide), 0, 0);
    a.surface.damage_buffer(0, 0, 1 << 20, 1);
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&wide), 0, "failed upload still owns its read");

    // A lazy draw retries the upload. The same GL limit still applies.
    c.settle();
    let _ = c.screenshot();
    a.roundtrip();
    assert_eq!(releases(&wide), 0, "failed retry still owns its read");

    let replacement = a.buffer(300, 200, 0xcc6622);
    a.surface.attach(Some(&replacement), 0, 0);
    a.surface.damage_buffer(0, 0, 300, 200);
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&wide), 1);
    assert_eq!(releases(&replacement), 1, "a later upload still succeeds");
}

fn shm_formats_and_release(renderer_name: &str) {
    let (c, current) = start_with_renderer_env(renderer_name, &[("WAYLAND_DEBUG", "server")]);
    let mut a = Client::new(&c, "org.example.probe");
    assert!(a.state.formats.contains(&wl_shm::Format::Abgr8888), "ABGR8888 offered: {:?}", a.state.formats);
    assert!(a.state.formats.contains(&wl_shm::Format::Xbgr8888), "XBGR8888 offered: {:?}", a.state.formats);
    let w = c.window("org.example.probe").unwrap();
    let check_frame = |color, what| {
        c.settle();
        let img = c.screenshot();
        assert_px(&img, w.geometry.x + 150, w.geometry.y + 100, rgb(color), what);
    };

    let (b1, mut file) = a.writable_buffer(300, 200, 0xcc6622);
    let mut repaint = || {
        file.rewind().unwrap();
        file.write_all(&0xffaa2266_u32.to_le_bytes().repeat(300 * 200)).unwrap();
    };
    a.surface.attach(Some(&b1), 0, 0);
    a.surface.damage_buffer(0, 0, 300, 200);
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&b1), current, "the current buffer goes back once it is copied");

    // A client may overwrite every byte immediately upon release. The
    // compositor must still show the uploaded image until a new attach.
    if current == 1 {
        repaint();
        a.surface.commit();
        a.roundtrip();
    }
    check_frame(0xcc6622, "the first frame survives overwrite after release");

    let b2 = a.buffer(300, 200, 0x22aa44);
    a.surface.attach(Some(&b2), 0, 0);
    a.surface.damage_buffer(0, 0, 300, 200);
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&b1), 1, "one release after replacement");
    assert_eq!(releases(&b2), current, "the replacement goes back once it is copied");
    if current == 0 {
        repaint();
    }
    check_frame(0x22aa44, "the replacement buffer's pixels shown");

    a.surface.attach(Some(&b1), 0, 0);
    a.surface.damage_buffer(0, 0, 300, 200);
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&b1), 1 + current, "the same buffer starts a fresh use");
    assert_eq!(releases(&b2), 1, "one release after replacement");
    check_frame(0xaa2266, "the next attach shows the new pixels");

    a.surface.attach(None, 0, 0);
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&b1), 2, "one release per use");
    assert_eq!(releases(&b2), 1, "no second release on unmap");

    destroy_traced(&c, &mut a, b1);
    destroy_traced(&c, &mut a, b2);
}

#[test]
fn shm_buffers_in_abgr_and_released_once_gles() {
    shm_formats_and_release("gles");
}

#[test]
fn shm_buffers_in_abgr_and_released_once_pixman() {
    shm_formats_and_release("pixman");
}

/// GTK 3 takes a Cairo reference for each custom cursor it attaches and
/// drops one on every release. Count through replacement and destruction,
/// while the client still owns the cursors (Remmina RDP, #599).
fn cursor_buffer_release(renderer_name: &str) {
    let (c, current) = start_with_renderer(renderer_name);
    let mut a = Client::new(&c, "org.example.probe");
    let g = c.window("org.example.probe").unwrap().geometry;
    let (px, py) = (g.x + 50, g.y + 50);
    synth(&c, vec![Synthetic::PointerMotion { x: f64::from(px), y: f64::from(py) }]);
    a.wait("pointer enter", |s| s.pointer_enter.is_some());
    let (pointer, serial) = a.state.pointer_enter.clone().unwrap();

    // The first image can be committed before set_cursor gives the surface a role.
    let cursor = a.compositor.create_surface(&a.qh, ());
    let image = a.buffer(32, 32, 0xcc6622);
    cursor.attach(Some(&image), 0, 0);
    cursor.commit();
    a.roundtrip();
    assert_eq!(releases(&image), current, "pre-role cursor buffer goes back once it is copied");

    let images = [0xee1111, 0x22aa44].map(|color| a.buffer(32, 32, color));
    pointer.set_cursor(serial, Some(&cursor), 0, 0);
    cursor.attach(Some(&images[0]), 0, 0);
    cursor.damage_buffer(0, 0, 32, 32);
    cursor.commit();
    a.roundtrip();
    c.settle();
    let Response::InputState { state } = c.request(Request::InputState) else { panic!() };
    assert!(!state.cursor_hidden && state.cursor_name.is_none(), "the first client cursor is active");
    assert_eq!(releases(&image), 1, "one release for the image committed before set_cursor");
    assert_eq!(releases(&images[0]), current, "first cursor buffer goes back once it is copied");
    let got = a.capture_pixel_with_cursor(px + 16, py + 16);
    assert!(near(got, rgb(0xee1111)), "the first cursor's pixels shown: got {got:?}, want {:?}", rgb(0xee1111));

    pointer.set_cursor(serial, Some(&cursor), 0, 0);
    cursor.attach(Some(&images[1]), 0, 0);
    cursor.damage_buffer(0, 0, 32, 32);
    cursor.commit();
    a.roundtrip();
    c.settle();
    let Response::InputState { state } = c.request(Request::InputState) else { panic!() };
    assert!(!state.cursor_hidden && state.cursor_name.is_none(), "the replacement client cursor is active");
    assert_eq!(releases(&image), 1, "no second release for initial cursor buffer");
    assert_eq!(releases(&images[0]), 1, "one release on cursor replacement");
    assert_eq!(releases(&images[1]), current, "active cursor buffer goes back once it is copied");
    let got = a.capture_pixel_with_cursor(px + 16, py + 16);
    assert!(near(got, rgb(0x22aa44)), "the replacement cursor's pixels shown: got {got:?}, want {:?}", rgb(0x22aa44));

    // GTK 3 attaches the same cursor again as the pointer enters, leaves,
    // grabs and ungrabs. Each copied commit is answered; pixman still draws
    // from the buffer, so it answers them together when it is replaced.
    for n in 2..=5 {
        cursor.attach(Some(&images[1]), 0, 0);
        cursor.commit();
        a.roundtrip();
        assert_eq!(releases(&images[1]), current * n, "one release for each repeated attach");
    }
    let repeated = if current == 1 { 5 } else { 1 };

    // Two images in turn, as an animated cursor shows them.
    for n in 1..=3 {
        for b in &images {
            cursor.attach(Some(b), 0, 0);
            cursor.commit();
            a.roundtrip();
        }
        assert_eq!(releases(&images[0]), 1 + n, "one release for each turn of the first image");
        assert_eq!(releases(&images[1]), repeated + n - 1 + current, "and of the second");
    }

    // A pending reattachment of the same cursor is not another commit.
    cursor.attach(Some(&images[1]), 0, 0);
    cursor.destroy();
    a.roundtrip();
    assert_eq!(releases(&image), 1, "no second release for initial cursor buffer");
    assert_eq!(releases(&images[0]), 4, "no second release for replaced cursor buffer");
    assert_eq!(releases(&images[1]), repeated + 3, "one release on cursor destruction");
}

#[test]
fn cursor_buffer_released_once_gles() {
    cursor_buffer_release("gles");
}

#[test]
fn cursor_buffer_released_once_pixman() {
    cursor_buffer_release("pixman");
}

/// Drag-and-drop icons behave consistently whether committed before
/// `start_drag` (no role yet) or after (`DND_ICON_ROLE`), through
/// mid-drag replacement and destruction.
fn dnd_icon_buffer_release(renderer_name: &str) {
    let (c, current) = start_with_renderer(renderer_name);
    let mut a = Client::new(&c, "org.example.probe");
    let g = c.window("org.example.probe").unwrap().geometry;
    let ddm: wl_data_device_manager::WlDataDeviceManager = a.globals.bind(&a.qh, 3..=3, ()).unwrap();
    let dev = ddm.get_data_device(&a.seat, &a.qh, ());
    a.roundtrip();

    let (px, py) = (g.x + 50, g.y + 50);
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: f64::from(px), y: f64::from(py) },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
        ],
    );
    a.wait("the press", |s| s.button_serial.is_some());
    let serial = a.state.button_serial.unwrap();
    let source = ddm.create_data_source(&a.qh, ());
    source.offer("text/plain;charset=utf-8".into());
    source.set_actions(DndAction::Copy | DndAction::Move);

    // The first image can be committed before start_drag assigns DND_ICON_ROLE.
    let icon = a.compositor.create_surface(&a.qh, ());
    let b0 = a.buffer(20, 20, 0xcc6622);
    icon.attach(Some(&b0), 0, 0);
    icon.commit();
    a.roundtrip();
    assert_eq!(releases(&b0), current, "pre-role drag icon buffer goes back once it is copied");

    dev.start_drag(Some(&source), &a.surface, Some(&icon), serial);

    let b1 = a.buffer(20, 20, 0xee1111);
    icon.attach(Some(&b1), 0, 0);
    icon.offset(30, 30);
    icon.damage_buffer(0, 0, 20, 20);
    icon.commit();
    a.roundtrip();
    c.settle();
    assert_eq!(releases(&b0), 1, "one release for the pre-role icon buffer");
    assert_eq!(releases(&b1), current, "current drag icon buffer goes back once it is copied");
    let img = c.screenshot();
    assert_px(&img, px + 40, py + 40, rgb(0xee1111), "the drag icon's first frame shown");

    let b2 = a.buffer(20, 20, 0x22aa44);
    icon.attach(Some(&b2), 0, 0);
    icon.damage_buffer(0, 0, 20, 20);
    icon.commit();
    a.roundtrip();
    c.settle();
    assert_eq!(releases(&b0), 1, "no second release for pre-role icon buffer");
    assert_eq!(releases(&b1), 1, "one release on drag icon replacement");
    assert_eq!(releases(&b2), current, "replacement drag icon buffer goes back once it is copied");
    let img = c.screenshot();
    assert_px(&img, px + 40, py + 40, rgb(0x22aa44), "the drag icon's replacement frame shown");

    synth(&c, vec![Synthetic::PointerButton { button: "left".into(), pressed: false }]);
    icon.destroy();
    a.roundtrip();
    assert_eq!(releases(&b0), 1, "no second release on drag end for pre-role buffer");
    assert_eq!(releases(&b1), 1, "no second release on drag end for replaced buffer");
    assert_eq!(releases(&b2), 1, "one release on drag icon destruction");
}

#[test]
fn dnd_icon_buffer_released_once_gles() {
    dnd_icon_buffer_release("gles");
}

#[test]
fn dnd_icon_buffer_released_once_pixman() {
    dnd_icon_buffer_release("pixman");
}

/// A sync subsurface's frames, as GTK maps a tooltip or a Firefox panel:
/// the child commits a buffer, and the parent's commit applies it. Each
/// buffer is released once: under GLES with that commit, under pixman on
/// replacement or destruction. GTK frees a buffer on a second release (#355).
fn sync_subsurface_release(renderer_name: &str) {
    let (c, current) = start_with_renderer(renderer_name);
    let mut a = Client::new(&c, "org.example.probe");
    let subcompositor: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let sub = subcompositor.get_subsurface(&child, &a.surface, &a.qh, ());
    sub.set_position(20, 20);
    let b1 = a.buffer(60, 40, 0x22aa44);
    child.attach(Some(&b1), 0, 0);
    child.damage_buffer(0, 0, 60, 40);

    // A parent commit can only apply committed child state. An attach
    // alone must neither change the image nor start a releasable use.
    a.surface.commit();
    a.roundtrip();
    c.settle();
    let w = c.window("org.example.probe").unwrap();
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 50, w.geometry.y + 40, rgb(0x2266cc), "uncommitted child leaves parent visible");
    a.roundtrip();
    assert_eq!(releases(&b1), 0, "parent commit does not consume a pending child attach");

    child.commit();
    a.roundtrip();
    assert_eq!(releases(&b1), 0, "the committed child still waits for its parent");
    a.surface.commit();
    a.roundtrip();
    c.settle();
    assert_eq!(releases(&b1), current, "sync subsurface buffer goes back once it is copied");
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 50, w.geometry.y + 40, rgb(0x22aa44), "the subsurface's pixels shown");

    let b2 = a.buffer(60, 40, 0xaa2244);
    child.attach(Some(&b2), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    a.surface.commit();
    a.roundtrip();
    c.settle();
    assert_eq!(releases(&b1), 1, "one release on subsurface replacement");
    assert_eq!(releases(&b2), current, "replacement subsurface buffer goes back once it is copied");
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 50, w.geometry.y + 40, rgb(0xaa2244), "the replacement subsurface's pixels shown");

    sub.destroy();
    child.destroy();
    a.roundtrip();
    assert_eq!(releases(&b1), 1, "no second release on subsurface destruction");
    assert_eq!(releases(&b2), 1, "one release on subsurface destruction");
}

#[test]
fn sync_subsurface_buffer_released_once_gles() {
    sync_subsurface_release("gles");
}

#[test]
fn sync_subsurface_buffer_released_once_pixman() {
    sync_subsurface_release("pixman");
}

/// A synchronized parent takes its children's updates when it commits.
/// Applying that transaction at the root must leave later child commits queued.
fn synchronized_grandchild(renderer: &str) {
    let (c, current) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let w = c.window("org.example.probe").unwrap();
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let mid = a.compositor.create_surface(&a.qh, ());
    let _parent = sc.get_subsurface(&mid, &a.surface, &a.qh, ());
    let child = a.compositor.create_surface(&a.qh, ());
    let sub = sc.get_subsurface(&child, &mid, &a.qh, ());
    let backing = a.buffer(100, 80, 0x333333);
    let b = a.buffer(60, 40, 0x22aa44);

    mid.attach(Some(&backing), 0, 0);
    mid.commit();
    child.attach(Some(&b), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    a.surface.commit();
    a.roundtrip();
    c.settle();
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 20, rgb(0x333333), "parent committed before the child");
    a.roundtrip();
    assert_eq!(releases(&backing), current);
    assert_eq!(releases(&b), 0, "the root cannot consume a later grandchild commit");

    mid.commit();
    a.roundtrip();
    assert_eq!(releases(&b), 0, "the new parent transaction still waits for the root");
    a.surface.commit();
    a.roundtrip();
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 20, rgb(0x22aa44), "the next parent commit includes the child");
    a.roundtrip();
    assert_eq!(releases(&b), current);
    sub.destroy();
    child.destroy();
    a.roundtrip();
    assert_eq!(releases(&b), 1);
}

#[test]
fn synchronized_grandchild_waits_for_direct_parent_gles() {
    synchronized_grandchild("gles");
}

#[test]
fn synchronized_grandchild_waits_for_direct_parent_pixman() {
    synchronized_grandchild("pixman");
}

/// Becoming effectively desynchronized makes an already committed buffer
/// current. A later pending attach still needs the child's own commit.
fn desynchronize_cached_child(renderer: &str) {
    let (c, current) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let w = c.window("org.example.probe").unwrap();
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let mid = a.compositor.create_surface(&a.qh, ());
    let parent = sc.get_subsurface(&mid, &a.surface, &a.qh, ());
    let child = a.compositor.create_surface(&a.qh, ());
    let sub = sc.get_subsurface(&child, &mid, &a.qh, ());
    let backing = a.buffer(100, 80, 0x333333);
    mid.attach(Some(&backing), 0, 0);
    mid.damage_buffer(0, 0, 100, 80);
    mid.commit();
    a.surface.commit();
    let first = a.buffer(60, 40, 0x22aa44);
    sub.set_position(0, 40);
    child.attach(Some(&first), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    let pending = a.buffer(60, 40, 0xaa2244);
    child.attach(Some(&pending), 0, 0);
    sub.set_desync();
    a.roundtrip();
    assert_eq!(releases(&first), 0, "the ancestor still synchronizes this child");
    parent.set_desync();
    a.roundtrip();
    c.settle();
    assert_eq!(releases(&first), current);
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 20, rgb(0x22aa44), "desync applies the cached child");
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 60, rgb(0x333333), "desync cannot move the child");
    assert_eq!(releases(&pending), 0);

    // The child now commits independently. Its position still belongs to
    // the direct parent, so even a root commit leaves the child in place.
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    a.surface.commit();
    a.roundtrip();
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 20, rgb(0xaa2244), "new pixels at the old position");
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 60, rgb(0x333333), "the root cannot move a grandchild");
    assert_eq!(releases(&first), 1);
    assert_eq!(releases(&pending), current);

    let uncommitted = a.buffer(60, 40, 0x44aa22);
    child.attach(Some(&uncommitted), 0, 0);
    mid.commit();
    a.roundtrip();
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 20, rgb(0x333333), "the old position is clear");
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 60, rgb(0xaa2244), "the direct parent moved the child");
    sub.destroy();
    child.destroy();
    a.roundtrip();
    assert_eq!(releases(&first), 1);
    assert_eq!(releases(&pending), 1);
    assert_eq!(releases(&uncommitted), 0);
}

#[test]
fn desynchronize_cached_child_gles() {
    desynchronize_cached_child("gles");
}

#[test]
fn desynchronize_cached_child_pixman() {
    desynchronize_cached_child("pixman");
}

/// The child has never had a renderer buffer. Its only committed use is
/// still waiting for the parent when the client destroys the child.
fn cached_first_use_on_destroy(renderer: &str) {
    let (c, _) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let sub = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    let b = a.buffer(60, 40, 0x22aa44);
    child.attach(Some(&b), 0, 0);
    child.commit();
    a.roundtrip();
    assert_eq!(releases(&b), 0, "waiting for parent");

    sub.destroy();
    child.destroy();
    a.surface.commit();
    a.roundtrip();
    c.settle();
    a.roundtrip();
    assert_eq!(releases(&b), 1, "the canceled first use must be returned");
}

#[test]
fn cached_first_use_on_destroy_pixman() {
    cached_first_use_on_destroy("pixman");
}

#[test]
fn cached_first_use_on_destroy_gles() {
    cached_first_use_on_destroy("gles");
}

/// Destroy a synchronized child with one committed reuse waiting for its
/// parent. Its current state may also be busy, and a pending attach may
/// refer to the same buffer without having been committed.
fn cached_subsurface_reuse_release(renderer: &str) {
    let (c, current) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let baseline = client_shm_pools(&c);

    for (uncopied, pending) in [(false, false), (false, true), (true, false), (true, true)] {
        let mid = a.compositor.create_surface(&a.qh, ());
        let mid_sub = sc.get_subsurface(&mid, &a.surface, &a.qh, ());
        let backing = a.buffer(100, 80, 0x333333);
        mid.attach(Some(&backing), 0, 0);
        let child = a.compositor.create_surface(&a.qh, ());
        let sub = sc.get_subsurface(&child, &mid, &a.qh, ());
        let b = a.buffer(60, 40, 0x22aa44);
        child.attach(Some(&b), 0, 0);
        child.damage_buffer(0, 0, 60, 40);
        child.commit();
        mid.commit();
        a.surface.commit();
        a.roundtrip();
        assert_eq!(releases(&b), current, "first use");

        if uncopied {
            // The missing parent buffer stops the import before the child.
            child.attach(Some(&b), 0, 0);
            child.commit();
            mid.attach(None, 0, 0);
            mid.commit();
            a.surface.commit();
            a.roundtrip();
            assert_eq!(releases(&b), current, "uncopied current use stays held");
        }

        child.attach(Some(&b), 0, 0);
        child.damage_buffer(0, 0, 60, 40);
        child.commit();
        a.roundtrip();
        assert_eq!(releases(&b), current, "reuse waiting for parent");

        if pending {
            child.attach(Some(&b), 0, 0);
        }
        sub.destroy();
        child.destroy();
        mid_sub.destroy();
        mid.destroy();
        a.surface.commit();
        a.roundtrip();
        assert_eq!(releases(&b), current + 1, "canceling reuse (uncopied={uncopied}, pending={pending})");
        b.destroy();
        backing.destroy();
        a.roundtrip();
        wait_shm_pools(&c, baseline, "canceled child reuse's pools freed");
    }
}

#[test]
fn cached_reuse_released_on_subsurface_destruction_gles() {
    cached_subsurface_reuse_release("gles");
}

#[test]
fn cached_reuse_released_on_subsurface_destruction_pixman() {
    cached_subsurface_reuse_release("pixman");
}

fn delay_commit(timer: &wp_commit_timer_v1::WpCommitTimerV1, delay: Duration) {
    use aizome_comp_core::smithay::reexports::rustix::time::{ClockId, clock_gettime};

    let now = clock_gettime(ClockId::Monotonic);
    let at = Duration::new(now.tv_sec as u64, now.tv_nsec as u32) + delay;
    timer.set_timestamp((at.as_secs() >> 32) as u32, at.as_secs() as u32, at.subsec_nanos());
}

/// Desync submits both cached commits. Only the second has a timestamp.
/// Switching back to sync while it waits affects only subsequent commits.
fn resynchronize_timed_child(renderer: &str) {
    let (c, current) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let w = c.window("org.example.probe").unwrap();
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let sub = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    let timing: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let timer = timing.get_timer(&child, &a.qh, ());
    let first = a.buffer(60, 40, 0x333333);
    let ready = a.buffer(60, 40, 0x22aa44);
    let timed = a.buffer(60, 40, 0xaa2244);
    child.attach(Some(&first), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&first), current);

    c.settle();
    child.attach(Some(&ready), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    a.roundtrip();
    assert_eq!(releases(&ready), 0, "the first cached commit still waits for its parent");

    let delay = Duration::from_secs(1);
    let sent = Instant::now();
    delay_commit(&timer, delay);
    child.attach(Some(&timed), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    sub.set_desync();
    sub.set_sync();
    a.roundtrip();
    assert_eq!(releases(&first), 1, "desync replaced the original image");
    assert_eq!(releases(&ready), current, "the later timestamp cannot block the first cached commit");
    assert_eq!(releases(&timed), 0, "upload still blocked");
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 20, rgb(0x22aa44), "the untimed image appears on desync");

    // No parent commit. Pixman releases the old buffer on replacement,
    // GLES releases the new one on upload. Allow a frame of vblank lead.
    a.wait("the independent timed commit", |_| releases(&ready) == 1 && releases(&timed) == current);
    assert!(sent.elapsed() >= delay - Duration::from_millis(20), "timestamp ignored");
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 20, rgb(0xaa2244), "the timed child updated independently");

    child.attach(None, 0, 0);
    child.commit();
    a.roundtrip();
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 20, rgb(0xaa2244), "the next child commit waits for its parent");
    assert_eq!(releases(&timed), current);
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&first), 1);
    assert_eq!(releases(&ready), 1);
    assert_eq!(releases(&timed), 1);
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 20, rgb(0x2266cc), "the parent applied the detach");
}

#[test]
fn resynchronize_timed_child_gles() {
    resynchronize_timed_child("gles");
}

#[test]
fn resynchronize_timed_child_pixman() {
    resynchronize_timed_child("pixman");
}

/// A child captured by a timed commit moves to another parent before
/// that commit applies. The old parent's current tree no longer contains
/// the child, but the transaction still owes it an update.
fn reparent_timed_child(renderer: &str) {
    let (c, current) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let w = c.window("org.example.probe").unwrap();
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let parent = a.compositor.create_surface(&a.qh, ());
    let parent_sub = sc.get_subsurface(&parent, &a.surface, &a.qh, ());
    parent_sub.set_desync();
    let child = a.compositor.create_surface(&a.qh, ());
    let old_sub = sc.get_subsurface(&child, &parent, &a.qh, ());
    let first = a.buffer(100, 80, 0x333333);
    parent.attach(Some(&first), 0, 0);
    parent.damage_buffer(0, 0, 100, 80);
    parent.commit();
    a.surface.commit();
    a.roundtrip();
    c.settle();

    let timing: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let timer = timing.get_timer(&parent, &a.qh, ());
    let timed = a.buffer(100, 80, 0xaa2244);
    let image = a.buffer(60, 40, 0x22aa44);
    child.attach(Some(&image), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    delay_commit(&timer, Duration::from_secs(1));
    parent.attach(Some(&timed), 0, 0);
    parent.damage_buffer(0, 0, 100, 80);
    parent.commit();

    // Move the child beside its old parent. The toplevel makes the new
    // position visible, but cannot take the already submitted update.
    old_sub.destroy();
    let sub = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    sub.set_position(120, 0);
    sub.set_desync();
    a.surface.commit();
    a.roundtrip();
    let (x, y) = (w.geometry.x + 30, w.geometry.y + 20);
    assert_eq!(releases(&first), current);
    assert_eq!(releases(&timed), 0);
    assert_eq!(releases(&image), 0, "the first parent still owns this commit");
    let img = c.screenshot();
    assert_px(&img, x, y, rgb(0x333333), "the original parent image");
    assert_px(&img, x + 120, y, rgb(0x2266cc), "the child's image is still waiting");

    // Observe the deadline through the old parent's own releases. No
    // further child or toplevel commit should be needed to show the child.
    a.wait("the original parent's timed update", |_| releases(&first) == 1 && releases(&timed) == current);
    let img = c.screenshot();
    assert_px(&img, x, y, rgb(0xaa2244), "the old parent updated without the child");
    assert_px(&img, x + 120, y, rgb(0x22aa44), "the child updated at its new position");
    a.roundtrip();
    assert_eq!(releases(&image), current, "the reparented child was processed at the deadline");

    child.attach(None, 0, 0);
    child.commit();
    parent.attach(None, 0, 0);
    parent.commit();
    a.roundtrip();
    assert_eq!(releases(&image), 1);
    assert_eq!(releases(&first), 1);
    assert_eq!(releases(&timed), 1);
}

#[test]
fn reparent_timed_child_gles() {
    reparent_timed_child("gles");
}

#[test]
fn reparent_timed_child_pixman() {
    reparent_timed_child("pixman");
}

/// Reversing the tree makes the child's first commit reachable through
/// its new descendant. Its independent commit must still wait behind it.
fn reparent_reversed_roles(renderer: &str) {
    let (c, current) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let w = c.window("org.example.probe").unwrap();
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let parent = a.compositor.create_surface(&a.qh, ());
    let child = a.compositor.create_surface(&a.qh, ());
    let parent_sub = sc.get_subsurface(&parent, &a.surface, &a.qh, ());
    let child_sub = sc.get_subsurface(&child, &parent, &a.qh, ());
    let timing: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let timer = timing.get_timer(&a.surface, &a.qh, ());
    let first = a.buffer(60, 40, 0xaa2244);
    let next = a.buffer(60, 40, 0x22aa44);
    c.settle();
    child.attach(Some(&first), 0, 0);
    child.commit();
    parent.commit();
    let delay = Duration::from_secs(1);
    let sent = Instant::now();
    delay_commit(&timer, delay);
    a.surface.commit();

    child_sub.destroy();
    parent_sub.destroy();
    let outer = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    outer.set_desync();
    let inner = sc.get_subsurface(&parent, &child, &a.qh, ());
    parent.commit();
    child.attach(Some(&next), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    // The new association was created after the timed root snapshot.
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&first), 0, "the timed toplevel still holds the first commit");
    assert_eq!(releases(&next), 0);

    a.wait("both commits after role reversal", |_| releases(&first) == 1 && releases(&next) == current);
    assert!(sent.elapsed() >= delay - Duration::from_millis(20), "the independent commit bypassed the timer");
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 20, rgb(0x22aa44), "the second commit is visible");
    timer.destroy();
    inner.destroy();
    parent.destroy();
    outer.destroy();
    child.destroy();
    a.roundtrip();
    assert_eq!(releases(&first), 1);
    assert_eq!(releases(&next), 1);
}

#[test]
fn reparent_reversed_roles_gles() {
    reparent_reversed_roles("gles");
}

#[test]
fn reparent_reversed_roles_pixman() {
    reparent_reversed_roles("pixman");
}

/// C is desynchronized locally but synchronized through P. Destroying
/// P makes C independent even if its subsurface object is still alive.
fn orphaned_child_timer(renderer: &str, inherited: bool) {
    let (c, _) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let parent = a.compositor.create_surface(&a.qh, ());
    let parent_sub = sc.get_subsurface(&parent, &a.surface, &a.qh, ());
    let child = a.compositor.create_surface(&a.qh, ());
    let sub = sc.get_subsurface(&child, &parent, &a.qh, ());
    if inherited {
        sub.set_desync();
    }
    let timing: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let timer = timing.get_timer(&child, &a.qh, ());
    let image = a.buffer(60, 40, 0xaa2244);
    let delay = Duration::from_secs(1);
    let sent = Instant::now();
    delay_commit(&timer, delay);
    child.attach(Some(&image), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    parent_sub.destroy();
    parent.destroy();
    child.attach(None, 0, 0);
    child.commit();
    a.roundtrip();
    assert_eq!(releases(&image), 0, "orphaning cannot bypass the child's timer");
    if !inherited {
        sub.set_desync();
    }
    a.wait("the orphan's timed image and detach", |_| releases(&image) == 1);
    assert!(sent.elapsed() >= delay - Duration::from_millis(20), "the detach bypassed the timestamp");
    timer.destroy();
    sub.destroy();
    child.destroy();
    a.roundtrip();
    assert_eq!(releases(&image), 1);
}

#[test]
fn orphaned_child_timer_gles() {
    orphaned_child_timer("gles", true);
    orphaned_child_timer("gles", false);
}

#[test]
fn orphaned_child_timer_pixman() {
    orphaned_child_timer("pixman", true);
    orphaned_child_timer("pixman", false);
}

/// A FIFO wait can outlive the subsurface role. The timer ensures the
/// barrier cannot become current until the child has left the display tree.
fn detached_fifo_waiter(renderer: &str) {
    let (c, _) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let sub = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    sub.set_desync();
    let timing: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let timer = timing.get_timer(&child, &a.qh, ());
    let fifos: wp_fifo_manager_v1::WpFifoManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let fifo = fifos.get_fifo(&child, &a.qh, ());
    let first = a.buffer(60, 40, 0xaa2244);
    let next = a.buffer(60, 40, 0x22aa44);

    // The first backstop tick at one second sees no installed barrier.
    // It must rearm and let the next tick wake the detached child.
    delay_commit(&timer, Duration::from_millis(1500));
    fifo.set_barrier();
    child.attach(Some(&first), 0, 0);
    child.commit();
    fifo.wait_barrier();
    child.attach(Some(&next), 0, 0);
    child.commit();
    child.attach(None, 0, 0);
    child.commit();
    sub.destroy();
    a.roundtrip();
    assert_eq!(releases(&first), 0);
    assert_eq!(releases(&next), 0);
    a.wait("the detached FIFO wait and detach", |_| releases(&first) == 1 && releases(&next) == 1);
    fifo.destroy();
    timer.destroy();
    child.destroy();
    a.roundtrip();
    assert_eq!(releases(&first), 1);
    assert_eq!(releases(&next), 1);
}

#[test]
fn detached_fifo_waiter_gles() {
    detached_fifo_waiter("gles");
}

#[test]
fn detached_fifo_waiter_pixman() {
    detached_fifo_waiter("pixman");
}

enum ChildProgress {
    ParentDestroyed,
    TimerExpires,
    NewParentCommits,
}

/// The first child commit is reachable from a timed parent. Its
/// independent replacement must wait until the first commit can apply.
fn reparent_timed_parent(renderer: &str, progress: ChildProgress) {
    let (c, current) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let w = c.window("org.example.probe").unwrap();
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let parent = a.compositor.create_surface(&a.qh, ());
    let parent_sub = sc.get_subsurface(&parent, &a.surface, &a.qh, ());
    let child = a.compositor.create_surface(&a.qh, ());
    let old_sub = sc.get_subsurface(&child, &parent, &a.qh, ());
    let timing: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let timer = timing.get_timer(&parent, &a.qh, ());
    let first = a.buffer(60, 40, 0xaa2244);
    let next = a.buffer(60, 40, 0x22aa44);
    c.settle();
    child.attach(Some(&first), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    let delay = Duration::from_secs(if matches!(progress, ChildProgress::TimerExpires) { 1 } else { 60 });
    let sent = Instant::now();
    delay_commit(&timer, delay);
    parent.commit();
    parent_sub.set_desync();
    old_sub.destroy();
    let sub = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    sub.set_desync();
    timer.destroy();
    parent_sub.destroy();
    child.attach(Some(&next), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    a.roundtrip();
    assert_eq!(releases(&first), 0);
    assert_eq!(releases(&next), 0);
    match progress {
        // No subsequent surface commit wakes the queue in these cases.
        ChildProgress::ParentDestroyed => parent.destroy(),
        ChildProgress::TimerExpires => {}
        ChildProgress::NewParentCommits => {
            // The new parent reaches all three child updates through
            // SCU -> DCU -> SCU. Only the old parent has a timestamp.
            sub.set_sync();
            child.commit();
            a.surface.commit();
            a.roundtrip();
            assert_eq!(releases(&first), 1, "the new parent must reach through the independent commit");
            assert_eq!(releases(&next), current);
        }
    }
    a.wait("the surviving child", |_| releases(&first) == 1 && releases(&next) == current);
    if matches!(progress, ChildProgress::TimerExpires) {
        assert!(sent.elapsed() >= delay - Duration::from_millis(20), "a live parent's timer still applies");
    }
    if !matches!(progress, ChildProgress::ParentDestroyed) {
        parent.destroy();
    }
    // Adding the child to its new parent is itself double buffered.
    a.surface.commit();
    a.roundtrip();
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 20, rgb(0x22aa44), "the child made progress");
    sub.destroy();
    child.destroy();
    a.roundtrip();
    assert_eq!(releases(&first), 1);
    assert_eq!(releases(&next), 1);
}

#[test]
fn reparent_timed_parent_gles() {
    reparent_timed_parent("gles", ChildProgress::ParentDestroyed);
    reparent_timed_parent("gles", ChildProgress::TimerExpires);
}

#[test]
fn reparent_timed_parent_pixman() {
    reparent_timed_parent("pixman", ChildProgress::ParentDestroyed);
    reparent_timed_parent("pixman", ChildProgress::TimerExpires);
}

#[test]
fn reparent_through_dcu_gles() {
    reparent_timed_parent("gles", ChildProgress::NewParentCommits);
}

#[test]
fn reparent_through_dcu_pixman() {
    reparent_timed_parent("pixman", ChildProgress::NewParentCommits);
}

/// A synchronized parent took the child's commit but died before the
/// toplevel committed. The new parent can pick up that same update.
fn reparent_after_parent_destroy(renderer: &str) {
    let (c, current) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let w = c.window("org.example.probe").unwrap();
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let parent = a.compositor.create_surface(&a.qh, ());
    let parent_sub = sc.get_subsurface(&parent, &a.surface, &a.qh, ());
    let child = a.compositor.create_surface(&a.qh, ());
    let old_sub = sc.get_subsurface(&child, &parent, &a.qh, ());
    let image = a.buffer(60, 40, 0x22aa44);
    child.attach(Some(&image), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    parent.commit();
    old_sub.destroy();
    parent_sub.destroy();
    parent.destroy();
    let sub = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    a.roundtrip();
    assert!(releases(&image) <= current, "a retained image stays busy until it can be copied");

    // No second child commit. Its first one must still be reachable.
    a.surface.commit();
    a.roundtrip();
    c.settle();
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 20, rgb(0x22aa44), "the new parent applied the child's image");
    assert_eq!(releases(&image), current);
    sub.destroy();
    child.destroy();
    a.roundtrip();
    assert_eq!(releases(&image), 1);
}

#[test]
fn reparent_after_parent_destroy_gles() {
    reparent_after_parent_destroy("gles");
}

#[test]
fn reparent_after_parent_destroy_pixman() {
    reparent_after_parent_destroy("pixman");
}

/// The first parent is synchronized and still waiting for the toplevel.
/// Desync moves the child's update out of that dependency, timer included.
fn reparent_before_parent_submission(renderer: &str) {
    let (c, current) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let w = c.window("org.example.probe").unwrap();
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let parent = a.compositor.create_surface(&a.qh, ());
    let parent_sub = sc.get_subsurface(&parent, &a.surface, &a.qh, ());
    let child = a.compositor.create_surface(&a.qh, ());
    let old_sub = sc.get_subsurface(&child, &parent, &a.qh, ());
    let timing: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let timer = timing.get_timer(&child, &a.qh, ());
    let backing = a.buffer(100, 80, 0x333333);
    let timed = a.buffer(60, 40, 0xaa2244);
    let next = a.buffer(60, 40, 0x22aa44);
    c.settle();
    let delay = Duration::from_secs(1);
    let sent = Instant::now();
    delay_commit(&timer, delay);
    child.attach(Some(&timed), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    parent.attach(Some(&backing), 0, 0);
    parent.damage_buffer(0, 0, 100, 80);
    parent.commit();

    old_sub.destroy();
    let sub = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    sub.set_position(120, 0);
    sub.set_desync();
    child.attach(Some(&next), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&timed), 0, "the first commit still waits for its timestamp");
    assert_eq!(releases(&next), 0, "the next commit must wait behind it");
    assert_eq!(releases(&backing), current);
    let (x, y) = (w.geometry.x + 30, w.geometry.y + 20);
    let img = c.screenshot();
    assert_px(&img, x, y, rgb(0x333333), "the old parent no longer waits on the child's timer");
    assert_px(&img, x + 120, y, rgb(0x2266cc), "neither child commit has appeared");

    a.wait("both child commits", |_| releases(&timed) == 1 && releases(&next) == current);
    assert!(sent.elapsed() >= delay - Duration::from_millis(20), "the second commit bypassed the timestamp");
    let img = c.screenshot();
    assert_px(&img, x + 120, y, rgb(0x22aa44), "the second commit appears at the new position");
    timer.destroy();
    sub.destroy();
    child.destroy();
    parent_sub.destroy();
    parent.destroy();
    a.roundtrip();
    assert_eq!(releases(&timed), 1);
    assert_eq!(releases(&next), 1);
    assert_eq!(releases(&backing), 1);
}

#[test]
fn reparent_before_parent_submission_gles() {
    reparent_before_parent_submission("gles");
}

#[test]
fn reparent_before_parent_submission_pixman() {
    reparent_before_parent_submission("pixman");
}

/// Both parents depend on the child's first commit. The new parent
/// submits first and also depends on the second commit. Only one of
/// those child commits has a timer.
fn reparent_shared_dependency(renderer: &str, delay_first: bool) {
    let (c, current) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let w = c.window("org.example.probe").unwrap();
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let original = a.compositor.create_surface(&a.qh, ());
    let original_sub = sc.get_subsurface(&original, &a.surface, &a.qh, ());
    let sibling = a.compositor.create_surface(&a.qh, ());
    let sibling_sub = sc.get_subsurface(&sibling, &a.surface, &a.qh, ());
    sibling_sub.set_desync();
    sibling_sub.set_position(120, 0);
    let background = a.buffer(100, 80, 0x605030);
    sibling.attach(Some(&background), 0, 0);
    sibling.damage_buffer(0, 0, 100, 80);
    sibling.commit();
    a.surface.commit();
    a.roundtrip();
    c.settle();

    let child = a.compositor.create_surface(&a.qh, ());
    let old_sub = sc.get_subsurface(&child, &original, &a.qh, ());
    let timing: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let timer = timing.get_timer(&child, &a.qh, ());
    let backing = a.buffer(100, 80, 0x333333);
    let first = a.buffer(60, 40, 0xaa2244);
    let second = a.buffer(60, 40, 0x22aa44);
    let delay = Duration::from_secs(1);
    let sent = Instant::now();
    if delay_first {
        delay_commit(&timer, delay);
    }
    child.attach(Some(&first), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    original.attach(Some(&backing), 0, 0);
    original.damage_buffer(0, 0, 100, 80);
    original.commit();
    // Submit the original dependency before the role disappears. A
    // synchronized parent alone has not made its child reachable by a DCU.
    a.surface.commit();

    // The independently submitted update still owns the original edge.
    old_sub.destroy();
    let new_sub = sc.get_subsurface(&child, &sibling, &a.qh, ());
    if !delay_first {
        delay_commit(&timer, delay);
    }
    child.attach(Some(&second), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    sibling.commit();
    a.surface.commit();
    a.roundtrip();

    let (x, y) = (w.geometry.x + 30, w.geometry.y + 20);
    let img = c.screenshot();
    if delay_first {
        assert_px(&img, x, y, rgb(0x2266cc), "the original parent still waits for the shared commit");
        assert_px(&img, x + 120, y, rgb(0x605030), "the new parent also waits");
        assert_eq!(releases(&backing), 0);
        assert_eq!(releases(&first), 0);
    } else {
        assert_px(&img, x, y, rgb(0x333333), "the later timer cannot block the original parent");
        assert_px(&img, x + 120, y, rgb(0x605030), "the new parent has not applied the child's addition");
        assert_eq!(releases(&backing), current);
        assert_eq!(releases(&first), current);
    }
    assert_eq!(releases(&second), 0);

    a.wait("the second child commit", |_| releases(&first) == 1 && releases(&second) == current);
    assert!(sent.elapsed() >= delay - Duration::from_millis(20), "timestamp ignored");
    let img = c.screenshot();
    assert_px(&img, x, y, rgb(0x333333), "the original parent is visible");
    assert_px(&img, x + 120, y, rgb(0x22aa44), "the new parent shows the second child commit");
    timer.destroy();
    new_sub.destroy();
    child.destroy();
    original_sub.destroy();
    original.destroy();
    sibling_sub.destroy();
    sibling.destroy();
    a.roundtrip();
    for buffer in [&first, &second, &backing, &background] {
        assert_eq!(releases(buffer), 1, "one release per buffer after teardown");
    }
}

#[test]
fn reparent_shared_first_commit_delayed_gles() {
    reparent_shared_dependency("gles", true);
}

#[test]
fn reparent_shared_first_commit_delayed_pixman() {
    reparent_shared_dependency("pixman", true);
}

#[test]
fn reparent_shared_second_commit_delayed_gles() {
    reparent_shared_dependency("gles", false);
}

#[test]
fn reparent_shared_second_commit_delayed_pixman() {
    reparent_shared_dependency("pixman", false);
}

/// A timer delays a toplevel commit. Cover both reuse of the current
/// buffer and a buffer seen only by the blocked transaction.
fn timed_reuse_release(renderer: &str) {
    let (c, current) = start_with_renderer(renderer);
    for (reuse, pending) in [(true, false), (true, true), (false, false)] {
        let mut a = Client::new(&c, "org.example.probe");
        let timing: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
        let timer = timing.get_timer(&a.surface, &a.qh, ());
        let b = a.buffer(300, 200, 0x22aa44);
        if reuse {
            a.surface.attach(Some(&b), 0, 0);
            a.surface.damage_buffer(0, 0, 300, 200);
            a.surface.commit();
            a.roundtrip();
            assert_eq!(releases(&b), current, "first use");
        }

        // Keep the commit queued even if a busy host delays the round trip.
        delay_commit(&timer, Duration::from_secs(60));
        a.surface.attach(Some(&b), 0, 0);
        a.surface.damage_buffer(0, 0, 300, 200);
        a.surface.commit();
        a.roundtrip();
        let before = if reuse { current } else { 0 };
        assert_eq!(releases(&b), before, "waiting for timestamp");

        if pending {
            a.surface.attach(Some(&b), 0, 0);
        }
        timer.destroy();
        a.toplevel.1.destroy();
        a.toplevel.0.destroy();
        a.surface.destroy();
        a.roundtrip();
        c.settle();
        a.roundtrip();
        assert_eq!(releases(&b), before + 1, "canceling timed commit (reuse={reuse}, pending={pending})");
        b.destroy();
        a.roundtrip();
        drop(a);
        c.wait_windows("the client disconnected", |windows| windows.is_empty());
        wait_shm_pools(&c, (0, 0), "canceled timed commit's pool freed");
    }
}

#[test]
fn cached_reuse_released_on_toplevel_destruction_gles() {
    timed_reuse_release("gles");
}

#[test]
fn cached_reuse_released_on_toplevel_destruction_pixman() {
    timed_reuse_release("pixman");
}

/// Reusing a released buffer does not guarantee another upload. A parent
/// unmap makes Smithay skip importing its child, so that use must go back
/// to Smithay's release on replacement or destruction.
fn reused_subsurface_buffer_release(renderer_name: &str, replace: bool) {
    let (c, current) = start_with_renderer(renderer_name);
    let mut a = Client::new(&c, "org.example.probe");
    let subcompositor: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let _sub = subcompositor.get_subsurface(&child, &a.surface, &a.qh, ());
    let b = a.buffer(60, 40, 0x22aa44);
    child.attach(Some(&b), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&b), current, "the first commit's release after upload");

    child.attach(Some(&b), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    a.surface.attach(None, 0, 0);
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&b), current, "the uncopied reuse remains in use");

    if replace {
        let replacement = a.buffer(60, 40, 0xaa2244);
        child.attach(Some(&replacement), 0, 0);
        child.commit();
        a.surface.commit();
        a.roundtrip();
        assert_eq!(releases(&b), current + 1, "one release on replacement after reuse");
    }
    child.destroy();
    a.roundtrip();
    c.settle();
    a.roundtrip();
    assert_eq!(releases(&b), current + 1, "one release for the uncopied use");
}

#[test]
fn reused_subsurface_buffer_released_after_unmap_gles() {
    reused_subsurface_buffer_release("gles", false);
    reused_subsurface_buffer_release("gles", true);
}

#[test]
fn reused_subsurface_buffer_released_after_unmap_pixman() {
    reused_subsurface_buffer_release("pixman", false);
    reused_subsurface_buffer_release("pixman", true);
}

/// Hide a child under a bufferless parent, then reattach and show it.
/// Its two overlapping uses end together, even when the first use of
/// this buffer was separated from them by a different buffer.
fn reused_subsurface_buffer_copied_again(renderer_name: &str, between: bool) {
    let (c, current) = start_with_renderer(renderer_name);
    let mut a = Client::new(&c, "org.example.probe");
    let w = c.window("org.example.probe").unwrap();
    let subcompositor: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let mid = a.compositor.create_surface(&a.qh, ());
    let _mid_sub = subcompositor.get_subsurface(&mid, &a.surface, &a.qh, ());
    let child = a.compositor.create_surface(&a.qh, ());
    let _child_sub = subcompositor.get_subsurface(&child, &mid, &a.qh, ());
    let b = a.buffer(60, 40, 0x22aa44);
    // Include a different size to exercise stale damage from a hidden
    // commit when the original texture size comes back.
    let other = a.buffer(80, 50, 0xaa2244);
    // Commits `buffer` on `child`, copied or skipped by `mid`'s buffer,
    // and returns `b`'s releases so far.
    let mut step = |buffer: &wl_buffer::WlBuffer, copied: bool| {
        child.attach(Some(buffer), 0, 0);
        child.damage_buffer(0, 0, 80, 50);
        child.commit();
        if copied {
            let backing = a.buffer(100, 80, 0x333333);
            mid.attach(Some(&backing), 0, 0);
            mid.damage_buffer(0, 0, 100, 80);
        } else {
            mid.attach(None, 0, 0);
        }
        mid.commit();
        a.surface.commit();
        a.roundtrip();
        c.settle();
        a.roundtrip();
        releases(&b)
    };

    let mut before = step(&b, true);
    assert_eq!(before, current, "the first use's release after upload");
    if between {
        before = step(&other, false);
        assert_eq!(before, 1, "one release for the first use after another buffer replaces it");
    }
    assert_eq!(step(&b, false), before, "the skipped reuse stays in use");
    let copied = before + current;
    assert_eq!(step(&b, true), copied, "one release when the copy ends both uses");
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 30, w.geometry.y + 20, rgb(0x22aa44), "remapped child image");
    let replaced = before + 1;
    assert_eq!(step(&other, true), replaced, "replacement: nothing owed under GLES, one for the run under pixman");

    child.destroy();
    a.roundtrip();
    c.settle();
    a.roundtrip();
    assert_eq!(releases(&b), replaced, "no release on destruction after replacement");
}

#[test]
fn reused_subsurface_buffer_released_when_copied_again_gles() {
    reused_subsurface_buffer_copied_again("gles", false);
    reused_subsurface_buffer_copied_again("gles", true);
}

#[test]
fn reused_subsurface_buffer_released_when_copied_again_pixman() {
    reused_subsurface_buffer_copied_again("pixman", false);
    reused_subsurface_buffer_copied_again("pixman", true);
}

/// Across separate commits, GLES can finish each use before the next one
/// starts. Pixman keeps reading while either child still draws the buffer.
fn independent_children(c: &Compositor, current: usize) {
    let mut a = Client::new(c, "org.example.probe");
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let left = a.compositor.create_surface(&a.qh, ());
    let right = a.compositor.create_surface(&a.qh, ());
    let sub_left = sc.get_subsurface(&left, &a.surface, &a.qh, ());
    let sub_right = sc.get_subsurface(&right, &a.surface, &a.qh, ());
    sub_left.set_desync();
    sub_right.set_desync();

    let shared = a.buffer(40, 40, 0x22aa44);
    for (i, child) in [&left, &right].into_iter().cycle().take(8).enumerate() {
        child.attach(Some(&shared), 0, 0);
        if i < 2 {
            child.damage_buffer(0, 0, 40, 40);
        }
        child.commit();
        a.roundtrip();
        assert_eq!(releases(&shared), (i + 1) * current, "alternating commit {i}");
    }
    right.attach(None, 0, 0);
    right.commit();
    a.roundtrip();
    assert_eq!(releases(&shared), 8 * current, "the left child is still mapped");

    right.attach(Some(&shared), 0, 0);
    right.commit();
    a.roundtrip();
    assert_eq!(releases(&shared), 9 * current, "right child reattaches");

    let other = a.buffer(40, 40, 0xaa2244);
    left.attach(Some(&other), 0, 0);
    left.commit();
    a.roundtrip();
    assert_eq!(releases(&shared), 9 * current, "the right child is still mapped");
    assert_eq!(releases(&other), current, "unrelated buffer is independent");
    right.destroy();
    a.roundtrip();
    assert_eq!(releases(&shared), if current == 1 { 9 } else { 1 }, "last shared use ends");
    left.destroy();
    a.roundtrip();
    assert_eq!(releases(&other), 1);
    destroy_traced(c, &mut a, shared);
}

/// Both children commit the same buffer before one parent commit. Even
/// when one upload succeeds, the other may still need the original pixels.
fn synchronized_children(c: &Compositor, current: usize) {
    let mut a = Client::new(c, "org.example.sync");
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let mid = a.compositor.create_surface(&a.qh, ());
    let _mid_sub = sc.get_subsurface(&mid, &a.surface, &a.qh, ());
    let backing = a.buffer(80, 80, 0x333333);
    mid.attach(Some(&backing), 0, 0);
    let left = a.compositor.create_surface(&a.qh, ());
    let _left_sub = sc.get_subsurface(&left, &mid, &a.qh, ());
    let right = a.compositor.create_surface(&a.qh, ());
    let _right_sub = sc.get_subsurface(&right, &a.surface, &a.qh, ());
    let shared = a.buffer(40, 40, 0x2266cc);
    let other = a.buffer(40, 40, 0xaa2244);

    for child in [&left, &right] {
        child.attach(Some(&shared), 0, 0);
        child.damage_buffer(0, 0, 40, 40);
        child.commit();
    }
    a.roundtrip();
    assert_eq!(releases(&shared), 0, "both uses are cached");
    mid.commit();
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&shared), current, "one release for two overlapping uses");

    // Hide the left child while the right replaces the shared buffer.
    mid.attach(None, 0, 0);
    left.attach(Some(&shared), 0, 0);
    left.commit();
    right.attach(Some(&other), 0, 0);
    right.commit();
    mid.commit();
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&shared), current, "the hidden child still needs the buffer");

    for child in [&left, &right] {
        child.attach(Some(&shared), 0, 0);
        child.commit();
    }
    mid.commit();
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&shared), current, "copying the right child cannot release the left child's pixels");
    assert_eq!(releases(&other), 1, "replacing an unrelated buffer releases it");

    left.destroy();
    a.roundtrip();
    assert_eq!(releases(&shared), 2 * current, "only Pixman still needs the right child's pixels");
    right.destroy();
    a.roundtrip();
    assert_eq!(releases(&shared), current + 1, "both children destroyed");
    destroy_traced(c, &mut a, shared);
}

/// Wayland leaves release delivery unspecified for a buffer shared across
/// surfaces. Aizome returns it once all readers are done.
fn shared_buffer_across_surfaces_release(renderer: &str) {
    let (c, current) = start_with_renderer_env(renderer, &[("WAYLAND_DEBUG", "server")]);
    independent_children(&c, current);
    synchronized_children(&c, current);
}

#[test]
fn shared_buffer_across_surfaces_released_when_idle_gles() {
    shared_buffer_across_surfaces_release("gles");
}

#[test]
fn shared_buffer_across_surfaces_released_when_idle_pixman() {
    shared_buffer_across_surfaces_release("pixman");
}

/// A committed but unapplied use already counts. Another client can
/// independently use a buffer with the same numeric protocol ID.
fn cached_buffer_isolation(renderer: &str) {
    let (c, current) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let mut peer = Client::new(&c, "org.example.peer");
    let shared = a.buffer(40, 40, 0x22aa44);
    let unrelated = peer.buffer(40, 40, 0xaa2244);
    assert_eq!(shared.id().protocol_id(), unrelated.id().protocol_id(), "exercise a client-local ID collision");

    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let cached = a.compositor.create_surface(&a.qh, ());
    let _sub = sc.get_subsurface(&cached, &a.surface, &a.qh, ());
    let visible = a.compositor.create_surface(&a.qh, ());
    let desync = sc.get_subsurface(&visible, &a.surface, &a.qh, ());
    desync.set_desync();
    cached.attach(Some(&shared), 0, 0);
    cached.commit();
    visible.attach(Some(&shared), 0, 0);
    visible.commit();
    a.roundtrip();
    assert_eq!(releases(&shared), 0, "the cached child keeps the visible child's buffer busy");

    peer.surface.attach(Some(&unrelated), 0, 0);
    peer.surface.commit();
    peer.roundtrip();
    assert_eq!(releases(&unrelated), current);
    peer.surface.attach(None, 0, 0);
    peer.surface.commit();
    peer.roundtrip();
    assert_eq!(releases(&unrelated), 1, "another client's buffer can become idle");

    visible.attach(None, 0, 0);
    visible.commit();
    a.roundtrip();
    assert_eq!(releases(&shared), 0, "the cached child still needs its buffer");
    cached.destroy();
    a.roundtrip();
    assert_eq!(releases(&shared), 1, "canceling the cached commit ends the final use");
    peer.roundtrip();
    assert_eq!(releases(&unrelated), 1, "no extra event on the other connection");
}

#[test]
fn cached_buffer_isolation_gles() {
    cached_buffer_isolation("gles");
}

#[test]
fn cached_buffer_isolation_pixman() {
    cached_buffer_isolation("pixman");
}

/// Time the parent commit and its round trip after flushing the child
/// commits. Use the same small buffer everywhere to isolate the cost of
/// tracking its attachments. Check release counts, not machine-specific times.
#[test]
#[ignore = "manual timing with an optimized build and a GLES render node"]
fn shared_buffer_commit_times_gles() {
    let (c, _) = start_with_renderer("gles");
    let mut a = Client::new(&c, "org.example.probe");
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let buffer = a.buffer(4, 4, 0x00aa33);
    let mut children = Vec::new();
    let mut expected = 0;
    for n in [16, 64, 128, 256, 512] {
        while children.len() < n {
            let child = a.compositor.create_surface(&a.qh, ());
            let sub = sc.get_subsurface(&child, &a.surface, &a.qh, ());
            let i = children.len() as i32;
            sub.set_position(i % 60 * 4, i / 60 * 4);
            children.push((child, sub));
        }
        a.roundtrip();
        let mut samples = [Duration::ZERO; 9];
        for elapsed in &mut samples {
            for (child, _) in &children {
                child.attach(Some(&buffer), 0, 0);
                child.damage_buffer(0, 0, 4, 4);
                child.commit();
            }
            a.roundtrip();
            let start = Instant::now();
            a.surface.commit();
            a.roundtrip();
            *elapsed = start.elapsed();
            expected += 1;
            assert_eq!(releases(&buffer), expected);
        }
        samples.sort_unstable();
        eprintln!("{n} synchronized children, median {:?}", samples[samples.len() / 2]);
    }
}

/// Only the test client's pools have this name. Count both open pool FDs
/// and mappings so cleanup after destroying the surface and disconnecting
/// its client is observable outside the compositor's own bookkeeping.
fn client_shm_pools(c: &Compositor) -> (usize, usize) {
    let pid = c.pid();
    let fds = std::fs::read_dir(format!("/proc/{pid}/fd"))
        .unwrap()
        .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
        .filter(|path| path.to_string_lossy().contains("memfd:aizome-probe"))
        .count();
    let maps = std::fs::read_to_string(format!("/proc/{pid}/maps"))
        .unwrap()
        .lines()
        .filter(|line| line.contains("memfd:aizome-probe"))
        .count();
    (fds, maps)
}

/// Smithay drops `wl_shm_pool` mappings and FDs asynchronously on its
/// `"Shm dropping thread"`. Poll until `/proc/{pid}` reflects cleanup
/// rather than relying on a single fixed sleep.
fn wait_shm_pools(c: &Compositor, want: (usize, usize), what: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let got = client_shm_pools(c);
        if got == want {
            return;
        }
        assert!(Instant::now() < deadline, "{what}: got {got:?}, want {want:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A committed buffer may be destroyed before its synchronized parent
/// applies it, provided its backing storage stays unchanged. Importing
/// the cached buffer must not retain its pool after its destroy callback
/// has already run. Destroying after the parent's commit is the control.
fn destroyed_subsurface_buffer_pools_freed(renderer_name: &str, destroy_before_parent: bool) {
    let (c, current) = start_with_renderer_env(renderer_name, &[("WAYLAND_DEBUG", "server")]);
    let mut a = Client::new(&c, "org.example.probe");
    let subcompositor: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let sub = subcompositor.get_subsurface(&child, &a.surface, &a.qh, ());
    let w = c.window("org.example.probe").unwrap();
    let baseline = client_shm_pools(&c);
    for i in 0..8 {
        let color = if i % 2 == 0 { 0x22aa44 } else { 0xaa2244 };
        let b = a.buffer(60, 40, color);
        child.attach(Some(&b), 0, 0);
        child.damage_buffer(0, 0, 60, 40);
        child.commit();
        if !destroy_before_parent {
            a.surface.commit();
        }
        a.roundtrip();
        let check = || {
            c.settle();
            let img = c.screenshot();
            assert_px(&img, w.geometry.x + 30, w.geometry.y + 20, rgb(color), "committed child pixels");
        };
        if !destroy_before_parent {
            // Force Pixman to create the alias before wl_buffer.destroy.
            check();
        }
        assert_eq!(releases(&b), if destroy_before_parent { 0 } else { current });
        destroy_traced(&c, &mut a, b);
        if destroy_before_parent {
            a.surface.commit();
            a.roundtrip();
        }
        check();
    }
    sub.destroy();
    child.destroy();
    a.roundtrip();
    wait_shm_pools(&c, baseline, "all child buffer pool FDs and mappings freed");
    drop(sub);
    drop(child);
    drop(subcompositor);
    drop(a);
    c.wait_windows("the client disconnected", |windows| windows.is_empty());
    wait_shm_pools(&c, (0, 0), "all client pool FDs and mappings freed on disconnect");
}

#[test]
fn subsurface_buffer_pools_freed_when_destroyed_before_parent_commit_gles() {
    destroyed_subsurface_buffer_pools_freed("gles", true);
}

#[test]
fn subsurface_buffer_pools_freed_when_destroyed_before_parent_commit_pixman() {
    destroyed_subsurface_buffer_pools_freed("pixman", true);
}

#[test]
fn subsurface_buffer_pools_freed_when_destroyed_after_parent_commit_gles() {
    destroyed_subsurface_buffer_pools_freed("gles", false);
}

#[test]
fn subsurface_buffer_pools_freed_when_destroyed_after_parent_commit_pixman() {
    destroyed_subsurface_buffer_pools_freed("pixman", false);
}

/// The import traversal stops at a bufferless toplevel. Its child stays
/// busy until the toplevel maps and GLES copies it, or Pixman stops drawing it.
fn unread_subsurface_buffer_kept(renderer_name: &str) {
    let (c, current) = start_with_renderer(renderer_name);
    let mut a = Client::new(&c, "org.example.probe");
    let wm: xdg_wm_base::XdgWmBase = a.globals.bind(&a.qh, 1..=6, ()).unwrap();
    let subcompositor: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let root = a.compositor.create_surface(&a.qh, ());
    let xs = wm.get_xdg_surface(&root, &a.qh, ());
    let tl = xs.get_toplevel(&a.qh, ());
    tl.set_app_id("org.example.late".into());
    root.commit();
    a.wait("the second toplevel's configure", |s| s.configures.contains(&xs));
    let child = a.compositor.create_surface(&a.qh, ());
    let sub = subcompositor.get_subsurface(&child, &root, &a.qh, ());
    sub.set_position(20, 20);
    let b = a.buffer(60, 40, 0x22aa44);
    child.attach(Some(&b), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    root.commit();
    a.roundtrip();
    c.settle();
    a.roundtrip();
    assert_eq!(releases(&b), 0, "a buffer nothing has read yet is kept");

    // The toplevel maps: the child's frame shows as it was committed.
    let rb = a.buffer(300, 200, 0x2266cc);
    root.attach(Some(&rb), 0, 0);
    root.commit();
    a.roundtrip();
    let w = c.wait_window("org.example.late");
    c.settle();
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 50, w.geometry.y + 40, rgb(0x22aa44), "the subsurface's pixels shown");
    a.roundtrip();
    assert_eq!(releases(&b), current, "GLES can release the child once it is finally uploaded");

    let b2 = a.buffer(60, 40, 0xaa2244);
    child.attach(Some(&b2), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    root.commit();
    a.roundtrip();
    c.settle();
    a.roundtrip();
    assert_eq!(releases(&b), 1, "one release for one commit");
    assert_eq!(releases(&b2), current, "the replacement, copied, goes back at once");

    sub.destroy();
    child.destroy();
    a.roundtrip();
    assert_eq!(releases(&b), 1, "no second release on destruction");
    assert_eq!(releases(&b2), 1, "one release on destruction");
}

#[test]
fn unread_subsurface_buffer_kept_gles() {
    unread_subsurface_buffer_kept("gles");
}

#[test]
fn unread_subsurface_buffer_kept_pixman() {
    unread_subsurface_buffer_kept("pixman");
}

/// A submitted parent's update survives the death of its timed child.
/// No later surface commit is allowed to wake the transaction queue.
fn destroyed_timed_child_retries_parent(renderer: &str, live_parent_timer: bool) {
    let (c, current) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let w = c.window("org.example.probe").unwrap();
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let role = sc.get_subsurface(&child, &a.surface, &a.qh, ());
    let timing: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child_timer = timing.get_timer(&child, &a.qh, ());
    let parent_timer = timing.get_timer(&a.surface, &a.qh, ());
    let image = a.buffer(300, 200, 0x22aa44);
    delay_commit(&child_timer, Duration::from_secs(60));
    child.commit();
    let sent = Instant::now();
    let delay = Duration::from_secs(2);
    if live_parent_timer {
        delay_commit(&parent_timer, delay);
    }
    a.surface.attach(Some(&image), 0, 0);
    a.surface.damage_buffer(0, 0, 300, 200);
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases(&image), 0, "child timer keeps parent queued");
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 150, w.geometry.y + 100, rgb(0x2266cc), "queued parent image");
    // This is the valid wl_surface destruction order. Destroying a timer
    // does not cancel the timestamp on an already committed update.
    role.destroy();
    child_timer.destroy();
    child.destroy();
    a.roundtrip();
    if live_parent_timer {
        assert!(sent.elapsed() < delay, "control must inspect the live timer before expiry");
        let img = c.screenshot();
        assert_px(&img, w.geometry.x + 150, w.geometry.y + 100, rgb(0x2266cc), "live parent timer remains pending");
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        c.settle();
        a.roundtrip();
        let img = c.screenshot();
        let px = img.px(w.geometry.x + 150, w.geometry.y + 100);
        if px == rgb(0x22aa44) {
            break;
        }
        assert!(Instant::now() < deadline, "parent froze after timed child destruction");
    }
    if live_parent_timer {
        assert!(sent.elapsed() >= delay - Duration::from_millis(20));
    }
    assert_eq!(releases(&image), current);
    parent_timer.destroy();
}

/// A timed root has already captured its child's two updates. Its death
/// must apply the surviving child, including the queued buffer detach.
fn destroyed_timed_parent_retries_child(renderer: &str, live_child_timer: bool, fifo_parent: bool) {
    let (c, _) = start_with_renderer(renderer);
    let mut a = Client::new(&c, "org.example.probe");
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let parent = a.compositor.create_surface(&a.qh, ());
    let parent_role = sc.get_subsurface(&parent, &a.surface, &a.qh, ());
    parent_role.set_desync();
    let child = a.compositor.create_surface(&a.qh, ());
    let child_role = sc.get_subsurface(&child, &parent, &a.qh, ());
    let timing: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let parent_timer = timing.get_timer(&parent, &a.qh, ());
    let child_timer = timing.get_timer(&child, &a.qh, ());
    let fifos: wp_fifo_manager_v1::WpFifoManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let fifo = fifos.get_fifo(&parent, &a.qh, ());
    if fifo_parent {
        // The independent parent can wait on FIFO. Its first timestamp
        // keeps the barrier from becoming active before its second
        // commit captures the child's updates.
        delay_commit(&parent_timer, Duration::from_secs(60));
        fifo.set_barrier();
        parent.commit();
    }
    let image = a.buffer(60, 40, 0x22aa44);
    let sent = Instant::now();
    let delay = Duration::from_secs(2);
    if live_child_timer {
        delay_commit(&child_timer, delay);
    }
    child.attach(Some(&image), 0, 0);
    child.commit();
    child.attach(None, 0, 0);
    child.commit();
    if fifo_parent {
        fifo.wait_barrier();
    } else {
        delay_commit(&parent_timer, Duration::from_secs(60));
    }
    parent.commit();
    a.roundtrip();
    assert_eq!(releases(&image), 0, "parent captured both child commits");
    parent_role.destroy();
    fifo.destroy();
    parent_timer.destroy();
    parent.destroy();
    a.roundtrip();
    if live_child_timer {
        assert!(sent.elapsed() < delay, "control must inspect the live timer before expiry");
        assert_eq!(releases(&image), 0, "live child timer remains pending");
    }
    a.wait("child queued behind destroyed timed parent", |_| releases(&image) == 1);
    if live_child_timer {
        assert!(sent.elapsed() >= delay - Duration::from_millis(20));
    }
    child_timer.destroy();
    child_role.destroy();
    child.destroy();
    a.roundtrip();
    assert_eq!(releases(&image), 1);
}

#[test]
fn destroyed_timed_child_retries_parent_gles() {
    destroyed_timed_child_retries_parent("gles", false);
    destroyed_timed_child_retries_parent("gles", true);
}
#[test]
fn destroyed_timed_child_retries_parent_pixman() {
    destroyed_timed_child_retries_parent("pixman", false);
    destroyed_timed_child_retries_parent("pixman", true);
}
#[test]
fn destroyed_timed_parent_retries_child_gles() {
    destroyed_timed_parent_retries_child("gles", false, false);
    destroyed_timed_parent_retries_child("gles", true, false);
}
#[test]
fn destroyed_timed_parent_retries_child_pixman() {
    destroyed_timed_parent_retries_child("pixman", false, false);
    destroyed_timed_parent_retries_child("pixman", true, false);
}

#[test]
fn destroyed_fifo_parent_retries_child_gles() {
    destroyed_timed_parent_retries_child("gles", false, true);
    destroyed_timed_parent_retries_child("gles", true, true);
}
#[test]
fn destroyed_fifo_parent_retries_child_pixman() {
    destroyed_timed_parent_retries_child("pixman", false, true);
    destroyed_timed_parent_retries_child("pixman", true, true);
}

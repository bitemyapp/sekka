//! What clients ask of the compositor's wl_shm and DnD paths: wl_shm in ABGR
//! and XBGR, every wl_shm buffer released once a commit, as soon as its
//! pixels are uploaded under GLES and when it is replaced, detached, or
//! destroyed under pixman (across windows, sync subsurfaces, cursors, and
//! drag icons), and drag and drop with an icon surface that moves
//! by wl_surface.offset and data source actions (version 3).

mod common;

use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use aizome_ipc::{Request, Response, Synthetic};
use common::*;
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source, wl_output,
    wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_subcompositor, wl_subsurface, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::commit_timing::v1::client::{wp_commit_timer_v1, wp_commit_timing_manager_v1};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};
use wayland_protocols_wlr::screencopy::v1::client::{zwlr_screencopy_frame_v1, zwlr_screencopy_manager_v1};

use wl_data_device_manager::DndAction;

fn memfd(name: &std::ffi::CStr) -> std::fs::File {
    use aizome_comp_core::smithay::reexports::rustix::fs::{MemfdFlags, memfd_create};
    memfd_create(name, MemfdFlags::CLOEXEC).expect("create test SHM file").into()
}

/// A bare client: one toplevel, its pointer and data device, and what it
/// heard.
#[derive(Default)]
struct Probe {
    formats: Vec<wl_shm::Format>,
    configured: bool,
    configures: Vec<xdg_surface::XdgSurface>,
    pointer_enter: Option<(wl_pointer::WlPointer, u32)>,
    button_serial: Option<u32>,
    // As a drag target.
    offer: Option<wl_data_offer::WlDataOffer>,
    offer_mimes: Vec<String>,
    entered: Option<u32>,
    source_actions: Option<DndAction>,
    dropped: bool,
    // As a drag source.
    target_mime: Option<Option<String>>,
    chosen_action: Option<DndAction>,
    send_requests: Vec<(String, OwnedFd)>,
    drop_performed: bool,
    finished: bool,
    // Ordered `(surface, output, entered)` transitions for `wl_surface.enter` / `leave`.
    output_events: Vec<(wl_surface::WlSurface, wl_output::WlOutput, bool)>,
    // Bound outputs with their geometry x-origin, so tests identify outputs unambiguously.
    output_x: Vec<(wl_output::WlOutput, i32)>,
    layer_configures: Vec<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1>,
    // For wlr-screencopy cursor pixel checks.
    copy_shm: Option<(wl_shm::Format, u32, u32, u32)>,
    copy_buffer_done: bool,
    copy_ready: bool,
    copy_failed: bool,
}

struct Client {
    conn: Connection,
    queue: EventQueue<Probe>,
    qh: QueueHandle<Probe>,
    globals: GlobalList,
    state: Probe,
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    seat: wl_seat::WlSeat,
    wm: xdg_wm_base::XdgWmBase,
    surface: wl_surface::WlSurface,
    toplevel: (xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel),
}

impl Client {
    fn new(c: &Compositor, app_id: &str) -> Client {
        let conn = Connection::from_socket(UnixStream::connect(c.dir.join(&c.socket)).unwrap()).unwrap();
        let (globals, mut queue) = registry_queue_init::<Probe>(&conn).unwrap();
        let qh = queue.handle();
        let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 5..=6, ()).unwrap();
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).unwrap();
        let wm: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=6, ()).unwrap();
        let seat: wl_seat::WlSeat = globals.bind(&qh, 5..=9, ()).unwrap();
        seat.get_pointer(&qh, ());
        let surface = compositor.create_surface(&qh, ());
        let xs = wm.get_xdg_surface(&surface, &qh, ());
        let tl = xs.get_toplevel(&qh, ());
        tl.set_app_id(app_id.into());
        surface.commit();
        let mut state = Probe::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !state.configured {
            queue.roundtrip(&mut state).unwrap();
            assert!(Instant::now() < deadline, "no configure");
        }
        let mut client =
            Client { conn, queue, qh, globals, state, compositor, shm, seat, wm, surface, toplevel: (xs, tl) };
        let b = client.buffer(300, 200, 0x2266cc, None);
        client.surface.attach(Some(&b), 0, 0);
        client.surface.commit();
        client.roundtrip();
        c.wait_window(app_id);
        client
    }

    fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.state).unwrap();
    }

    /// Dispatches until `f` holds.
    fn wait(&mut self, what: &str, f: impl Fn(&Probe) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !f(&self.state) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}: target {:?}, action {:?}, source actions {:?}, entered {:?}",
                self.state.target_mime,
                self.state.chosen_action,
                self.state.source_actions,
                self.state.entered
            );
            self.roundtrip();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A solid ARGB8888 buffer; `releases` counts the compositor's
    /// releases of it.
    fn buffer(&self, w: i32, h: i32, color: u32, releases: Option<Arc<AtomicUsize>>) -> wl_buffer::WlBuffer {
        self.buffer_in(wl_shm::Format::Argb8888, w, h, color, None, releases)
    }

    /// A buffer in a format: `color` (0xRRGGBB) everywhere, or only in
    /// `patch` (x, y, w, h) over 0x808080.
    fn buffer_in(
        &self,
        format: wl_shm::Format,
        w: i32,
        h: i32,
        color: u32,
        patch: Option<(i32, i32, i32, i32)>,
        releases: Option<Arc<AtomicUsize>>,
    ) -> wl_buffer::WlBuffer {
        let mut file = memfd(c"aizome-probe");
        let bytes = |c: u32| -> [u8; 4] {
            let (r, g, b) = ((c >> 16) as u8, (c >> 8) as u8, c as u8);
            match format {
                // Little-endian words: ARGB is B, G, R, A in memory; ABGR is R, G, B, A.
                wl_shm::Format::Abgr8888 | wl_shm::Format::Xbgr8888 => [r, g, b, 0xff],
                _ => [b, g, r, 0xff],
            }
        };
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let inside = patch.is_none_or(|(px, py, pw, ph)| x >= px && x < px + pw && y >= py && y < py + ph);
                data.extend_from_slice(&bytes(if inside { color } else { 0x808080 }));
            }
        }
        file.write_all(&data).unwrap();
        let pool = self.shm.create_pool(file.as_fd(), w * h * 4, &self.qh, ());
        let b = pool.create_buffer(0, w, h, w * 4, format, &self.qh, releases.unwrap_or_default());
        pool.destroy();
        b
    }

    /// Captures a small output region with the cursor composited and returns
    /// the RGB pixel at `(x, y)`.
    fn capture_pixel_with_cursor(&mut self, x: i32, y: i32) -> [u8; 3] {
        let output: wl_output::WlOutput = self.globals.bind(&self.qh, 1..=4, ()).unwrap();
        let manager: zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1 =
            self.globals.bind(&self.qh, 3..=3, ()).expect("wlr-screencopy 3");
        self.state.copy_shm = None;
        self.state.copy_buffer_done = false;
        self.state.copy_ready = false;
        self.state.copy_failed = false;

        let (rx, ry, rw, rh) = ((x - 2).max(0), (y - 2).max(0), 4, 4);
        let frame = manager.capture_output_region(1, &output, rx, ry, rw, rh, &self.qh, ());
        self.wait("screencopy buffer_done", |s| s.copy_buffer_done || s.copy_failed);
        assert!(!self.state.copy_failed, "screencopy with cursor failed before copy");
        let (format, w, h, stride) = self.state.copy_shm.expect("a wl_shm offer");
        assert_eq!(format, wl_shm::Format::Xrgb8888);

        let len = (stride * h) as usize;
        let mut file = memfd(c"aizome-cursor-copy");
        file.write_all(&vec![0u8; len]).unwrap();
        let pool = self.shm.create_pool(file.as_fd(), len as i32, &self.qh, ());
        let buf = pool.create_buffer(0, w as i32, h as i32, stride as i32, format, &self.qh, Arc::default());
        frame.copy(&buf);
        self.wait("screencopy ready", |s| s.copy_ready || s.copy_failed);
        assert!(!self.state.copy_failed, "screencopy with cursor failed");
        frame.destroy();
        pool.destroy();
        buf.destroy();
        self.roundtrip();

        file.seek(SeekFrom::Start(0)).unwrap();
        let mut bytes = vec![0u8; len];
        file.read_exact(&mut bytes).unwrap();
        let (px, py) = ((x - rx) as usize, (y - ry) as usize);
        let i = py * stride as usize + px * 4;
        [bytes[i + 2], bytes[i + 1], bytes[i]]
    }
}

fn synth(c: &Compositor, events: Vec<Synthetic>) {
    c.ok(Request::Synthesize { events });
}

/// Starts a headless compositor with `renderer_name` and returns it along
/// with the releases a commit's buffer gets while current (1 on GLES, 0 on
/// pixman). A pixman fallback cannot verify the GLES release path.
fn start_with_renderer_env(renderer_name: &str, env: &[(&str, &str)]) -> (Compositor, usize) {
    let c = Compositor::start(Options { renderer: Some(renderer_name), env, ..Default::default() });
    let Response::Stats { stats } = c.request(Request::Stats { reset: false }) else { panic!() };
    assert_eq!(stats.renderer, renderer_name, "requested renderer unavailable\n{}", c.log_text());
    (c, usize::from(renderer_name == "gles"))
}

fn start_with_renderer(renderer_name: &str) -> (Compositor, usize) {
    start_with_renderer_env(renderer_name, &[])
}

fn shm_formats_and_release(renderer_name: &str) {
    let (c, current) = start_with_renderer_env(renderer_name, &[("WAYLAND_DEBUG", "server")]);
    let mut a = Client::new(&c, "org.example.probe");
    assert!(a.state.formats.contains(&wl_shm::Format::Abgr8888), "ABGR8888 offered: {:?}", a.state.formats);
    assert!(a.state.formats.contains(&wl_shm::Format::Xbgr8888), "XBGR8888 offered: {:?}", a.state.formats);
    let first = Arc::new(AtomicUsize::new(0));
    let b1 = a.buffer(300, 200, 0xcc6622, Some(first.clone()));
    a.surface.attach(Some(&b1), 0, 0);
    a.surface.damage_buffer(0, 0, 300, 200);
    a.surface.commit();
    c.settle();
    a.roundtrip();
    assert_eq!(first.load(Ordering::SeqCst), current, "the current buffer goes back once it is copied");
    let w = c.window("org.example.probe").unwrap();
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 150, w.geometry.y + 100, rgb(0xcc6622), "the first buffer's pixels shown");

    let second = Arc::new(AtomicUsize::new(0));
    let b2 = a.buffer(300, 200, 0x22aa44, Some(second.clone()));
    a.surface.attach(Some(&b2), 0, 0);
    a.surface.damage_buffer(0, 0, 300, 200);
    a.surface.commit();
    c.settle();
    a.roundtrip();
    assert_eq!(first.load(Ordering::SeqCst), 1, "one release when replaced");
    assert_eq!(second.load(Ordering::SeqCst), current, "the replacement goes back once it is copied");
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 150, w.geometry.y + 100, rgb(0x22aa44), "the replacement buffer's pixels shown");

    a.surface.attach(None, 0, 0);
    a.surface.commit();
    a.roundtrip();
    assert_eq!(first.load(Ordering::SeqCst), 1, "no second release on unmap");
    assert_eq!(second.load(Ordering::SeqCst), 1, "one release when detached");

    // Destroying already-released buffers must not emit a second wire-level
    // `wl_buffer.release` before `wl_display.delete_id`.
    let (b1_id, b2_id) = (b1.id().protocol_id(), b2.id().protocol_id());
    b1.destroy();
    b2.destroy();
    a.roundtrip();
    let wire = std::fs::read_to_string(&c.log).unwrap();
    let wire_releases = |id: u32| {
        let rs = format!("-> wl_buffer@{id}.release()");
        let sys = format!("-> wl_buffer#{id}.release()");
        wire.lines().filter(|l| l.contains(&rs) || l.contains(&sys)).count()
    };
    assert_eq!(wire_releases(b1_id), 1, "no spurious wire release on destroying first buffer");
    assert_eq!(wire_releases(b2_id), 1, "no spurious wire release on destroying second buffer");
}

/// Popups receive exact `wl_surface.enter` / `leave` transitions across:
/// - negative top-left offsets (moving the window's bounding box),
/// - CSD toplevel insets across an output seam (`p != g`),
/// - repositioning within an output (no spurious `leave` + re-`enter`),
/// - desynchronized popup subsurfaces,
/// - `xdg_popup` destruction and `wl_surface` reuse (GTK 4 popover pattern), and
/// - layer-shell menus on an otherwise idle panel.
#[test]
fn a_popup_hears_which_output_it_is_on() {
    let c = Compositor::start(Options { outputs: &["640x480@1", "640x480@1"], ..Default::default() });
    let mut a = Client::new(&c, "org.example.popup");
    let mut outputs: Vec<wl_output::WlOutput> = a
        .globals
        .contents()
        .clone_list()
        .into_iter()
        .filter(|g| g.interface == "wl_output")
        .map(|g| a.globals.registry().bind::<wl_output::WlOutput, _, _>(g.name, g.version.min(4), &a.qh, ()))
        .collect();
    assert_eq!(outputs.len(), 2, "expected two headless outputs");
    a.wait("both outputs' geometry", |p| p.output_x.len() == 2);
    outputs.sort_by_key(|o| a.state.output_x.iter().find(|(k, _)| k == o).unwrap().1);
    let (out1, out2) = (outputs[0].clone(), outputs[1].clone());

    let window = a.surface.clone();
    a.wait("the window's wl_surface.enter", |p| {
        p.output_events.iter().any(|(s, o, e)| s == &window && o == &out1 && *e)
    });

    // Place window on output 1 with room above/left, and give it a 20px left CSD
    // inset (`geometry.loc = (20, 0)`) so `g != p` is exercised across the seam.
    let w = c.window("org.example.popup").unwrap();
    assert!(
        w.geometry.x >= 120 && w.geometry.y >= 80,
        "window geometry {:?} must leave room for (-120,-80)",
        w.geometry
    );
    a.toplevel.0.set_window_geometry(20, 0, 260, 200);
    a.surface.commit();
    a.roundtrip();
    let w = c.window("org.example.popup").unwrap();

    // 1. Negative top-left popup: no enter before buffer attach, then enter(out1) only.
    let surface = a.compositor.create_surface(&a.qh, ());
    let xs = a.wm.get_xdg_surface(&surface, &a.qh, ());
    let pos1 = a.wm.create_positioner(&a.qh, ());
    pos1.set_size(120, 80);
    pos1.set_anchor_rect(0, 0, 1, 1);
    pos1.set_anchor(xdg_positioner::Anchor::TopLeft);
    pos1.set_gravity(xdg_positioner::Gravity::TopLeft);
    let popup = xs.get_popup(Some(&a.toplevel.0), &pos1, &a.qh, ());
    surface.commit();
    a.wait("popup configure", |p| p.configures.contains(&xs));
    a.roundtrip();
    assert!(
        !a.state.output_events.iter().any(|(s, _, _)| s == &surface),
        "bufferless popup must not receive enter before attaching"
    );
    let b = a.buffer(120, 80, 0x22aa44, None);
    surface.attach(Some(&b), 0, 0);
    surface.commit();
    a.wait("popup enters out1", |p| p.output_events.iter().any(|(s, o, e)| s == &surface && o == &out1 && *e));
    assert!(!a.state.output_events.iter().any(|(s, o, e)| s == &surface && o == &out2 && *e));

    // 2. Reposition just inside out2 (`x = 640 + 5`, within the 20px CSD inset of the seam)
    //    using `w.geometry.x` so its rendered surface is wholly on out2 (`[645, 765)`).
    let seam_x = 645 - w.geometry.x;
    let pos2 = a.wm.create_positioner(&a.qh, ());
    pos2.set_size(120, 80);
    pos2.set_anchor_rect(seam_x, 0, 1, 1);
    pos2.set_anchor(xdg_positioner::Anchor::TopLeft);
    pos2.set_gravity(xdg_positioner::Gravity::BottomRight);
    popup.reposition(&pos2, 1);
    a.roundtrip();
    surface.commit();
    a.wait("popup crosses seam onto out2 and leaves out1", |p| {
        p.output_events.iter().any(|(s, o, e)| s == &surface && o == &out2 && *e)
            && p.output_events.iter().any(|(s, o, e)| s == &surface && o == &out1 && !*e)
    });

    // 3. Reposition farther into out2: must stay on out2 with NO spurious leave/re-enter.
    let events_before_shift = a.state.output_events.iter().filter(|(s, _, _)| s == &surface).count();
    let pos3 = a.wm.create_positioner(&a.qh, ());
    pos3.set_size(120, 80);
    pos3.set_anchor_rect(seam_x + 100, 20, 1, 1);
    pos3.set_anchor(xdg_positioner::Anchor::TopLeft);
    pos3.set_gravity(xdg_positioner::Gravity::BottomRight);
    popup.reposition(&pos3, 2);
    a.roundtrip();
    surface.commit();
    a.roundtrip();
    assert_eq!(
        a.state.output_events.iter().filter(|(s, _, _)| s == &surface).count(),
        events_before_shift,
        "repositioning within out2 must not emit spurious leave/enter"
    );

    // 4. Desynchronized popup subsurface maps while popup is idle -> enters out2.
    let subcomp: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let sub_surf = a.compositor.create_surface(&a.qh, ());
    let sub = subcomp.get_subsurface(&sub_surf, &surface, &a.qh, ());
    sub.set_desync();
    let sb = a.buffer(20, 20, 0xeeaa22, None);
    sub_surf.attach(Some(&sb), 0, 0);
    sub_surf.commit();
    a.wait("desync popup subsurface enters out2", |p| {
        p.output_events.iter().any(|(s, o, e)| s == &sub_surf && o == &out2 && *e)
    });
    sub.destroy();
    sub_surf.destroy();

    // 5. Destroy xdg_popup + xdg_surface keeping wl_surface -> leave(out2),
    //    then reuse wl_surface for a new popup -> enter(out2) again!
    let leaves_before = a.state.output_events.iter().filter(|(s, o, e)| s == &surface && o == &out2 && !*e).count();
    let enters_before = a.state.output_events.iter().filter(|(s, o, e)| s == &surface && o == &out2 && *e).count();
    popup.destroy();
    xs.destroy();
    a.wait("destroyed popup sends leave(out2)", |p| {
        p.output_events.iter().filter(|(s, o, e)| s == &surface && o == &out2 && !*e).count() > leaves_before
    });
    surface.attach(None, 0, 0);
    surface.commit();
    let xs2 = a.wm.get_xdg_surface(&surface, &a.qh, ());
    let _popup2 = xs2.get_popup(Some(&a.toplevel.0), &pos3, &a.qh, ());
    surface.commit();
    a.wait("reused popup configure", |p| p.configures.contains(&xs2));
    surface.attach(Some(&b), 0, 0);
    surface.commit();
    a.wait("reused popup receives enter(out2) again", |p| {
        p.output_events.iter().filter(|(s, o, e)| s == &surface && o == &out2 && *e).count() > enters_before
    });

    // 6. Layer-shell popup maps on an otherwise idle panel -> enters immediately.
    let layer_shell: zwlr_layer_shell_v1::ZwlrLayerShellV1 = a.globals.bind(&a.qh, 1..=4, ()).unwrap();
    let panel = a.compositor.create_surface(&a.qh, ());
    let layer = layer_shell.get_layer_surface(
        &panel,
        Some(&out1),
        zwlr_layer_shell_v1::Layer::Top,
        "popup-test".into(),
        &a.qh,
        (),
    );
    layer.set_size(200, 32);
    layer.set_anchor(zwlr_layer_surface_v1::Anchor::Top | zwlr_layer_surface_v1::Anchor::Left);
    panel.commit();
    a.wait("layer configure", |p| p.layer_configures.contains(&layer));
    let pb = a.buffer(200, 32, 0x334455, None);
    panel.attach(Some(&pb), 0, 0);
    panel.commit();
    a.roundtrip();

    let lpop_surf = a.compositor.create_surface(&a.qh, ());
    let lxs = a.wm.get_xdg_surface(&lpop_surf, &a.qh, ());
    let lpos = a.wm.create_positioner(&a.qh, ());
    lpos.set_size(80, 40);
    lpos.set_anchor_rect(10, 32, 1, 1);
    lpos.set_anchor(xdg_positioner::Anchor::TopLeft);
    lpos.set_gravity(xdg_positioner::Gravity::BottomRight);
    let _lpop = lxs.get_popup(None, &lpos, &a.qh, ());
    layer.get_popup(&_lpop);
    lpop_surf.commit();
    a.wait("layer popup configure", |p| p.configures.contains(&lxs));
    let lb = a.buffer(80, 40, 0x44aa88, None);
    lpop_surf.attach(Some(&lb), 0, 0);
    lpop_surf.commit();
    a.wait("layer popup enters out1 while panel stays idle", |p| {
        p.output_events.iter().any(|(s, o, e)| s == &lpop_surf && o == &out1 && *e)
    });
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
    let initial = Arc::new(AtomicUsize::new(0));
    let image = a.buffer(32, 32, 0xcc6622, Some(initial.clone()));
    cursor.attach(Some(&image), 0, 0);
    cursor.commit();
    a.roundtrip();
    assert_eq!(initial.load(Ordering::SeqCst), current, "pre-role cursor buffer goes back once it is copied");

    let first = Arc::new(AtomicUsize::new(0));
    let second = Arc::new(AtomicUsize::new(0));
    let images = [(0xee1111, &first), (0x22aa44, &second)].map(|(color, r)| a.buffer(32, 32, color, Some(r.clone())));
    pointer.set_cursor(serial, Some(&cursor), 0, 0);
    cursor.attach(Some(&images[0]), 0, 0);
    cursor.damage_buffer(0, 0, 32, 32);
    cursor.commit();
    c.settle();
    a.roundtrip();
    let Response::InputState { state } = c.request(Request::InputState) else { panic!() };
    assert!(!state.cursor_hidden && state.cursor_name.is_none(), "the first client cursor is active");
    assert_eq!(initial.load(Ordering::SeqCst), 1, "one release for the image committed before set_cursor");
    assert_eq!(first.load(Ordering::SeqCst), current, "first cursor buffer goes back once it is copied");
    let got = a.capture_pixel_with_cursor(px + 16, py + 16);
    assert!(near(got, rgb(0xee1111)), "the first cursor's pixels shown: got {got:?}, want {:?}", rgb(0xee1111));

    pointer.set_cursor(serial, Some(&cursor), 0, 0);
    cursor.attach(Some(&images[1]), 0, 0);
    cursor.damage_buffer(0, 0, 32, 32);
    cursor.commit();
    c.settle();
    a.roundtrip();
    let Response::InputState { state } = c.request(Request::InputState) else { panic!() };
    assert!(!state.cursor_hidden && state.cursor_name.is_none(), "the replacement client cursor is active");
    assert_eq!(initial.load(Ordering::SeqCst), 1, "no second release for initial cursor buffer");
    assert_eq!(first.load(Ordering::SeqCst), 1, "one release on cursor replacement");
    assert_eq!(second.load(Ordering::SeqCst), current, "active cursor buffer goes back once it is copied");
    let got = a.capture_pixel_with_cursor(px + 16, py + 16);
    assert!(near(got, rgb(0x22aa44)), "the replacement cursor's pixels shown: got {got:?}, want {:?}", rgb(0x22aa44));

    // GTK 3 attaches the same cursor again as the pointer enters, leaves,
    // grabs and ungrabs. Each copied commit is answered; pixman still draws
    // from the buffer, so it answers them together when it is replaced.
    for n in 2..=5 {
        cursor.attach(Some(&images[1]), 0, 0);
        cursor.commit();
        a.roundtrip();
        assert_eq!(second.load(Ordering::SeqCst), current * n, "one release for each repeated attach");
    }
    let repeated = if current == 1 { 5 } else { 1 };

    // Two images in turn, as an animated cursor shows them.
    for n in 1..=3 {
        for b in &images {
            cursor.attach(Some(b), 0, 0);
            cursor.commit();
            a.roundtrip();
        }
        assert_eq!(first.load(Ordering::SeqCst), 1 + n, "one release for each turn of the first image");
        assert_eq!(second.load(Ordering::SeqCst), repeated + n - 1 + current, "and of the second");
    }

    cursor.destroy();
    a.roundtrip();
    assert_eq!(initial.load(Ordering::SeqCst), 1, "no second release for initial cursor buffer");
    assert_eq!(first.load(Ordering::SeqCst), 4, "no second release for replaced cursor buffer");
    assert_eq!(second.load(Ordering::SeqCst), repeated + 3, "one release on cursor destruction");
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
    let initial = Arc::new(AtomicUsize::new(0));
    let b0 = a.buffer(20, 20, 0xcc6622, Some(initial.clone()));
    icon.attach(Some(&b0), 0, 0);
    icon.commit();
    a.roundtrip();
    assert_eq!(initial.load(Ordering::SeqCst), current, "pre-role drag icon buffer goes back once it is copied");

    dev.start_drag(Some(&source), &a.surface, Some(&icon), serial);

    let first = Arc::new(AtomicUsize::new(0));
    let b1 = a.buffer(20, 20, 0xee1111, Some(first.clone()));
    icon.attach(Some(&b1), 0, 0);
    icon.offset(30, 30);
    icon.damage_buffer(0, 0, 20, 20);
    icon.commit();
    c.settle();
    a.roundtrip();
    assert_eq!(initial.load(Ordering::SeqCst), 1, "one release for the pre-role icon buffer");
    assert_eq!(first.load(Ordering::SeqCst), current, "current drag icon buffer goes back once it is copied");
    let img = c.screenshot();
    assert_px(&img, px + 40, py + 40, rgb(0xee1111), "the drag icon's first frame shown");

    let second = Arc::new(AtomicUsize::new(0));
    let b2 = a.buffer(20, 20, 0x22aa44, Some(second.clone()));
    icon.attach(Some(&b2), 0, 0);
    icon.damage_buffer(0, 0, 20, 20);
    icon.commit();
    c.settle();
    a.roundtrip();
    assert_eq!(initial.load(Ordering::SeqCst), 1, "no second release for pre-role icon buffer");
    assert_eq!(first.load(Ordering::SeqCst), 1, "one release on drag icon replacement");
    assert_eq!(second.load(Ordering::SeqCst), current, "replacement drag icon buffer goes back once it is copied");
    let img = c.screenshot();
    assert_px(&img, px + 40, py + 40, rgb(0x22aa44), "the drag icon's replacement frame shown");

    synth(&c, vec![Synthetic::PointerButton { button: "left".into(), pressed: false }]);
    icon.destroy();
    a.roundtrip();
    assert_eq!(initial.load(Ordering::SeqCst), 1, "no second release on drag end for pre-role buffer");
    assert_eq!(first.load(Ordering::SeqCst), 1, "no second release on drag end for replaced buffer");
    assert_eq!(second.load(Ordering::SeqCst), 1, "one release on drag icon destruction");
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
    let first = Arc::new(AtomicUsize::new(0));
    let b1 = a.buffer(60, 40, 0x22aa44, Some(first.clone()));
    child.attach(Some(&b1), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    a.surface.commit();
    c.settle();
    a.roundtrip();
    assert_eq!(first.load(Ordering::SeqCst), current, "sync subsurface buffer goes back once it is copied");
    let w = c.window("org.example.probe").unwrap();
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 50, w.geometry.y + 40, rgb(0x22aa44), "the subsurface's pixels shown");

    let second = Arc::new(AtomicUsize::new(0));
    let b2 = a.buffer(60, 40, 0xaa2244, Some(second.clone()));
    child.attach(Some(&b2), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    a.surface.commit();
    c.settle();
    a.roundtrip();
    assert_eq!(first.load(Ordering::SeqCst), 1, "one release on subsurface replacement");
    assert_eq!(second.load(Ordering::SeqCst), current, "replacement subsurface buffer goes back once it is copied");
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 50, w.geometry.y + 40, rgb(0xaa2244), "the replacement subsurface's pixels shown");

    child.destroy();
    a.roundtrip();
    assert_eq!(first.load(Ordering::SeqCst), 1, "no second release on subsurface destruction");
    assert_eq!(second.load(Ordering::SeqCst), 1, "one release on subsurface destruction");
}

#[test]
fn sync_subsurface_buffer_released_once_gles() {
    sync_subsurface_release("gles");
}

#[test]
fn sync_subsurface_buffer_released_once_pixman() {
    sync_subsurface_release("pixman");
}

/// Destroying a synchronized child can cancel a committed reuse before
/// the parent applies it. The first release covered only the first use.
fn cached_subsurface_reuse_release(uncopied: bool, pending: bool) {
    let (c, _) = start_with_renderer("gles");
    let mut a = Client::new(&c, "org.example.probe");
    let sc: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let baseline = client_shm_pools(&c);
    let mid = a.compositor.create_surface(&a.qh, ());
    let mid_sub = sc.get_subsurface(&mid, &a.surface, &a.qh, ());
    let backing = a.buffer(100, 80, 0x333333, None);
    mid.attach(Some(&backing), 0, 0);
    mid.commit();
    let child = a.compositor.create_surface(&a.qh, ());
    let sub = sc.get_subsurface(&child, &mid, &a.qh, ());
    let releases = Arc::new(AtomicUsize::new(0));
    let b = a.buffer(60, 40, 0x22aa44, Some(releases.clone()));
    child.attach(Some(&b), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases.load(Ordering::SeqCst), 1, "first use uploaded");

    if uncopied {
        // The current reuse is unread while the intermediate parent has
        // no buffer, so Smithay still owes its release on destruction.
        child.attach(Some(&b), 0, 0);
        child.commit();
        mid.attach(None, 0, 0);
        mid.commit();
        a.surface.commit();
        a.roundtrip();
        assert_eq!(releases.load(Ordering::SeqCst), 1, "uncopied current use stays held");
    }

    child.attach(Some(&b), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    a.roundtrip();
    assert_eq!(releases.load(Ordering::SeqCst), 1, "reuse waiting for parent");

    if pending {
        // An uncommitted attach already gets a release from Smithay's
        // surface cleanup. Canceling the queued reuse must not add one.
        child.attach(Some(&b), 0, 0);
    }
    sub.destroy();
    child.destroy();
    mid_sub.destroy();
    mid.destroy();
    a.surface.commit();
    a.roundtrip();
    c.settle();
    a.roundtrip();
    assert_eq!(releases.load(Ordering::SeqCst), 2, "destroying the child returns the cached reuse");
    b.destroy();
    backing.destroy();
    a.roundtrip();
    wait_shm_pools(&c, baseline, "canceled child reuse's pools freed");
}

#[test]
fn cached_reuse_released_on_subsurface_destruction_gles() {
    cached_subsurface_reuse_release(false, false);
    cached_subsurface_reuse_release(false, true);
    cached_subsurface_reuse_release(true, false);
}

/// The same lifetime applies when a timer delays a toplevel commit.
fn timed_reuse_release(pending: bool) {
    use aizome_comp_core::smithay::reexports::rustix::time::{ClockId, clock_gettime};

    let (c, _) = start_with_renderer("gles");
    let mut a = Client::new(&c, "org.example.probe");
    let timing: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let timer = timing.get_timer(&a.surface, &a.qh, ());
    let releases = Arc::new(AtomicUsize::new(0));
    let b = a.buffer(300, 200, 0x22aa44, Some(releases.clone()));
    a.surface.attach(Some(&b), 0, 0);
    a.surface.damage_buffer(0, 0, 300, 200);
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases.load(Ordering::SeqCst), 1, "first use uploaded");

    // Keep the reuse queued even if a busy test host delays the round trip.
    let now = clock_gettime(ClockId::Monotonic);
    let secs = (now.tv_sec + 60) as u64;
    timer.set_timestamp((secs >> 32) as u32, secs as u32, now.tv_nsec as u32);
    a.surface.attach(Some(&b), 0, 0);
    a.surface.damage_buffer(0, 0, 300, 200);
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases.load(Ordering::SeqCst), 1, "reuse waiting for its timestamp");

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
    assert_eq!(releases.load(Ordering::SeqCst), 2, "closing the window returns the timed reuse");
    b.destroy();
    a.roundtrip();
    drop(a);
    c.wait_windows("the client disconnected", |windows| windows.is_empty());
}

#[test]
fn cached_reuse_released_on_toplevel_destruction_gles() {
    timed_reuse_release(false);
    timed_reuse_release(true);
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
    let releases = Arc::new(AtomicUsize::new(0));
    let b = a.buffer(60, 40, 0x22aa44, Some(releases.clone()));
    child.attach(Some(&b), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases.load(Ordering::SeqCst), current, "the first commit's release after upload");

    child.attach(Some(&b), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    a.surface.attach(None, 0, 0);
    a.surface.commit();
    a.roundtrip();
    assert_eq!(releases.load(Ordering::SeqCst), current, "the uncopied reuse remains in use");

    if replace {
        let replacement = a.buffer(60, 40, 0xaa2244, None);
        child.attach(Some(&replacement), 0, 0);
        child.commit();
        a.surface.commit();
        a.roundtrip();
        assert_eq!(releases.load(Ordering::SeqCst), current + 1, "one release on replacement after reuse");
    }
    child.destroy();
    a.roundtrip();
    c.settle();
    a.roundtrip();
    assert_eq!(releases.load(Ordering::SeqCst), current + 1, "one release for the uncopied use");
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

/// A reuse the import skipped, then one it copies: the copy's hold must not
/// swallow Smithay's release of the skipped use. `between` puts another
/// buffer before the skipped reuse, so it starts a new Smithay `Buffer`
/// while the first use's hold is still there. `mid` sits between the
/// toplevel and `child`, so taking its buffer away skips `child` while the
/// toplevel stays mapped.
fn reused_subsurface_buffer_copied_again(renderer_name: &str, between: bool) {
    let (c, current) = start_with_renderer(renderer_name);
    let mut a = Client::new(&c, "org.example.probe");
    let subcompositor: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let mid = a.compositor.create_surface(&a.qh, ());
    let _mid_sub = subcompositor.get_subsurface(&mid, &a.surface, &a.qh, ());
    let child = a.compositor.create_surface(&a.qh, ());
    let _child_sub = subcompositor.get_subsurface(&child, &mid, &a.qh, ());
    let releases = Arc::new(AtomicUsize::new(0));
    let b = a.buffer(60, 40, 0x22aa44, Some(releases.clone()));
    let other = a.buffer(60, 40, 0xaa2244, None);
    // Commits `buffer` on `child`, copied or skipped by `mid`'s buffer,
    // and returns `b`'s releases so far.
    let mut step = |buffer: &wl_buffer::WlBuffer, copied: bool| {
        child.attach(Some(buffer), 0, 0);
        child.damage_buffer(0, 0, 60, 40);
        child.commit();
        if copied {
            let backing = a.buffer(100, 80, 0x333333, None);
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
        releases.load(Ordering::SeqCst)
    };

    let mut before = step(&b, true);
    assert_eq!(before, current, "the first use's release after upload");
    if between {
        before = step(&other, true);
        assert_eq!(before, 1, "one release for the first use after another buffer replaces it");
    }
    assert_eq!(step(&b, false), before, "the skipped reuse stays in use");
    let copied = before + 2 * current;
    assert_eq!(step(&b, true), copied, "the skipped reuse's release and the copy's under GLES");
    let replaced = if current == 1 { copied } else { before + 1 };
    assert_eq!(step(&other, true), replaced, "replacement: nothing owed under GLES, one for the run under pixman");

    child.destroy();
    a.roundtrip();
    c.settle();
    a.roundtrip();
    assert_eq!(releases.load(Ordering::SeqCst), replaced, "no release on destruction after replacement");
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

/// One `wl_shm` buffer attached to more than one surface concurrently
/// (e.g. a shared icon or solid tile across subsurfaces) gets one release
/// for every copied commit under GLES, without dropping releases when
/// surfaces alternate or cross-firing an uncopied surface's owed release
/// onto another surface's copy.
fn shared_buffer_across_surfaces_release(renderer_name: &str) {
    let (c, current) = start_with_renderer_env(renderer_name, &[("WAYLAND_DEBUG", "server")]);
    let mut a = Client::new(&c, "org.example.probe");
    let subcompositor: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();

    // Part A: two independent desync subsurfaces sharing one buffer.
    let s1 = a.compositor.create_surface(&a.qh, ());
    let sub1 = subcompositor.get_subsurface(&s1, &a.surface, &a.qh, ());
    sub1.set_desync();
    let s2 = a.compositor.create_surface(&a.qh, ());
    let sub2 = subcompositor.get_subsurface(&s2, &a.surface, &a.qh, ());
    sub2.set_desync();

    let releases = Arc::new(AtomicUsize::new(0));
    let b = a.buffer(40, 40, 0x22aa44, Some(releases.clone()));
    let other = a.buffer(40, 40, 0xaa2244, None);

    s1.attach(Some(&b), 0, 0);
    s1.damage_buffer(0, 0, 40, 40);
    s1.commit();
    a.roundtrip();
    assert_eq!(releases.load(Ordering::SeqCst), current, "first surface copy release");

    s2.attach(Some(&b), 0, 0);
    s2.damage_buffer(0, 0, 40, 40);
    s2.commit();
    a.roundtrip();
    assert_eq!(releases.load(Ordering::SeqCst), 2 * current, "second surface sharing buffer also gets a release");

    for n in 1..=3 {
        s1.attach(Some(&b), 0, 0);
        s1.commit();
        a.roundtrip();
        assert_eq!(
            releases.load(Ordering::SeqCst),
            (2 + 2 * n - 1) * current,
            "re-committing shared buffer on first surface gets a release"
        );
        s2.attach(Some(&b), 0, 0);
        s2.commit();
        a.roundtrip();
        assert_eq!(
            releases.load(Ordering::SeqCst),
            (2 + 2 * n) * current,
            "re-committing shared buffer on second surface gets a release"
        );
    }

    s2.attach(None, 0, 0);
    s2.commit();
    a.roundtrip();
    let after_s2_detach = if current == 1 { 8 } else { 1 };
    assert_eq!(releases.load(Ordering::SeqCst), after_s2_detach, "detaching second surface while first stays mapped");

    s2.attach(Some(&b), 0, 0);
    s2.commit();
    a.roundtrip();
    let after_s2_reattach = after_s2_detach + current;
    assert_eq!(releases.load(Ordering::SeqCst), after_s2_reattach, "reattaching shared buffer on second surface");

    s1.attach(Some(&other), 0, 0);
    s1.commit();
    a.roundtrip();
    let after_s1_replace = if current == 1 { after_s2_reattach } else { after_s2_reattach + 1 };
    assert_eq!(releases.load(Ordering::SeqCst), after_s1_replace, "replacing shared buffer on first surface");

    s2.destroy();
    a.roundtrip();
    let final_shared = if current == 1 { after_s1_replace } else { after_s1_replace + 1 };
    assert_eq!(releases.load(Ordering::SeqCst), final_shared, "destroying second surface");
    sub2.destroy();
    sub1.destroy();
    s1.destroy();
    a.roundtrip();

    // Part B: two sync subsurfaces sharing a buffer in the same parent commit,
    // plus one skipped under a bufferless parent while the other is copied.
    let mid1 = a.compositor.create_surface(&a.qh, ());
    let _mid1_sub = subcompositor.get_subsurface(&mid1, &a.surface, &a.qh, ());
    let c1 = a.compositor.create_surface(&a.qh, ());
    let _c1_sub = subcompositor.get_subsurface(&c1, &mid1, &a.qh, ());

    let mid2 = a.compositor.create_surface(&a.qh, ());
    let _mid2_sub = subcompositor.get_subsurface(&mid2, &a.surface, &a.qh, ());
    let c2 = a.compositor.create_surface(&a.qh, ());
    let _c2_sub = subcompositor.get_subsurface(&c2, &mid2, &a.qh, ());

    let backing1 = a.buffer(80, 80, 0x333333, None);
    let backing2 = a.buffer(80, 80, 0x444444, None);
    mid1.attach(Some(&backing1), 0, 0);
    mid1.commit();
    mid2.attach(Some(&backing2), 0, 0);
    mid2.commit();

    let sync_releases = Arc::new(AtomicUsize::new(0));
    let b_sync = a.buffer(40, 40, 0x2266cc, Some(sync_releases.clone()));
    c1.attach(Some(&b_sync), 0, 0);
    c1.damage_buffer(0, 0, 40, 40);
    c1.commit();
    c2.attach(Some(&b_sync), 0, 0);
    c2.damage_buffer(0, 0, 40, 40);
    c2.commit();
    a.surface.commit();
    a.roundtrip();
    assert_eq!(sync_releases.load(Ordering::SeqCst), 2 * current, "both sync children copied in one parent commit");

    // Unmap mid1 so c1's reuse is skipped (Smithay owes c1 a release), while c2 replaces b_sync.
    mid1.attach(None, 0, 0);
    mid1.commit();
    c1.attach(Some(&b_sync), 0, 0);
    c1.commit();
    c2.attach(Some(&other), 0, 0);
    c2.commit();
    a.surface.commit();
    a.roundtrip();
    let after_skip = if current == 1 { 2 } else { 1 };
    assert_eq!(sync_releases.load(Ordering::SeqCst), after_skip, "skipped c1 stays in use; c2 replaced");

    // c1 reattaches while still skipped (entering owed); c2 attaches and IS copied.
    // c1's owed release must not fire on c2's copy.
    c1.attach(Some(&b_sync), 0, 0);
    c1.commit();
    c2.attach(Some(&b_sync), 0, 0);
    c2.damage_buffer(0, 0, 40, 40);
    c2.commit();
    a.surface.commit();
    a.roundtrip();
    assert_eq!(
        sync_releases.load(Ordering::SeqCst),
        after_skip + current,
        "only c2's copy is released; c1's owed release stays with Smithay"
    );

    c1.destroy();
    a.roundtrip();
    assert_eq!(
        sync_releases.load(Ordering::SeqCst),
        after_skip + current + 1,
        "destroying skipped c1 sends its single owed release"
    );

    c2.destroy();
    a.roundtrip();
    let final_sync = after_skip + 2;
    assert_eq!(sync_releases.load(Ordering::SeqCst), final_sync, "destroying c2 completes release count");

    // Destroying both shared buffers must emit no extra wire-level release.
    let (b_id, b_sync_id) = (b.id().protocol_id(), b_sync.id().protocol_id());
    b.destroy();
    b_sync.destroy();
    a.roundtrip();
    let wire = std::fs::read_to_string(&c.log).unwrap();
    let wire_releases = |id: u32| {
        let rs = format!("-> wl_buffer@{id}.release()");
        let sys = format!("-> wl_buffer#{id}.release()");
        wire.lines().filter(|l| l.contains(&rs) || l.contains(&sys)).count()
    };
    assert_eq!(wire_releases(b_id), final_shared, "no spurious wire release on destroying shared buffer");
    assert_eq!(wire_releases(b_sync_id), final_sync, "no spurious wire release on destroying shared sync buffer");
}

#[test]
fn shared_buffer_across_surfaces_released_once_per_commit_gles() {
    shared_buffer_across_surfaces_release("gles");
}

#[test]
fn shared_buffer_across_surfaces_released_once_per_commit_pixman() {
    shared_buffer_across_surfaces_release("pixman");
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
    let releases = Arc::new(AtomicUsize::new(0));
    let buffer = a.buffer(4, 4, 0x00aa33, Some(releases.clone()));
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
            expected += n;
            assert_eq!(releases.load(Ordering::SeqCst), expected);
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
    let (c, _) = start_with_renderer(renderer_name);
    let mut a = Client::new(&c, "org.example.probe");
    let subcompositor: wl_subcompositor::WlSubcompositor = a.globals.bind(&a.qh, 1..=1, ()).unwrap();
    let child = a.compositor.create_surface(&a.qh, ());
    let sub = subcompositor.get_subsurface(&child, &a.surface, &a.qh, ());
    let baseline = client_shm_pools(&c);
    for _ in 0..8 {
        let b = a.buffer(60, 40, 0x22aa44, None);
        child.attach(Some(&b), 0, 0);
        child.damage_buffer(0, 0, 60, 40);
        child.commit();
        if destroy_before_parent {
            b.destroy();
        }
        a.surface.commit();
        if !destroy_before_parent {
            b.destroy();
        }
        a.roundtrip();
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

/// A sync subsurface's first frame under a toplevel that has no buffer yet.
/// Nothing draws either, and the import at the parent's commit stops at a
/// surface without a buffer, so nothing has read the child's buffer: it is
/// kept, under GLES too, until a commit replaces it. Released there, a
/// client would draw its next frame into it, and that would show when the
/// toplevel maps instead of the frame it committed.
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
    let releases = Arc::new(AtomicUsize::new(0));
    let b = a.buffer(60, 40, 0x22aa44, Some(releases.clone()));
    child.attach(Some(&b), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    root.commit();
    a.roundtrip();
    c.settle();
    a.roundtrip();
    assert_eq!(releases.load(Ordering::SeqCst), 0, "a buffer nothing has read yet is kept");

    // The toplevel maps: the child's frame shows as it was committed.
    let rb = a.buffer(300, 200, 0x2266cc, None);
    root.attach(Some(&rb), 0, 0);
    root.commit();
    a.roundtrip();
    let w = c.wait_window("org.example.late");
    c.settle();
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 50, w.geometry.y + 40, rgb(0x22aa44), "the subsurface's pixels shown");
    a.roundtrip();
    assert_eq!(releases.load(Ordering::SeqCst), 0, "kept until a commit replaces it");

    // Replaced: smithay's release, the only one.
    let second = Arc::new(AtomicUsize::new(0));
    let b2 = a.buffer(60, 40, 0xaa2244, Some(second.clone()));
    child.attach(Some(&b2), 0, 0);
    child.damage_buffer(0, 0, 60, 40);
    child.commit();
    root.commit();
    a.wait("the replaced buffer released", |_| releases.load(Ordering::SeqCst) > 0);
    c.settle();
    a.roundtrip();
    assert_eq!(releases.load(Ordering::SeqCst), 1, "one release for one commit");
    assert_eq!(second.load(Ordering::SeqCst), current, "the replacement, copied, goes back at once");

    child.destroy();
    a.roundtrip();
    assert_eq!(releases.load(Ordering::SeqCst), 1, "no second release on destruction");
    assert_eq!(second.load(Ordering::SeqCst), 1, "one release on destruction");
}

#[test]
fn unread_subsurface_buffer_kept_gles() {
    unread_subsurface_buffer_kept("gles");
}

#[test]
fn unread_subsurface_buffer_kept_pixman() {
    unread_subsurface_buffer_kept("pixman");
}

#[test]
fn drag_and_drop_with_an_icon_and_actions() {
    let c = Compositor::start(Options::default());
    let mut a = Client::new(&c, "org.example.source");
    let mut b = Client::new(&c, "org.example.target");
    let ida = c.window("org.example.source").unwrap().id;
    let idb = c.window("org.example.target").unwrap().id;
    c.ok(Request::Move { id: Some(ida), x: 100, y: 200 });
    c.ok(Request::Move { id: Some(idb), x: 700, y: 200 });
    c.settle();
    let ddm_a: wl_data_device_manager::WlDataDeviceManager = a.globals.bind(&a.qh, 3..=3, ()).unwrap();
    let ddm_b: wl_data_device_manager::WlDataDeviceManager = b.globals.bind(&b.qh, 3..=3, ()).unwrap();
    let dev_a = ddm_a.get_data_device(&a.seat, &a.qh, ());
    let _dev_b = ddm_b.get_data_device(&b.seat, &b.qh, ());
    a.roundtrip();
    b.roundtrip();

    // Press on the source window.
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: 250.0, y: 300.0 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
        ],
    );
    a.wait("the press", |s| s.button_serial.is_some());
    let serial = a.state.button_serial.unwrap();
    let source = ddm_a.create_data_source(&a.qh, ());
    source.offer("text/plain;charset=utf-8".into());
    source.set_actions(DndAction::Copy | DndAction::Move);
    let icon = a.compositor.create_surface(&a.qh, ());
    dev_a.start_drag(Some(&source), &a.surface, Some(&icon), serial);
    // The icon: 20×20 red, 10 right and 12 below the pointer.
    let ib = a.buffer(20, 20, 0xee1111, None);
    icon.attach(Some(&ib), 0, 0);
    icon.offset(10, 12);
    icon.commit();
    a.roundtrip();

    // Over the target.
    synth(&c, vec![Synthetic::PointerMotion { x: 800.0, y: 300.0 }]);
    b.wait("the drag entering", |s| s.entered.is_some() && s.offer.is_some());
    assert!(b.state.offer_mimes.iter().any(|m| m == "text/plain;charset=utf-8"), "{:?}", b.state.offer_mimes);
    let offer = b.state.offer.clone().unwrap();
    offer.accept(b.state.entered.unwrap(), Some("text/plain;charset=utf-8".into()));
    offer.set_actions(DndAction::Copy | DndAction::Move, DndAction::Move);
    b.roundtrip();
    // (smithay doesn't pass wl_data_source.target on; the action it does.)
    a.wait("the target's choice of action", |s| s.chosen_action == Some(DndAction::Move));
    b.wait("the action offered", |s| s.source_actions.is_some());
    c.settle();
    let img = c.screenshot();
    keep(&img, "protocols-drag-icon");
    assert_px(&img, 820, 322, rgb(0xee1111), "the drag icon at its offset from the pointer");

    // Drop: the target reads the data and finishes.
    synth(&c, vec![Synthetic::PointerButton { button: "left".into(), pressed: false }]);
    b.wait("the drop", |s| s.dropped);
    let mut fds = [0; 2];
    // Safety: a pipe of two fresh fds.
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    // Safety: both fds are ours.
    let (read_end, write_end) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    offer.receive("text/plain;charset=utf-8".into(), write_end.as_fd());
    drop(write_end);
    b.roundtrip();
    a.wait("the send", |s| !s.send_requests.is_empty());
    let (mime, fd) = a.state.send_requests.remove(0);
    assert_eq!(mime, "text/plain;charset=utf-8");
    std::fs::File::from(fd).write_all(b"hello").unwrap();
    let mut got = String::new();
    std::fs::File::from(read_end).read_to_string(&mut got).unwrap();
    assert_eq!(got, "hello");
    offer.finish();
    b.roundtrip();
    a.wait("drop performed and finished", |s| s.drop_performed && s.finished);
    let _ = a.conn.flush();
}

fn sync_batch(start_id: u32, count: u32) -> Vec<u8> {
    let mut req = Vec::with_capacity(count as usize * 12);
    for i in 0..count {
        let new_id = start_id + i;
        req.extend_from_slice(&1u32.to_ne_bytes());
        req.extend_from_slice(&(12u32 << 16).to_ne_bytes());
        req.extend_from_slice(&new_id.to_ne_bytes());
    }
    req
}

#[test]
fn stalled_client_survives_queued_events() {
    use aizome_comp_core::smithay::reexports::rustix::{io::ioctl_fionread, net::sockopt::set_socket_send_buffer_size};

    let c = Compositor::start(Options::default());
    let mut stream = UnixStream::connect(c.dir.join(&c.socket)).expect("connect to wayland socket");
    stream.set_write_timeout(Some(Duration::from_secs(10))).unwrap();

    // Bound the client's send buffer so write_all() cannot return until the
    // compositor has read almost all requests and queued replies in userspace
    // while this client has read nothing.
    set_socket_send_buffer_size(&stream, 16 * 1024).unwrap();

    // Run five back-to-back stalled bursts (each queuing >= 512 KiB of unread
    // replies in compositor userspace after a full compositor dispatch+flush,
    // within the 1 MiB per-client cap) and drain each with no client requests
    // or IPC wakes. Without the compositor's flush-retry timer, at most one
    // burst can ride on recovery's 300 ms prewarm timer and the remaining four
    // must wait on session.rs's 1 s timer (> 3 s total); with the 16 ms retry
    // timer all five drain well under 2 s (~200-350 ms).
    const BATCH: u32 = 1024;
    const ROUNDS: u32 = 5;
    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut next_id = 2u32;
    let mut total_read = Duration::ZERO;
    for round in 0..ROUNDS {
        let start_id = next_id;
        let mut count = 0u32;
        loop {
            let req = sync_batch(start_id + count, BATCH);
            stream.write_all(&req).expect("stalled client should not be disconnected while writing");
            count += BATCH;
            // Sync with the compositor so it dispatches and flushes into the
            // kernel before sampling FIONREAD; any remaining deficit is truly
            // backed up in compositor userspace after hitting `WouldBlock`.
            let _ = c.request(Request::Version);
            let readable = ioctl_fionread(&stream).unwrap();
            if u64::from(count) * 24 - readable >= 512 * 1024 {
                break;
            }
        }
        next_id += count;
        // Let the IPC client's close settle while this Wayland client is still
        // unread, so the IPC EOF itself cannot wake the compositor once reading
        // starts.
        std::thread::sleep(Duration::from_millis(25));

        let mut replies = vec![0u8; count as usize * 24];
        let read_start = Instant::now();
        stream.read_exact(&mut replies).expect("stalled client should receive all queued replies promptly without EOF");
        total_read += read_start.elapsed();

        let last_id = start_id + count - 1;
        let mut saw_last_done = false;
        for chunk in replies.as_chunks::<12>().0 {
            let obj = u32::from_ne_bytes(chunk[0..4].try_into().unwrap());
            let op = u32::from_ne_bytes(chunk[4..8].try_into().unwrap()) & 0xffff;
            if obj == last_id && op == 0 {
                saw_last_done = true;
            }
        }
        assert!(saw_last_done, "missing wl_callback.done for final sync id {last_id} in round {round}");
    }
    assert!(
        total_read < Duration::from_millis(2000),
        "draining {ROUNDS} backed-up bursts took {total_read:?} (expected flush retry, not 1 s timer)"
    );

    // Once caught up, closing cleanly must not log a backed-up disconnect.
    drop(stream);
    let _ = c.request(Request::Version);
    let _ = c.request(Request::Version);
    assert!(
        !c.log_text().contains("while outgoing Wayland buffer was backed up"),
        "clean disconnect after catching up should not warn:\n{}",
        c.log_text()
    );
}

#[test]
fn backed_up_client_overflow_logs_warning() {
    use aizome_comp_core::smithay::reexports::rustix::{io::ioctl_fionread, net::sockopt::set_socket_send_buffer_size};

    let c = Compositor::start(Options::default());
    let mut stream = UnixStream::connect(c.dir.join(&c.socket)).expect("connect to wayland socket");
    stream.set_write_timeout(Some(Duration::from_secs(10))).unwrap();
    set_socket_send_buffer_size(&stream, 16 * 1024).unwrap();

    // First queue >= 512 KiB in compositor userspace (verified via FIONREAD,
    // independent of server SO_SNDBUF) and complete one compositor iteration so
    // `flush_clients` observes `WouldBlock` and marks the client backed up.
    const BATCH: u32 = 1024;
    let mut next_id = 2u32;
    let mut queued = 0u32;
    loop {
        stream.write_all(&sync_batch(next_id, BATCH)).expect("first batch should fit in 1 MiB cap");
        next_id += BATCH;
        queued += BATCH;
        let _ = c.request(Request::Version);
        let readable = ioctl_fionread(&stream).unwrap();
        if u64::from(queued) * 24 - readable >= 512 * 1024 {
            break;
        }
    }

    // Keep writing batches until the 1 MiB per-client userspace cap overflows
    // and the compositor disconnects the client (independent of server SO_SNDBUF).
    let mut disconnected = false;
    for _ in 0..256 {
        match stream.write_all(&sync_batch(next_id, BATCH)) {
            Ok(()) => next_id += BATCH,
            Err(err) if matches!(err.kind(), ErrorKind::BrokenPipe | ErrorKind::ConnectionReset) => {
                disconnected = true;
                break;
            }
            Err(err) => panic!("expected disconnect error, got {err:?}"),
        }
    }
    assert!(disconnected, "overflow should disconnect backed-up client");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !c.log_text().contains("client disconnected while outgoing Wayland buffer was backed up") {
        assert!(Instant::now() < deadline, "missing backed-up disconnect warning in log:\n{}", c.log_text());
        let _ = c.request(Request::Version);
        std::thread::sleep(Duration::from_millis(20));
    }
    // Overflowing on wl_callback.done (a destructor event) triggers kill() twice
    // in wayland-backend's pure-Rust server; verify we log at most once.
    let _ = c.request(Request::Version);
    let log = c.log_text();
    let count = log.matches("client disconnected while outgoing Wayland buffer was backed up").count();
    assert_eq!(count, 1, "expected exactly one backed-up disconnect warning, got {count}:\n{log}");
}

// ---- dispatch ---------------------------------------------------------------

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Probe {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

macro_rules! ignore {
    ($($t:ty),*) => {$(
        impl Dispatch<$t, ()> for Probe {
            fn event(_: &mut Self, _: &$t, _: <$t as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore!(
    wl_compositor::WlCompositor,
    wl_shm_pool::WlShmPool,
    wl_seat::WlSeat,
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
    xdg_toplevel::XdgToplevel,
    xdg_popup::XdgPopup,
    xdg_positioner::XdgPositioner,
    zwlr_layer_shell_v1::ZwlrLayerShellV1,
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
    wl_data_device_manager::WlDataDeviceManager,
    wp_commit_timing_manager_v1::WpCommitTimingManagerV1,
    wp_commit_timer_v1::WpCommitTimerV1,
    wayland_client::protocol::wl_callback::WlCallback
);

impl Dispatch<wl_output::WlOutput, ()> for Probe {
    fn event(
        p: &mut Self,
        output: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Geometry { x, .. } = event {
            p.output_x.retain(|(o, _)| o != output);
            p.output_x.push((output.clone(), x));
        }
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for Probe {
    fn event(
        p: &mut Self,
        layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, .. } = event {
            layer.ack_configure(serial);
            p.layer_configures.push(layer.clone());
        }
    }
}

impl Dispatch<zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1, ()> for Probe {
    fn event(
        p: &mut Self,
        _: &zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer { format: WEnum::Value(f), width, height, stride } => {
                p.copy_shm = Some((f, width, height, stride));
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => p.copy_buffer_done = true,
            zwlr_screencopy_frame_v1::Event::Ready { .. } => p.copy_ready = true,
            zwlr_screencopy_frame_v1::Event::Failed => p.copy_failed = true,
            _ => {}
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for Probe {
    fn event(
        p: &mut Self,
        surface: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_surface::Event::Enter { output } => p.output_events.push((surface.clone(), output, true)),
            wl_surface::Event::Leave { output } => p.output_events.push((surface.clone(), output, false)),
            _ => {}
        }
    }
}

impl Dispatch<wl_shm::WlShm, ()> for Probe {
    fn event(p: &mut Self, _: &wl_shm::WlShm, event: wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_shm::Event::Format { format: WEnum::Value(f) } = event {
            p.formats.push(f);
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, Arc<AtomicUsize>> for Probe {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        releases: &Arc<AtomicUsize>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            releases.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Probe {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Probe {
    fn event(
        p: &mut Self,
        xs: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xs.ack_configure(serial);
            p.configured = true;
            p.configures.push(xs.clone());
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Probe {
    fn event(
        p: &mut Self,
        pointer: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter { serial, .. } => p.pointer_enter = Some((pointer.clone(), serial)),
            wl_pointer::Event::Leave { .. } => p.pointer_enter = None,
            wl_pointer::Event::Button { serial, state: WEnum::Value(wl_pointer::ButtonState::Pressed), .. } => {
                p.button_serial = Some(serial);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for Probe {
    fn event(
        p: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { id } => {
                p.offer_mimes.clear();
                p.offer = Some(id);
            }
            wl_data_device::Event::Enter { serial, id, .. } => {
                p.entered = Some(serial);
                if id.is_some() {
                    p.offer = id;
                }
            }
            wl_data_device::Event::Drop => p.dropped = true,
            _ => {}
        }
    }

    wayland_client::event_created_child!(Probe, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for Probe {
    fn event(
        p: &mut Self,
        _: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_offer::Event::Offer { mime_type } => p.offer_mimes.push(mime_type),
            wl_data_offer::Event::SourceActions { source_actions: WEnum::Value(a) } => p.source_actions = Some(a),
            _ => {}
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for Probe {
    fn event(
        p: &mut Self,
        _: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Target { mime_type } => p.target_mime = Some(mime_type),
            wl_data_source::Event::Action { dnd_action: WEnum::Value(a) } => p.chosen_action = Some(a),
            wl_data_source::Event::Send { mime_type, fd } => p.send_requests.push((mime_type, fd)),
            wl_data_source::Event::DndDropPerformed => p.drop_performed = true,
            wl_data_source::Event::DndFinished => p.finished = true,
            _ => {}
        }
    }
}

// ---- wlr-gamma-control --------------------------------------------------------

use wayland_protocols_wlr::gamma_control::v1::client::{zwlr_gamma_control_manager_v1, zwlr_gamma_control_v1};

#[derive(Default)]
struct Gamma {
    size: Option<u32>,
    failed: bool,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Gamma {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, ()> for Gamma {
    fn event(
        _: &mut Self,
        _: &wl_output::WlOutput,
        _: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1, ()> for Gamma {
    fn event(
        _: &mut Self,
        _: &zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1,
        _: zwlr_gamma_control_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_gamma_control_v1::ZwlrGammaControlV1, ()> for Gamma {
    fn event(
        g: &mut Self,
        _: &zwlr_gamma_control_v1::ZwlrGammaControlV1,
        event: zwlr_gamma_control_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_gamma_control_v1::Event::GammaSize { size } => g.size = Some(size),
            zwlr_gamma_control_v1::Event::Failed => g.failed = true,
            _ => {}
        }
    }
}

#[test]
fn gamma_control_is_offered_and_refused_where_there_is_no_gamma() {
    let c = Compositor::start(Options::default());
    let conn = Connection::from_socket(UnixStream::connect(c.dir.join(&c.socket)).unwrap()).unwrap();
    let (globals, mut queue) = registry_queue_init::<Gamma>(&conn).unwrap();
    let qh = queue.handle();
    let manager: zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1 =
        globals.bind(&qh, 1..=1, ()).expect("the gamma control global");
    let output: wl_output::WlOutput = globals.bind(&qh, 1..=4, ()).unwrap();
    let _control = manager.get_gamma_control(&output, &qh, ());
    let mut g = Gamma::default();
    queue.roundtrip(&mut g).unwrap();
    // Headless outputs have no CRTC to take ramps.
    assert!(g.failed && g.size.is_none());
}

// ---- formats, first frame and damaged frames ----------------------------------

/// Frames in a sequence of formats: the first fills the window, each later
/// one damages only a patch; the screenshot must show each in its colours.
fn frames_keep_their_colours(renderer_name: &str) {
    use wl_shm::Format::{Abgr8888, Argb8888, Xbgr8888, Xrgb8888};
    let (c, _) = start_with_renderer(renderer_name);
    let mut a = Client::new(&c, "org.example.formats");
    let w = c.window("org.example.formats").unwrap();
    let (x0, y0) = (w.geometry.x, w.geometry.y);
    // (format, colour, patch: x, y, width, height)
    type Patch = Option<(i32, i32, i32, i32)>;
    let steps: [(wl_shm::Format, u32, Patch); 6] = [
        (Xbgr8888, 0xd02010, None),
        (Xbgr8888, 0x1040e0, Some((20, 20, 60, 40))),
        (Abgr8888, 0x20b040, Some((100, 20, 60, 40))),
        (Argb8888, 0xe0a020, Some((180, 20, 60, 40))),
        (Abgr8888, 0x9030c0, Some((20, 100, 60, 40))),
        (Xrgb8888, 0x30c0c0, Some((100, 100, 60, 40))),
    ];
    let mut drawn: Vec<(u32, Patch)> = Vec::new();
    for (format, color, patch) in steps {
        // Every buffer holds the whole picture so far (as a client's would).
        let b = {
            // Draw the history into one buffer of this format.
            let (w, h) = (300, 200);
            let mut file = memfd(c"aizome-formats");
            let mut layers = drawn.clone();
            layers.push((color, patch));
            let mut data = Vec::with_capacity((w * h * 4) as usize);
            for y in 0..h {
                for x in 0..w {
                    let mut c = 0x808080;
                    for (lc, lp) in &layers {
                        if lp.is_none_or(|(px, py, pw, ph)| x >= px && x < px + pw && y >= py && y < py + ph) {
                            c = *lc;
                        }
                    }
                    let (r, g, b) = ((c >> 16) as u8, (c >> 8) as u8, c as u8);
                    data.extend_from_slice(&match format {
                        Abgr8888 | Xbgr8888 => [r, g, b, 0xff],
                        _ => [b, g, r, 0xff],
                    });
                }
            }
            file.write_all(&data).unwrap();
            let pool = a.shm.create_pool(file.as_fd(), w * h * 4, &a.qh, ());
            let buf = pool.create_buffer(0, w, h, w * 4, format, &a.qh, Arc::default());
            pool.destroy();
            buf
        };
        a.surface.attach(Some(&b), 0, 0);
        match patch {
            Some((x, y, w, h)) => a.surface.damage_buffer(x, y, w, h),
            None => a.surface.damage_buffer(0, 0, 300, 200),
        }
        a.surface.commit();
        a.roundtrip();
        c.settle();
        drawn.push((color, patch));
        let img = c.screenshot();
        for (color, patch) in &drawn {
            let (px, py) = match patch {
                Some((x, y, w, h)) => (x + w / 2, y + h / 2),
                None => (270, 180),
            };
            assert_px(
                &img,
                x0 + px,
                y0 + py,
                rgb(*color),
                &format!("{color:06x} after a {format:?} frame ({renderer_name})"),
            );
        }
    }
}

#[test]
fn every_shm_format_keeps_its_colours_gles() {
    frames_keep_their_colours("gles");
}

#[test]
fn every_shm_format_keeps_its_colours_pixman() {
    frames_keep_their_colours("pixman");
}

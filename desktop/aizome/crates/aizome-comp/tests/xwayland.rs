//! End-to-end headless XWayland, X11WM, XDND, INCR clipboard, and crash
//! recovery integration tests against a real `aizome` compositor + real
//! `Xwayland` binary.

mod common;

use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aizome_ipc::{DeskSel, Request, Synthetic};
use common::{Compositor, LockClient, Options, Spec, assert_px, centre, dispatch_round, rgb};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source, wl_pointer,
    wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use x11rb::connection::Connection as XConnection;
use x11rb::protocol::Event as XEvent;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _,
    CreateGCAux, CreateWindowAux, EventMask, PropMode, Property, Rectangle as XRect, SelectionNotifyEvent,
    Window as XWindow, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

fn xwayland_opts(extra: &[&str]) -> Options<'static> {
    let mut args = vec!["--with-xwayland"];
    for a in extra {
        // Only static slices used here.
        match *a {
            "--eager-xwayland" => args.push("--eager-xwayland"),
            _ => {}
        }
    }
    let leaked: &'static [&'static str] = Box::leak(args.into_boxed_slice());
    Options { outputs: &["1280x800@1"], renderer: Some("pixman"), args: leaked, ..Default::default() }
}

/// Strips ANSI SGR escape sequences (`\x1b[...m`) from tracing log output.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for ch in chars.by_ref() {
                if ch.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Parses `display=:N` (or `display=":N"`) from `aizome`'s startup log.
fn wait_display(c: &Compositor) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let log = strip_ansi(&c.log_text());
        for line in log.lines() {
            if let Some(idx) = line.find("display=") {
                let rest = line[idx + "display=".len()..].trim_start_matches('"');
                if rest.starts_with(':') {
                    let end = rest.find(|ch: char| ch == '"' || ch.is_whitespace()).unwrap_or(rest.len());
                    return rest[..end].to_string();
                }
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    panic!("DISPLAY not found in aizome log:\n{}", c.log_text());
}

/// Finds direct child PIDs of `parent_pid` whose `/proc/<pid>/comm` is `Xwayland`.
fn find_xwayland_children(parent_pid: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else { return out };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else { continue };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
        let Some(rparen) = stat.rfind(')') else { continue };
        let after = stat[rparen + 1..].trim();
        let mut fields = after.split_whitespace();
        let _state = fields.next();
        let ppid: u32 = fields.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        if ppid == parent_pid {
            let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
            if comm.trim() == "Xwayland" {
                out.push(pid);
            }
        }
    }
    out
}

fn connect_x11(display: &str) -> (RustConnection, usize) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match RustConnection::connect(Some(display)) {
            Ok(pair) => return pair,
            Err(e) if Instant::now() < deadline => {
                let _ = e;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => panic!("failed to connect to X11 {display}: {e}"),
        }
    }
}

fn intern(conn: &RustConnection, name: &str) -> Atom {
    conn.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom
}

fn create_solid_x11_window(
    conn: &RustConnection,
    screen_num: usize,
    w: u16,
    h: u16,
    bg_pixel: u32,
    wm_class: &str,
    title: &str,
) -> XWindow {
    let screen = &conn.setup().roots[screen_num];
    let win = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        win,
        screen.root,
        0,
        0,
        w,
        h,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .background_pixel(bg_pixel)
            .event_mask(
                EventMask::EXPOSURE
                    | EventMask::STRUCTURE_NOTIFY
                    | EventMask::BUTTON_PRESS
                    | EventMask::BUTTON_RELEASE
                    | EventMask::POINTER_MOTION
                    | EventMask::PROPERTY_CHANGE,
            ),
    )
    .unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, wm_class.as_bytes()).unwrap();
    let net_wm_name = intern(conn, "_NET_WM_NAME");
    let utf8 = intern(conn, "UTF8_STRING");
    conn.change_property8(PropMode::REPLACE, win, net_wm_name, utf8, title.as_bytes()).unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, title.as_bytes()).unwrap();
    let net_wm_pid = intern(conn, "_NET_WM_PID");
    conn.change_property32(PropMode::REPLACE, win, net_wm_pid, AtomEnum::CARDINAL, &[std::process::id()]).unwrap();
    let wm_protocols = intern(conn, "WM_PROTOCOLS");
    let wm_delete = intern(conn, "WM_DELETE_WINDOW");
    conn.change_property32(PropMode::REPLACE, win, wm_protocols, AtomEnum::ATOM, &[wm_delete]).unwrap();
    conn.map_window(win).unwrap();
    // Paint explicitly so Xwayland commits a buffer immediately.
    let gc = conn.generate_id().unwrap();
    conn.create_gc(gc, win, &CreateGCAux::new().foreground(bg_pixel)).unwrap();
    conn.poly_fill_rectangle(win, gc, &[XRect { x: 0, y: 0, width: w, height: h }]).unwrap();
    conn.free_gc(gc).unwrap();
    conn.flush().unwrap();
    win
}

fn synth(c: &Compositor, events: Vec<Synthetic>) {
    c.ok(Request::Synthesize { events });
}

// ---- Minimal Wayland DnD & Clipboard client --------------------------------

#[derive(Default)]
struct WlProbe {
    configured: bool,
    pointer_serial: Option<u32>,
    button_serial: Option<u32>,
    button_releases: usize,
    pointer_entered: bool,
    // Selection / clipboard
    selection_offer: Option<wl_data_offer::WlDataOffer>,
    selection_mimes: Vec<String>,
    // DnD target
    dnd_offer: Option<wl_data_offer::WlDataOffer>,
    dnd_mimes: Vec<String>,
    dnd_entered: bool,
    dnd_left: bool,
    dnd_dropped: bool,
    auto_accept_mime: Option<String>,
    auto_finish_on_drop: bool,
    received_bytes: Arc<Mutex<Option<Vec<u8>>>>,
    // DnD / clipboard source
    target_history: Vec<Option<String>>,
    chosen_action: Option<wl_data_device_manager::DndAction>,
    send_requests: Vec<(String, std::os::fd::OwnedFd)>,
    drop_performed: bool,
    finished: bool,
    cancelled: bool,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for WlProbe {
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
impl Dispatch<wl_compositor::WlCompositor, ()> for WlProbe {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: wl_compositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_surface::WlSurface, ()> for WlProbe {
    fn event(
        _: &mut Self,
        _: &wl_surface::WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_shm::WlShm, ()> for WlProbe {
    fn event(_: &mut Self, _: &wl_shm::WlShm, _: wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_shm_pool::WlShmPool, ()> for WlProbe {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_buffer::WlBuffer, ()> for WlProbe {
    fn event(_: &mut Self, _: &wl_buffer::WlBuffer, _: wl_buffer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for WlProbe {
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
impl Dispatch<xdg_surface::XdgSurface, ()> for WlProbe {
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
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for WlProbe {
    fn event(
        _: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        _: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_seat::WlSeat, ()> for WlProbe {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_pointer::WlPointer, ()> for WlProbe {
    fn event(
        p: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter { serial, .. } => {
                p.pointer_entered = true;
                p.pointer_serial = Some(serial);
            }
            wl_pointer::Event::Button { serial, state: WEnum::Value(wl_pointer::ButtonState::Pressed), .. } => {
                p.pointer_serial = Some(serial);
                p.button_serial = Some(serial);
            }
            wl_pointer::Event::Button { state: WEnum::Value(wl_pointer::ButtonState::Released), .. } => {
                p.button_releases += 1;
            }
            _ => {}
        }
    }
}
impl Dispatch<wl_data_device_manager::WlDataDeviceManager, ()> for WlProbe {
    fn event(
        _: &mut Self,
        _: &wl_data_device_manager::WlDataDeviceManager,
        _: wl_data_device_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_data_device::WlDataDevice, ()> for WlProbe {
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
                p.dnd_mimes.clear();
                p.selection_mimes.clear();
                p.dnd_offer = Some(id.clone());
                p.selection_offer = Some(id);
            }
            wl_data_device::Event::Selection { id } => {
                p.selection_offer = id;
            }
            wl_data_device::Event::Enter { serial, id, .. } => {
                p.dnd_entered = true;
                if let Some(offer) = id {
                    if let Some(mime) = p.auto_accept_mime.clone() {
                        offer.accept(serial, Some(mime));
                        offer.set_actions(
                            wl_data_device_manager::DndAction::Copy,
                            wl_data_device_manager::DndAction::Copy,
                        );
                    }
                    p.dnd_offer = Some(offer);
                }
            }
            wl_data_device::Event::Leave => {
                p.dnd_left = true;
            }
            wl_data_device::Event::Drop => {
                p.dnd_dropped = true;
                if let (Some(offer), Some(mime)) = (p.dnd_offer.as_ref(), p.auto_accept_mime.clone()) {
                    let (mut r, w) = os_pipe_pair();
                    offer.receive(mime, w.as_fd());
                    drop(w);
                    if p.auto_finish_on_drop {
                        offer.finish();
                    }
                    let slot = p.received_bytes.clone();
                    std::thread::spawn(move || {
                        let mut buf = Vec::new();
                        let _ = r.read_to_end(&mut buf);
                        *slot.lock().unwrap() = Some(buf);
                    });
                }
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(WlProbe, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}
impl Dispatch<wl_data_offer::WlDataOffer, ()> for WlProbe {
    fn event(
        p: &mut Self,
        _: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            p.dnd_mimes.push(mime_type.clone());
            p.selection_mimes.push(mime_type);
        }
    }
}
impl Dispatch<wl_data_source::WlDataSource, ()> for WlProbe {
    fn event(
        p: &mut Self,
        _: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Target { mime_type } => p.target_history.push(mime_type),
            wl_data_source::Event::Action { dnd_action: WEnum::Value(a) } => p.chosen_action = Some(a),
            wl_data_source::Event::Send { mime_type, fd } => p.send_requests.push((mime_type, fd)),
            wl_data_source::Event::DndDropPerformed => p.drop_performed = true,
            wl_data_source::Event::DndFinished => p.finished = true,
            wl_data_source::Event::Cancelled => p.cancelled = true,
            _ => {}
        }
    }
}

fn os_pipe_pair() -> (std::fs::File, std::fs::File) {
    use std::os::fd::FromRawFd;
    let mut fds = [0i32; 2];
    assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
    unsafe { (std::fs::File::from_raw_fd(fds[0]), std::fs::File::from_raw_fd(fds[1])) }
}

struct WlClient {
    conn: Connection,
    queue: EventQueue<WlProbe>,
    qh: QueueHandle<WlProbe>,
    ddm: wl_data_device_manager::WlDataDeviceManager,
    dd: wl_data_device::WlDataDevice,
    surface: wl_surface::WlSurface,
    _xs: xdg_surface::XdgSurface,
    _tl: xdg_toplevel::XdgToplevel,
    _buf: wl_buffer::WlBuffer,
    _pointer: wl_pointer::WlPointer,
    state: WlProbe,
}

impl WlClient {
    fn new(c: &Compositor, app_id: &str, color: u32, size: (i32, i32)) -> Self {
        let conn = Connection::from_socket(UnixStream::connect(c.dir.join(&c.socket)).unwrap()).unwrap();
        let (globals, mut queue) = registry_queue_init::<WlProbe>(&conn).unwrap();
        let qh = queue.handle();
        let comp: wl_compositor::WlCompositor = globals.bind(&qh, 1..=6, ()).unwrap();
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).unwrap();
        let wm: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=6, ()).unwrap();
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=9, ()).unwrap();
        let ddm: wl_data_device_manager::WlDataDeviceManager = globals.bind(&qh, 3..=3, ()).unwrap();
        let dd = ddm.get_data_device(&seat, &qh, ());
        let pointer = seat.get_pointer(&qh, ());

        let surface = comp.create_surface(&qh, ());
        let xs = wm.get_xdg_surface(&surface, &qh, ());
        let tl = xs.get_toplevel(&qh, ());
        tl.set_app_id(app_id.into());
        tl.set_title(app_id.into());
        surface.commit();

        let mut state = WlProbe::default();
        while !state.configured {
            assert!(dispatch_round(&conn, &mut queue, &mut state));
        }
        let buf = common::solid_buffer(&shm, size, color, &qh);
        surface.attach(Some(&buf), 0, 0);
        surface.damage_buffer(0, 0, size.0, size.1);
        surface.commit();
        queue.roundtrip(&mut state).unwrap();
        c.wait_window(app_id);

        Self { conn, queue, qh, ddm, dd, surface, _xs: xs, _tl: tl, _buf: buf, _pointer: pointer, state }
    }

    fn pump(&mut self) {
        let _ = dispatch_round(&self.conn, &mut self.queue, &mut self.state);
    }
}

// ---- Tests ------------------------------------------------------------------

#[test]
fn x11_lazy_activation_lifecycle_real_pid_and_xsettings() {
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    // Lazy mode: no Xwayland process spawned before the first X11 connection.
    std::thread::sleep(Duration::from_millis(150));
    assert!(
        find_xwayland_children(c.pid()).is_empty(),
        "lazy mode must not spawn Xwayland while idle; found {:?}",
        find_xwayland_children(c.pid())
    );

    // First X11 client connects -> triggers lazy socket-activated Xwayland spawn!
    let (conn, screen_num) = connect_x11(&display);
    let win = create_solid_x11_window(&conn, screen_num, 320, 220, 0xff2233, "xprobe\0XProbe", "Hello X11");

    let w = c.wait_window("XProbe");
    assert_eq!(w.title, "Hello X11");
    assert_eq!(
        w.pid,
        Some(std::process::id() as i32),
        "native XWayland must expose the real X11 client PID, not Xwayland's"
    );
    assert!(!find_xwayland_children(c.pid()).is_empty(), "Xwayland should now be running");

    // Verify Xft.dpi and _XSETTINGS_S0 are published on the X11 server.
    let root = conn.setup().roots[screen_num].root;
    let rm = conn.get_property(false, root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, 0, 4096).unwrap().reply().unwrap();
    let rm_text = String::from_utf8_lossy(&rm.value);
    assert!(rm_text.contains("Xft.dpi:"), "expected Xft.dpi in RESOURCE_MANAGER, got: {rm_text:?}");
    let xsettings_s0 = intern(&conn, "_XSETTINGS_S0");
    let owner = conn.get_selection_owner(xsettings_s0).unwrap().reply().unwrap().owner;
    assert_ne!(owner, x11rb::NONE, "_XSETTINGS_S0 must have an owner");

    // Verify actual rendered pixels via headless screenshot.
    c.settle();
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 80, w.geometry.y + 80, rgb(0xff2233), "X11 window content rendered");

    // Verify IPC Close sends WM_DELETE_WINDOW to the X11 client.
    c.ok(Request::Close { id: Some(w.id) });
    let wm_delete = intern(&conn, "WM_DELETE_WINDOW");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got_delete = false;
    while Instant::now() < deadline {
        if let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::ClientMessage(cm) = ev
                && cm.window == win
                && cm.data.as_data32()[0] == wm_delete
            {
                got_delete = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(got_delete, "X11 window should receive WM_DELETE_WINDOW on IPC Close");
}

#[test]
fn x11_override_redirect_popup_renders_above_and_hits() {
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let _main = create_solid_x11_window(&conn, screen_num, 360, 260, 0x2233dd, "host\0Host", "Host");
    let w = c.wait_window("Host");

    // Map an override-redirect green popup overlapping the managed blue window.
    let screen = &conn.setup().roots[screen_num];
    let popup = conn.generate_id().unwrap();
    let px = (w.geometry.x + 40) as i16;
    let py = (w.geometry.y + 40) as i16;
    conn.create_window(
        screen.root_depth,
        popup,
        screen.root,
        px,
        py,
        140,
        90,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .override_redirect(1)
            .background_pixel(0x22dd44)
            .event_mask(EventMask::BUTTON_PRESS | EventMask::EXPOSURE),
    )
    .unwrap();
    conn.map_window(popup).unwrap();
    let gc = conn.generate_id().unwrap();
    conn.create_gc(gc, popup, &CreateGCAux::new().foreground(0x22dd44)).unwrap();
    conn.poly_fill_rectangle(popup, gc, &[XRect { x: 0, y: 0, width: 140, height: 90 }]).unwrap();
    conn.free_gc(gc).unwrap();
    conn.flush().unwrap();

    // Verify popup renders ABOVE the managed window.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_green = false;
    while Instant::now() < deadline {
        let img = c.screenshot();
        if img.px(w.geometry.x + 90, w.geometry.y + 70) == rgb(0x22dd44) {
            saw_green = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(saw_green, "override-redirect X11 popup must render above managed X11 window");

    // Click inside the OR popup and verify it receives ButtonPress.
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: (w.geometry.x + 90) as f64, y: (w.geometry.y + 70) as f64 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got_click = false;
    while Instant::now() < deadline {
        if let Some(XEvent::ButtonPress(bp)) = conn.poll_for_event().unwrap()
            && bp.event == popup
        {
            got_click = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(got_click, "override-redirect X11 popup must receive pointer clicks");
}

#[test]
fn x11_clipboard_large_incr_wayland_to_x11_input_only() {
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let mut wl = WlClient::new(&c, "org.example.clipsrc", 0x336699, (300, 200));
    let w = c.wait_window("org.example.clipsrc");

    // Click the Wayland window so it gets a valid input serial and keyboard focus.
    let (cx, cy) = centre(&w);
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: cx, y: cy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while wl.state.pointer_serial.is_none() && Instant::now() < deadline {
        wl.pump();
    }
    let serial = wl.state.pointer_serial.expect("pointer serial");

    // Set a >160 KiB clipboard payload (forces INCR transfer in Smithay XWM!).
    let payload: Vec<u8> = (0..180_000).map(|i| b'A' + (i % 26) as u8).collect();
    let src = wl.ddm.create_data_source(&wl.qh, ());
    src.offer("text/plain;charset=utf-8".into());
    wl.dd.set_selection(Some(&src), serial);
    wl.pump();
    c.settle();

    // Connect X11 client, map a window (focusing X11 so allow_selection_access is true),
    // and request CLIPBOARD into an InputOnly requestor window (tests PROPERTY_CHANGE mask fix!).
    let (conn, screen_num) = connect_x11(&display);
    let _xwin = create_solid_x11_window(&conn, screen_num, 240, 180, 0x444444, "clipdst\0ClipDst", "ClipDst");
    let xw = c.wait_window("ClipDst");
    c.ok(Request::Focus { id: xw.id });
    c.settle();

    let screen = &conn.setup().roots[screen_num];
    let req_win = conn.generate_id().unwrap();
    conn.create_window(
        0,
        req_win,
        screen.root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .unwrap();
    let clipboard = intern(&conn, "CLIPBOARD");
    let utf8 = intern(&conn, "UTF8_STRING");
    let prop = intern(&conn, "AIZOME_TEST_CLIP");
    let incr = intern(&conn, "INCR");
    conn.convert_selection(req_win, clipboard, utf8, prop, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();

    // Pump both Wayland source (streaming payload on a thread) and X11 INCR receiver.
    let mut received = Vec::new();
    let mut in_incr = false;
    let mut done = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !done {
        wl.pump();
        for (_mime, fd) in wl.state.send_requests.drain(..) {
            let data = payload.clone();
            std::thread::spawn(move || {
                let mut f = std::fs::File::from(fd);
                let _ = f.write_all(&data);
            });
        }
        while let Some(ev) = conn.poll_for_event().unwrap() {
            match ev {
                XEvent::SelectionNotify(sn) if sn.requestor == req_win => {
                    assert_ne!(sn.property, x11rb::NONE, "selection refused by XWM");
                    let reply = conn.get_property(true, req_win, prop, AtomEnum::ANY, 0, u32::MAX / 4).unwrap().reply().unwrap();
                    if reply.type_ == incr {
                        in_incr = true;
                        conn.flush().unwrap();
                    } else {
                        received.extend_from_slice(&reply.value);
                        done = true;
                    }
                }
                XEvent::PropertyNotify(pn)
                    if in_incr && pn.window == req_win && pn.atom == prop && pn.state == Property::NEW_VALUE =>
                {
                    let reply = conn.get_property(true, req_win, prop, AtomEnum::ANY, 0, u32::MAX / 4).unwrap().reply().unwrap();
                    conn.flush().unwrap();
                    if reply.value.is_empty() {
                        done = true;
                    } else {
                        received.extend_from_slice(&reply.value);
                    }
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(done, "INCR clipboard transfer did not complete; got {} bytes", received.len());
    assert!(in_incr, "180 KiB payload should have used INCR chunked transfer");
    assert_eq!(received.len(), payload.len());
    assert_eq!(received, payload);
}

#[test]
fn dnd_wayland_to_x11_nested_child_and_pixel_split() {
    // Reproduces the DAW + VST3 plugin (Serum 2) pattern from PR #352:
    // - X11 host toplevel is NOT XdndAware
    // - Nested child window carries XdndAware=5
    // - Child rejects drops on right half, accepts drops on left half
    // - Wayland source offers >3 MIME types (forces XdndTypeList)
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);

    // 1) Create Wayland source window on left side of screen.
    let mut wl = WlClient::new(&c, "org.example.dndsrc", 0x2255aa, (260, 260));
    let w_src = c.wait_window("org.example.dndsrc");
    c.ok(Request::Move { id: Some(w_src.id), x: 60, y: 120 });

    // 2) Create X11 host window on right side with a nested XdndAware child.
    let (conn, screen_num) = connect_x11(&display);
    let host = create_solid_x11_window(&conn, screen_num, 360, 260, 0x333333, "dawhost\0DawHost", "DawHost");
    let w_dst = c.wait_window("DawHost");
    c.ok(Request::Move { id: Some(w_dst.id), x: 480, y: 120 });
    c.settle();

    let screen = &conn.setup().roots[screen_num];
    let child = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        child,
        host,
        20,
        20,
        320,
        220,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new().background_pixel(0x552288).event_mask(EventMask::PROPERTY_CHANGE),
    )
    .unwrap();
    let xdnd_aware = intern(&conn, "XdndAware");
    let xdnd_enter = intern(&conn, "XdndEnter");
    let xdnd_position = intern(&conn, "XdndPosition");
    let xdnd_status = intern(&conn, "XdndStatus");
    let xdnd_leave = intern(&conn, "XdndLeave");
    let xdnd_drop = intern(&conn, "XdndDrop");
    let xdnd_finished = intern(&conn, "XdndFinished");
    let xdnd_selection = intern(&conn, "XdndSelection");
    let xdnd_action_copy = intern(&conn, "XdndActionCopy");
    let uri_list = intern(&conn, "text/uri-list");
    let drop_prop = intern(&conn, "AIZOME_DND_PROP");

    // ONLY the nested child has XdndAware=5 (NOT `host`!).
    conn.change_property32(PropMode::REPLACE, child, xdnd_aware, AtomEnum::ATOM, &[5]).unwrap();
    conn.map_window(child).unwrap();
    conn.flush().unwrap();
    c.settle();

    // Refresh geometry after move.
    let w_src = c.window("org.example.dndsrc").unwrap();
    let w_dst = c.window("DawHost").unwrap();
    let child_mid_x = w_dst.geometry.x + 20 + 160;
    let right_half_pt = ((child_mid_x + 80) as f64, (w_dst.geometry.y + 130) as f64);
    let left_half_pt = ((child_mid_x - 80) as f64, (w_dst.geometry.y + 130) as f64);

    // Helper to run one drag from Wayland source onto a target point on the X11 nested child.
    let run_drag = |wl: &mut WlClient, drop_pt: (f64, f64), expect_accept: bool| -> Option<String> {
        wl.state.target_history.clear();
        wl.state.drop_performed = false;
        wl.state.finished = false;
        wl.state.cancelled = false;
        wl.state.send_requests.clear();
        wl.state.pointer_serial = None;

        let (sx, sy) = centre(&w_src);
        synth(
            &c,
            vec![
                Synthetic::PointerMotion { x: sx, y: sy },
                Synthetic::PointerButton { button: "left".into(), pressed: true },
            ],
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while wl.state.pointer_serial.is_none() && Instant::now() < deadline {
            wl.pump();
        }
        let serial = wl.state.pointer_serial.expect("press serial");

        let source = wl.ddm.create_data_source(&wl.qh, ());
        // 5 MIME types -> tests XdndTypeList (>3 types) AND text/uri-list slot-0 priority.
        source.offer("application/x-daw-1".into());
        source.offer("application/x-daw-2".into());
        source.offer("text/plain".into());
        source.offer("text/uri-list".into());
        source.offer("application/x-daw-3".into());
        source.set_actions(wl_data_device_manager::DndAction::Copy);
        wl.dd.start_drag(Some(&source), &wl.surface, None, serial);
        wl.pump();

        // Move pointer into the nested X11 child!
        synth(&c, vec![Synthetic::PointerMotion { x: drop_pt.0, y: drop_pt.1 }]);

        // Service X11 XDND events until we've replied with XdndStatus and seen source target update.
        let mut entered_child = false;
        let mut status_sent = false;
        let mut got_leave = false;
        let mut got_drop = false;
        let mut dropped_data: Option<String> = None;
        let mut xdnd_source_win = 0u32;

        let deadline = Instant::now() + Duration::from_secs(6);
        let mut released = false;
        while Instant::now() < deadline {
            wl.pump();
            for (_mime, fd) in wl.state.send_requests.drain(..) {
                std::thread::spawn(move || {
                    let mut f = std::fs::File::from(fd);
                    let _ = f.write_all(b"file:///tmp/serum2-preset.fxp\r\n");
                });
            }
            while let Some(ev) = conn.poll_for_event().unwrap() {
                match ev {
                    XEvent::ClientMessage(cm) if cm.window == child && cm.type_ == xdnd_enter => {
                        entered_child = true;
                        xdnd_source_win = cm.data.as_data32()[0];
                    }
                    XEvent::ClientMessage(cm) if cm.window == child && cm.type_ == xdnd_position => {
                        let src_win = cm.data.as_data32()[0];
                        xdnd_source_win = src_win;
                        let packed = cm.data.as_data32()[2];
                        let root_x = ((packed >> 16) as u16 as i16) as i32;
                        let accept = root_x < child_mid_x;
                        let flags = if accept { 1u32 } else { 0u32 };
                        let action = if accept { xdnd_action_copy } else { x11rb::NONE };
                        let status = ClientMessageEvent::new(
                            32,
                            src_win,
                            xdnd_status,
                            [child, flags, 0, 0, action],
                        );
                        conn.send_event(false, src_win, EventMask::NO_EVENT, status).unwrap();
                        conn.flush().unwrap();
                        status_sent = true;
                    }
                    XEvent::ClientMessage(cm) if cm.window == child && cm.type_ == xdnd_leave => {
                        got_leave = true;
                    }
                    XEvent::ClientMessage(cm) if cm.window == child && cm.type_ == xdnd_drop => {
                        got_drop = true;
                        let ts = cm.data.as_data32()[2];
                        conn.convert_selection(child, xdnd_selection, uri_list, drop_prop, ts).unwrap();
                        conn.flush().unwrap();
                    }
                    XEvent::SelectionNotify(sn) if sn.requestor == child && sn.selection == xdnd_selection => {
                        assert_ne!(sn.property, x11rb::NONE);
                        let reply = conn.get_property(true, child, drop_prop, AtomEnum::ANY, 0, 4096).unwrap().reply().unwrap();
                        dropped_data = Some(String::from_utf8_lossy(&reply.value).into_owned());
                        let fin = ClientMessageEvent::new(
                            32,
                            xdnd_source_win,
                            xdnd_finished,
                            [child, 1, xdnd_action_copy, 0, 0],
                        );
                        conn.send_event(false, xdnd_source_win, EventMask::NO_EVENT, fin).unwrap();
                        conn.flush().unwrap();
                    }
                    _ => {}
                }
            }
            if status_sent && !released {
                // Give Wayland source one roundtrip to observe target(Some/None) before release.
                std::thread::sleep(Duration::from_millis(40));
                wl.pump();
                synth(&c, vec![Synthetic::PointerButton { button: "left".into(), pressed: false }]);
                released = true;
            }
            if released {
                if expect_accept && dropped_data.is_some() && wl.state.finished {
                    break;
                }
                if !expect_accept && got_leave && wl.state.cancelled {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }

        assert!(entered_child, "nested XdndAware child window MUST receive XdndEnter even when host toplevel is not XdndAware");
        if expect_accept {
            assert!(got_drop, "accepted drop on left half must deliver XdndDrop to nested child");
            assert!(wl.state.drop_performed, "Wayland source must receive dnd_drop_performed");
            assert!(wl.state.finished, "Wayland source must receive dnd_finished");
            assert!(
                wl.state.target_history.iter().any(|t| t.as_deref() == Some("text/uri-list")),
                "Wayland source must see target(Some(text/uri-list)); history={:?}",
                wl.state.target_history
            );
        } else {
            assert!(!got_drop, "rejected drop on right half MUST NOT send XdndDrop");
            assert!(got_leave, "rejected drop on right half MUST send XdndLeave");
            assert!(wl.state.cancelled, "rejected drop must cancel Wayland source");
            assert!(
                wl.state.target_history.iter().any(|t| t.is_none()),
                "Wayland source must see target(None) on rejection; history={:?}",
                wl.state.target_history
            );
        }
        dropped_data
    };

    // Pass 1: Right half -> REJECTED cleanly (no XdndDrop, sends XdndLeave + target(None)).
    assert!(run_drag(&mut wl, right_half_pt, false).is_none());
    // Pass 2: Left half -> ACCEPTED cleanly with exact URI payload!
    let data = run_drag(&mut wl, left_half_pt, true);
    assert_eq!(data.as_deref(), Some("file:///tmp/serum2-preset.fxp\r\n"));
}

#[test]
fn dnd_x11_to_wayland_with_immediate_finish() {
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);

    // 1) Wayland target window on right side (auto-accepts + immediately calls finish on drop).
    let mut wl = WlClient::new(&c, "org.example.wldrop", 0x22aa55, (320, 260));
    wl.state.auto_accept_mime = Some("text/plain;charset=utf-8".into());
    wl.state.auto_finish_on_drop = true;
    let w_dst = c.wait_window("org.example.wldrop");
    c.ok(Request::Move { id: Some(w_dst.id), x: 520, y: 120 });

    // 2) X11 source window on left side.
    let (conn, screen_num) = connect_x11(&display);
    let src_win = create_solid_x11_window(&conn, screen_num, 260, 260, 0xaa4422, "xsrc\0XSrc", "XSrc");
    let w_src = c.wait_window("XSrc");
    c.ok(Request::Move { id: Some(w_src.id), x: 80, y: 120 });
    c.settle();

    let w_src = c.window("XSrc").unwrap();
    let w_dst = c.window("org.example.wldrop").unwrap();

    let xdnd_selection = intern(&conn, "XdndSelection");
    let xdnd_enter = intern(&conn, "XdndEnter");
    let xdnd_position = intern(&conn, "XdndPosition");
    let xdnd_status = intern(&conn, "XdndStatus");
    let xdnd_drop = intern(&conn, "XdndDrop");
    let xdnd_finished = intern(&conn, "XdndFinished");
    let xdnd_action_copy = intern(&conn, "XdndActionCopy");
    let utf8 = intern(&conn, "UTF8_STRING");
    let text_utf8 = intern(&conn, "text/plain;charset=utf-8");

    // Press button inside X11 source window to start implicit grab.
    let (sx, sy) = centre(&w_src);
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: sx, y: sy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut pressed = false;
    while Instant::now() < deadline {
        if let Some(XEvent::ButtonPress(_)) = conn.poll_for_event().unwrap() {
            pressed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(pressed, "X11 source must receive ButtonPress");

    // Acquire XdndSelection -> XWM creates the proxy window and installs DnDGrab!
    conn.set_selection_owner(src_win, xdnd_selection, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();
    c.settle();

    // Move pointer into the Wayland target window!
    let (dx, dy) = centre(&w_dst);
    synth(&c, vec![Synthetic::PointerMotion { x: dx, y: dy }]);
    c.settle();

    // Find the XWM proxy window (topmost mapped InputOnly/override-redirect child under root or via query_pointer).
    let qp = conn.query_pointer(conn.setup().roots[screen_num].root).unwrap().reply().unwrap();
    let proxy = qp.child;
    assert_ne!(proxy, x11rb::NONE, "XWM XDND proxy window should be under pointer over Wayland window");

    // Send XdndEnter + XdndPosition to the XWM proxy window.
    let enter = ClientMessageEvent::new(32, proxy, xdnd_enter, [src_win, 5 << 24, text_utf8, utf8, 0]);
    conn.send_event(false, proxy, EventMask::NO_EVENT, enter).unwrap();
    let packed = (((dx as i32) as u16 as u32) << 16) | ((dy as i32) as u16 as u32);
    let pos = ClientMessageEvent::new(32, proxy, xdnd_position, [src_win, 0, packed, x11rb::CURRENT_TIME, xdnd_action_copy]);
    conn.send_event(false, proxy, EventMask::NO_EVENT, pos).unwrap();
    conn.flush().unwrap();

    // Wait for XdndStatus(accept=true) from XWM, then release button & send XdndDrop!
    let mut accepted = false;
    let mut sent_drop = false;
    let mut got_finished = false;
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        wl.pump();
        while let Some(ev) = conn.poll_for_event().unwrap() {
            match ev {
                XEvent::ClientMessage(cm) if cm.window == src_win && cm.type_ == xdnd_status => {
                    if cm.data.as_data32()[1] & 1 != 0 {
                        accepted = true;
                    }
                }
                XEvent::SelectionRequest(sr) if sr.selection == xdnd_selection => {
                    let prop = if sr.property == x11rb::NONE { sr.target } else { sr.property };
                    conn.change_property8(PropMode::REPLACE, sr.requestor, prop, sr.target, b"hello-from-x11-dnd").unwrap();
                    let notify = SelectionNotifyEvent {
                        response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                        sequence: 0,
                        time: sr.time,
                        requestor: sr.requestor,
                        selection: sr.selection,
                        target: sr.target,
                        property: prop,
                    };
                    conn.send_event(false, sr.requestor, EventMask::NO_EVENT, notify).unwrap();
                    conn.flush().unwrap();
                }
                XEvent::ClientMessage(cm) if cm.window == src_win && cm.type_ == xdnd_finished => {
                    got_finished = true;
                }
                _ => {}
            }
        }
        if accepted && !sent_drop {
            synth(&c, vec![Synthetic::PointerButton { button: "left".into(), pressed: false }]);
            let drop_ev = ClientMessageEvent::new(32, proxy, xdnd_drop, [src_win, 0, x11rb::CURRENT_TIME, 0, 0]);
            conn.send_event(false, proxy, EventMask::NO_EVENT, drop_ev).unwrap();
            conn.flush().unwrap();
            sent_drop = true;
        }
        if got_finished && wl.state.received_bytes.lock().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }

    assert!(accepted, "XWM must reply XdndStatus(accept=true) once Wayland target accepts");
    assert!(wl.state.dnd_dropped, "Wayland target must receive wl_data_device.drop");
    assert!(got_finished, "X11 source must receive XdndFinished even when Wayland target calls finish() immediately");
    let bytes = wl.state.received_bytes.lock().unwrap().clone().expect("Wayland target received payload");
    assert_eq!(bytes, b"hello-from-x11-dnd");
}

#[test]
fn dnd_x11_to_x11_within_xwayland() {
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);

    let src_win = create_solid_x11_window(&conn, screen_num, 260, 260, 0xcc4422, "x11src\0X11Src", "X11Src");
    let w_src = c.wait_window("X11Src");
    c.ok(Request::Move { id: Some(w_src.id), x: 60, y: 120 });

    let dst_win = create_solid_x11_window(&conn, screen_num, 280, 260, 0x2266cc, "x11dst\0X11Dst", "X11Dst");
    let w_dst = c.wait_window("X11Dst");
    c.ok(Request::Move { id: Some(w_dst.id), x: 420, y: 120 });

    let xdnd_aware = intern(&conn, "XdndAware");
    let xdnd_selection = intern(&conn, "XdndSelection");
    let xdnd_enter = intern(&conn, "XdndEnter");
    let xdnd_position = intern(&conn, "XdndPosition");
    let xdnd_status = intern(&conn, "XdndStatus");
    let xdnd_drop = intern(&conn, "XdndDrop");
    let xdnd_finished = intern(&conn, "XdndFinished");
    let xdnd_action_copy = intern(&conn, "XdndActionCopy");
    let utf8 = intern(&conn, "UTF8_STRING");
    let drop_prop = intern(&conn, "AIZOME_X11_X11_DND");

    conn.change_property32(PropMode::REPLACE, dst_win, xdnd_aware, AtomEnum::ATOM, &[5]).unwrap();
    conn.flush().unwrap();
    c.settle();

    let w_src = c.window("X11Src").unwrap();
    let w_dst = c.window("X11Dst").unwrap();
    let (sx, sy) = centre(&w_src);
    let (dx, dy) = centre(&w_dst);

    // Press in X11 source, acquire XdndSelection, drag onto X11 target, release!
    synth(&c, vec![Synthetic::PointerMotion { x: sx, y: sy }, Synthetic::PointerButton { button: "left".into(), pressed: true }]);
    c.settle();
    conn.set_selection_owner(src_win, xdnd_selection, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();
    c.settle();

    // Move pointer into X11 target -> XWM hides proxy so pointer lands directly on dst_win!
    synth(&c, vec![Synthetic::PointerMotion { x: dx, y: dy }]);
    c.settle();

    let enter = ClientMessageEvent::new(32, dst_win, xdnd_enter, [src_win, 5 << 24, utf8, 0, 0]);
    conn.send_event(false, dst_win, EventMask::NO_EVENT, enter).unwrap();
    let packed = (((dx as i32) as u16 as u32) << 16) | ((dy as i32) as u16 as u32);
    let pos = ClientMessageEvent::new(32, dst_win, xdnd_position, [src_win, 0, packed, x11rb::CURRENT_TIME, xdnd_action_copy]);
    conn.send_event(false, dst_win, EventMask::NO_EVENT, pos).unwrap();
    conn.flush().unwrap();

    let mut dropped_payload: Option<Vec<u8>> = None;
    let mut got_finished = false;
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline && !(dropped_payload.is_some() && got_finished) {
        while let Some(ev) = conn.poll_for_event().unwrap() {
            match ev {
                XEvent::ClientMessage(cm) if cm.window == dst_win && cm.type_ == xdnd_position => {
                    let st = ClientMessageEvent::new(32, src_win, xdnd_status, [dst_win, 1, 0, 0, xdnd_action_copy]);
                    conn.send_event(false, src_win, EventMask::NO_EVENT, st).unwrap();
                    conn.flush().unwrap();
                }
                XEvent::ClientMessage(cm) if cm.window == src_win && cm.type_ == xdnd_status => {
                    synth(&c, vec![Synthetic::PointerButton { button: "left".into(), pressed: false }]);
                    let dr = ClientMessageEvent::new(32, dst_win, xdnd_drop, [src_win, 0, x11rb::CURRENT_TIME, 0, 0]);
                    conn.send_event(false, dst_win, EventMask::NO_EVENT, dr).unwrap();
                    conn.flush().unwrap();
                }
                XEvent::ClientMessage(cm) if cm.window == dst_win && cm.type_ == xdnd_drop => {
                    conn.convert_selection(dst_win, xdnd_selection, utf8, drop_prop, cm.data.as_data32()[2]).unwrap();
                    conn.flush().unwrap();
                }
                XEvent::SelectionRequest(sr) if sr.selection == xdnd_selection => {
                    let prop = if sr.property == x11rb::NONE { sr.target } else { sr.property };
                    conn.change_property8(PropMode::REPLACE, sr.requestor, prop, sr.target, b"x11-to-x11-ok").unwrap();
                    let notify = SelectionNotifyEvent {
                        response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                        sequence: 0,
                        time: sr.time,
                        requestor: sr.requestor,
                        selection: sr.selection,
                        target: sr.target,
                        property: prop,
                    };
                    conn.send_event(false, sr.requestor, EventMask::NO_EVENT, notify).unwrap();
                    conn.flush().unwrap();
                }
                XEvent::SelectionNotify(sn) if sn.requestor == dst_win && sn.selection == xdnd_selection => {
                    let r = conn.get_property(true, dst_win, drop_prop, AtomEnum::ANY, 0, 4096).unwrap().reply().unwrap();
                    dropped_payload = Some(r.value);
                    let fin = ClientMessageEvent::new(32, src_win, xdnd_finished, [dst_win, 1, xdnd_action_copy, 0, 0]);
                    conn.send_event(false, src_win, EventMask::NO_EVENT, fin).unwrap();
                    conn.flush().unwrap();
                }
                XEvent::ClientMessage(cm) if cm.window == src_win && cm.type_ == xdnd_finished => {
                    got_finished = true;
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(dropped_payload.as_deref(), Some(b"x11-to-x11-ok".as_slice()));
    assert!(got_finished);
}

#[test]
fn xwayland_crash_recovers_without_crashing_compositor() {
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);

    // Map both a Wayland window AND an X11 window.
    let _wl = c.client(Spec::new("test.survivor", 0x228844).title("Survivor"));
    let survivor = c.wait_window("test.survivor");

    let (conn1, screen_num) = connect_x11(&display);
    let _xwin1 = create_solid_x11_window(&conn1, screen_num, 240, 180, 0xdd4422, "doomed\0Doomed", "Doomed");
    c.wait_window("Doomed");

    // SIGKILL Xwayland!
    let xw_pids = find_xwayland_children(c.pid());
    assert!(!xw_pids.is_empty(), "expected live Xwayland child");
    for pid in xw_pids {
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    }
    drop(conn1);

    // Dead X11 window unmaps; Wayland survivor remains alive & healthy!
    c.wait_windows("Doomed unmapped after Xwayland crash", |ws| {
        ws.iter().all(|w| w.app_id != "Doomed") && ws.iter().any(|w| w.id == survivor.id)
    });

    // Connect a fresh X11 client IMMEDIATELY to the SAME DISPLAY (no sleep!):
    // lazy mode must re-arm the listen socket immediately and queue the
    // connection across the 1 s crash backoff rather than returning ECONNREFUSED.
    let (conn2, screen_num2) = connect_x11(&display);
    let _xwin2 = create_solid_x11_window(&conn2, screen_num2, 260, 190, 0x22cc88, "reborn\0Reborn", "Reborn");
    let reborn = c.wait_window("Reborn");
    assert_eq!(reborn.title, "Reborn");
    assert!(c.window("test.survivor").is_some(), "Wayland client survived Xwayland crash & restart");
}

#[test]
fn x11_window_survives_logic_hot_reload() {
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let win = create_solid_x11_window(&conn, screen_num, 300, 220, 0x33aa77, "hotreload\0HotReload", "HotReload");
    let before = c.wait_window("HotReload");
    assert_eq!(before.pid, Some(std::process::id() as i32));

    // Hot-reload `libaizome_comp_logic.so` while an X11 window is live.
    c.ok(Request::Reload { logic: true, shell: false, from: None, shell_from: None, check: false });
    c.settle();

    let after = c.window("HotReload").expect("X11 window must survive logic hot-reload");
    assert_eq!(after.id, before.id);
    assert_eq!(after.pid, before.pid);
    let img = c.screenshot();
    assert_px(&img, after.geometry.x + 80, after.geometry.y + 80, rgb(0x33aa77), "X11 window pixels preserved after reload");

    // Verify WM_DELETE_WINDOW still reaches the X11 client after reload.
    c.ok(Request::Close { id: Some(after.id) });
    let wm_delete = intern(&conn, "WM_DELETE_WINDOW");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got_delete = false;
    while Instant::now() < deadline {
        if let Some(XEvent::ClientMessage(cm)) = conn.poll_for_event().unwrap()
            && cm.window == win
            && cm.data.as_data32()[0] == wm_delete
        {
            got_delete = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(got_delete, "X11 window must still receive WM_DELETE_WINDOW after logic hot-reload");
}

#[test]
fn x11_hidpi_scale_at_2x_and_xft_dpi() {
    let args: &'static [&'static str] = &["--with-xwayland"];
    let c = Compositor::start(Options {
        outputs: &["2560x1600@2"],
        renderer: Some("pixman"),
        args,
        ..Default::default()
    });
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);

    // Map an X11 window (600x400 client px -> 300x200 logical at @2) first so
    // lazy X11Wm startup + sync_outputs finishes populating RESOURCE_MANAGER.
    let screen = &conn.setup().roots[screen_num];
    assert_eq!(
        (screen.width_in_pixels, screen.height_in_pixels),
        (2560, 1600),
        "XWayland RandR screen at @2 must match scaled physical dimensions"
    );
    let win = create_solid_x11_window(&conn, screen_num, 600, 400, 0xdd3355, "hidpi\0HiDpi", "HiDpi");
    let w = c.wait_window("HiDpi");
    assert_eq!((w.geometry.w, w.geometry.h), (300, 200), "logical size should be half of 2x X11 client pixels");

    let rm = conn
        .get_property(false, screen.root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, 0, 4096)
        .unwrap()
        .reply()
        .unwrap();
    let rm_text = String::from_utf8_lossy(&rm.value);
    assert!(rm_text.contains("Xft.dpi:\t192") || rm_text.contains("Xft.dpi: 192"), "expected 192 DPI, got: {rm_text:?}");
    c.settle();
    let img = c.screenshot();
    // Screenshot is physical pixels (2x logical coords).
    assert_px(
        &img,
        (w.geometry.x + 80) * 2,
        (w.geometry.y + 80) * 2,
        rgb(0xdd3355),
        "HiDPI X11 window content rendered at 2x",
    );

    let (cx, cy) = centre(&w);
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: cx, y: cy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got_press = false;
    while Instant::now() < deadline {
        if let Some(XEvent::ButtonPress(bp)) = conn.poll_for_event().unwrap()
            && bp.event == win
        {
            got_press = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(got_press, "HiDPI X11 window must receive pointer clicks at logical center");
}

#[test]
fn x11_or_popup_move_damages_old_rect() {
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let _main = create_solid_x11_window(&conn, screen_num, 420, 300, 0x2233dd, "host\0Host", "Host");
    let w = c.wait_window("Host");

    let screen = &conn.setup().roots[screen_num];
    let popup = conn.generate_id().unwrap();
    let x1 = (w.geometry.x + 30) as i16;
    let y1 = (w.geometry.y + 40) as i16;
    conn.create_window(
        screen.root_depth,
        popup,
        screen.root,
        x1,
        y1,
        100,
        80,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new().override_redirect(1).background_pixel(0x22dd44),
    )
    .unwrap();
    conn.map_window(popup).unwrap();
    conn.flush().unwrap();

    // Wait for popup at initial position.
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if c.screenshot().px(x1 as i32 + 50, y1 as i32 + 40) == rgb(0x22dd44) {
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }

    // Move OR popup to a non-overlapping position inside Host.
    let x2 = w.geometry.x + 220;
    let y2 = w.geometry.y + 120;
    conn.configure_window(
        popup,
        &x11rb::protocol::xproto::ConfigureWindowAux::new().x(x2).y(y2),
    )
    .unwrap();
    conn.flush().unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut moved_cleanly = false;
    while Instant::now() < deadline {
        let img = c.screenshot();
        if img.px(x1 as i32 + 50, y1 as i32 + 40) == rgb(0x2233dd)
            && img.px(x2 + 50, y2 + 40) == rgb(0x22dd44)
        {
            moved_cleanly = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    assert!(moved_cleanly, "moving OR popup must clear old rect back to Host blue and paint new rect green");
}

#[test]
fn x11_concurrent_first_connections_lazy_activation() {
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    assert!(find_xwayland_children(c.pid()).is_empty(), "Xwayland must not run before clients connect");

    // Connect 4 X11 clients concurrently to exercise listen(fd, 128) backlog.
    let handles: Vec<_> = (0..4)
        .map(|i| {
            let d = display.clone();
            std::thread::spawn(move || {
                let (conn, screen_num) = connect_x11(&d);
                let title = format!("Burst{i}");
                let cls = format!("burst{i}\0Burst{i}");
                let _w = create_solid_x11_window(&conn, screen_num, 180, 140, 0x4488cc, &cls, &title);
                conn
            })
        })
        .collect();
    let _conns: Vec<_> = handles.into_iter().map(|h| h.join().expect("concurrent X11 client")).collect();
    for i in 0..4 {
        c.wait_window(&format!("Burst{i}"));
    }
}

#[test]
fn x11_mapped_configure_request_respects_wm_geometry() {
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let win = create_solid_x11_window(&conn, screen_num, 300, 220, 0x5577bb, "cfg\0CfgTest", "CfgTest");
    let before = c.wait_window("CfgTest");

    // Ask Aizome to Fill (expand) the window, then have the X11 client try to
    // shrink itself via ConfigureRequest; WM authority must hold.
    c.ok(Request::Fill { id: Some(before.id), state: Some(true) });
    c.settle();
    let filled = c.window("CfgTest").unwrap();
    assert!(filled.geometry.w > before.geometry.w, "expected Fill to widen X11 window");

    conn.configure_window(
        win,
        &x11rb::protocol::xproto::ConfigureWindowAux::new().width(120).height(90),
    )
    .unwrap();
    conn.flush().unwrap();
    c.settle();

    let after = c.window("CfgTest").unwrap();
    assert_eq!(after.geometry, filled.geometry, "mapped ConfigureRequest must not desync WM geometry");
}

#[test]
fn x11_pastes_compositor_screenshot_clipboard() {
    // Regression test for Opus 5.5 review #3: screenshots copy `SelectionData::Bytes`
    // via `set_data_device_selection`, which must be bridged to X11 both when
    // Xwayland spawns lazily AFTER the screenshot AND when a new screenshot is
    // taken while Xwayland is already running.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let _wl = c.client(Spec::new("test.shotbg", 0x3377bb).title("ShotBg"));
    c.wait_window("test.shotbg");
    c.settle();

    // 1) Take screenshot with clipboard=true BEFORE Xwayland spawns (lazy mode).
    let path1 = c.dir.join("shot1.png");
    assert!(find_xwayland_children(c.pid()).is_empty(), "Xwayland must still be idle before first X11 client");
    match c.request(Request::Screenshot {
        output: None,
        path: Some(path1.to_string_lossy().into_owned()),
        window: None,
        area: None,
        clipboard: true,
    }) {
        aizome_ipc::Response::Screenshot { .. } => {}
        other => panic!("expected Response::Screenshot, got {other:?}"),
    }
    let expected1 = std::fs::read(&path1).expect("shot1.png written");
    assert!(expected1.starts_with(b"\x89PNG\r\n\x1a\n"));

    // Connect X11 client (triggers lazy Xwayland + sync_initial_selections).
    let (conn, screen_num) = connect_x11(&display);
    let _xwin = create_solid_x11_window(&conn, screen_num, 240, 180, 0x445566, "shotpaste\0ShotPaste", "ShotPaste");
    let xw = c.wait_window("ShotPaste");
    c.ok(Request::Focus { id: xw.id });
    c.settle();

    let read_x11_png = |conn: &RustConnection, screen_num: usize| -> Vec<u8> {
        let screen = &conn.setup().roots[screen_num];
        let req_win = conn.generate_id().unwrap();
        conn.create_window(
            0,
            req_win,
            screen.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .unwrap();
        let clipboard = intern(conn, "CLIPBOARD");
        let png_atom = intern(conn, "image/png");
        let prop = intern(conn, "AIZOME_SHOT_CLIP");
        let incr = intern(conn, "INCR");
        conn.convert_selection(req_win, clipboard, png_atom, prop, x11rb::CURRENT_TIME).unwrap();
        conn.flush().unwrap();

        let mut received = Vec::new();
        let mut in_incr = false;
        let mut done = false;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !done {
            while let Some(ev) = conn.poll_for_event().unwrap() {
                match ev {
                    XEvent::SelectionNotify(sn) if sn.requestor == req_win => {
                        assert_ne!(sn.property, x11rb::NONE, "screenshot clipboard refused by XWM");
                        let reply =
                            conn.get_property(true, req_win, prop, AtomEnum::ANY, 0, u32::MAX / 4).unwrap().reply().unwrap();
                        if reply.type_ == incr {
                            in_incr = true;
                            conn.flush().unwrap();
                        } else {
                            received.extend_from_slice(&reply.value);
                            done = true;
                        }
                    }
                    XEvent::PropertyNotify(pn)
                        if in_incr && pn.window == req_win && pn.atom == prop && pn.state == Property::NEW_VALUE =>
                    {
                        let reply =
                            conn.get_property(true, req_win, prop, AtomEnum::ANY, 0, u32::MAX / 4).unwrap().reply().unwrap();
                        conn.flush().unwrap();
                        if reply.value.is_empty() {
                            done = true;
                        } else {
                            received.extend_from_slice(&reply.value);
                        }
                    }
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(done, "X11 PNG paste did not complete; got {} bytes", received.len());
        received
    };

    let pasted1 = read_x11_png(&conn, screen_num);
    assert_eq!(pasted1, expected1, "X11 must paste pre-spawn screenshot PNG bytes cleanly");

    // 2) Take a second screenshot AFTER Xwayland is already running (tests notify_compositor_selection).
    let path2 = c.dir.join("shot2.png");
    match c.request(Request::Screenshot {
        output: None,
        path: Some(path2.to_string_lossy().into_owned()),
        window: None,
        area: None,
        clipboard: true,
    }) {
        aizome_ipc::Response::Screenshot { .. } => {}
        other => panic!("expected Response::Screenshot, got {other:?}"),
    }
    let expected2 = std::fs::read(&path2).expect("shot2.png written");
    c.settle();

    let pasted2 = read_x11_png(&conn, screen_num);
    assert_eq!(pasted2, expected2, "X11 must paste live screenshot PNG bytes cleanly");
}

#[test]
fn xwayland_crash_mid_drag_does_not_panic_compositor() {
    // Regression test for Opus 5.5 review #1: killing Xwayland while a Wayland
    // DnDGrab is actively hovering an X11Surface must cancel cleanly without
    // panicking `xwm_state` on subsequent motion/release events.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);

    let mut wl = WlClient::new(&c, "org.example.crashdrag", 0x3366bb, (240, 240));
    let w_src = c.wait_window("org.example.crashdrag");
    c.ok(Request::Move { id: Some(w_src.id), x: 60, y: 120 });

    let (conn, screen_num) = connect_x11(&display);
    let xwin = create_solid_x11_window(&conn, screen_num, 300, 240, 0xcc5522, "dragdie\0DragDie", "DragDie");
    let xdnd_aware = intern(&conn, "XdndAware");
    conn.change_property32(PropMode::REPLACE, xwin, xdnd_aware, AtomEnum::ATOM, &[5]).unwrap();
    conn.flush().unwrap();
    let w_dst = c.wait_window("DragDie");
    c.ok(Request::Move { id: Some(w_dst.id), x: 460, y: 120 });
    c.settle();

    let w_src = c.window("org.example.crashdrag").unwrap();
    let w_dst = c.window("DragDie").unwrap();
    let (sx, sy) = centre(&w_src);
    let (dx, dy) = centre(&w_dst);

    // Press in Wayland source and start a Wayland drag.
    wl.state.button_serial = None;
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: sx, y: sy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while wl.state.button_serial.is_none() && Instant::now() < deadline {
        wl.pump();
    }
    let serial = wl.state.button_serial.expect("button press serial");

    let src = wl.ddm.create_data_source(&wl.qh, ());
    src.offer("text/plain;charset=utf-8".into());
    src.set_actions(wl_data_device_manager::DndAction::Copy);
    wl.dd.start_drag(Some(&src), &wl.surface, None, serial);
    wl.pump();
    c.settle();

    // Move drag onto the X11 window so DnDGrab.current_focus is Focus::X11.
    synth(&c, vec![Synthetic::PointerMotion { x: dx, y: dy }]);
    c.settle();

    // SIGKILL Xwayland right in the middle of the drag!
    let xw_pids = find_xwayland_children(c.pid());
    assert!(!xw_pids.is_empty(), "expected live Xwayland child");
    for pid in xw_pids {
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    }
    drop(conn);

    // Wait for teardown, then move pointer and release the button while the
    // drag was in flight — compositor MUST stay alive without panicking.
    c.wait_windows("DragDie unmapped after mid-drag Xwayland crash", |ws| {
        ws.iter().all(|w| w.app_id != "DragDie") && ws.iter().any(|w| w.id == w_src.id)
    });
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: dx + 40.0, y: dy + 20.0 },
            Synthetic::PointerMotion { x: sx, y: sy },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    wl.pump();
    c.settle();
    assert!(c.window("org.example.crashdrag").is_some(), "compositor & Wayland client must survive mid-drag Xwayland crash");
}

#[test]
fn x11_clipboard_x11_to_wayland() {
    // Verifies the X11 -> Wayland clipboard direction (including >64 KiB INCR
    // via `IncomingTransfer::write_selection` VecDeque drain).
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);

    let (conn, screen_num) = connect_x11(&display);
    let xwin = create_solid_x11_window(&conn, screen_num, 240, 180, 0xaa3344, "xclipsrc\0XClipSrc", "XClipSrc");
    let _xw = c.wait_window("XClipSrc");

    let mut wl = WlClient::new(&c, "org.example.wlclipdst", 0x33aa66, (260, 200));
    let w_dst = c.wait_window("org.example.wlclipdst");

    let clipboard = intern(&conn, "CLIPBOARD");
    let targets = intern(&conn, "TARGETS");
    let utf8 = intern(&conn, "UTF8_STRING");
    let text_utf8 = intern(&conn, "text/plain;charset=utf-8");
    let incr = intern(&conn, "INCR");

    // X11 client acquires CLIPBOARD ownership.
    conn.set_selection_owner(xwin, clipboard, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();

    // Large payload (>140 KiB) sent via X11 INCR protocol to Smithay XWM.
    let payload: Vec<u8> = (0..140_000).map(|i| b'a' + (i % 26) as u8).collect();

    // Pump X11 TARGETS request so XWM learns our MIME types, then focus Wayland window.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut answered_targets = false;
    while Instant::now() < deadline && !answered_targets {
        if let Some(XEvent::SelectionRequest(sr)) = conn.poll_for_event().unwrap()
            && sr.selection == clipboard
            && sr.target == targets
        {
            let prop = if sr.property == x11rb::NONE { sr.target } else { sr.property };
            conn.change_property32(PropMode::REPLACE, sr.requestor, prop, AtomEnum::ATOM, &[targets, utf8, text_utf8])
                .unwrap();
            let notify = SelectionNotifyEvent {
                response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                sequence: 0,
                time: sr.time,
                requestor: sr.requestor,
                selection: sr.selection,
                target: sr.target,
                property: prop,
            };
            conn.send_event(false, sr.requestor, EventMask::NO_EVENT, notify).unwrap();
            conn.flush().unwrap();
            answered_targets = true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(answered_targets, "XWM must query TARGETS when X11 client claims CLIPBOARD");

    // Focus the Wayland window so it receives the clipboard Selection offer.
    c.ok(Request::Focus { id: w_dst.id });
    c.settle();
    let deadline = Instant::now() + Duration::from_secs(5);
    while (wl.state.selection_offer.is_none() || wl.state.selection_mimes.is_empty()) && Instant::now() < deadline {
        wl.pump();
        std::thread::sleep(Duration::from_millis(15));
    }
    let offer = wl.state.selection_offer.clone().expect("Wayland client must receive clipboard offer from X11");
    assert!(
        wl.state.selection_mimes.iter().any(|m| m.starts_with("text/plain")),
        "expected text/plain MIME from X11 clipboard, got {:?}",
        wl.state.selection_mimes
    );

    // Ask Wayland offer to receive text/plain;charset=utf-8 into a pipe, and serve INCR from X11.
    let (mut read_end, write_end) = os_pipe_pair();
    offer.receive("text/plain;charset=utf-8".into(), write_end.as_fd());
    drop(write_end);
    wl.pump();

    let received = Arc::new(Mutex::new(None::<Vec<u8>>));
    let recv_slot = received.clone();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        read_end.read_to_end(&mut buf).unwrap();
        *recv_slot.lock().unwrap() = Some(buf);
    });

    let mut incr_req: Option<(u32, u32, u32, usize)> = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && received.lock().unwrap().is_none() {
        while let Some(ev) = conn.poll_for_event().unwrap() {
            match ev {
                XEvent::SelectionRequest(sr) if sr.selection == clipboard => {
                    let prop = if sr.property == x11rb::NONE { sr.target } else { sr.property };
                    if sr.target == targets {
                        conn.change_property32(
                            PropMode::REPLACE,
                            sr.requestor,
                            prop,
                            AtomEnum::ATOM,
                            &[targets, utf8, text_utf8],
                        )
                        .unwrap();
                    } else {
                        // Subscribe to PropertyNotify on requestor and start INCR.
                        conn.change_window_attributes(
                            sr.requestor,
                            &x11rb::protocol::xproto::ChangeWindowAttributesAux::new()
                                .event_mask(EventMask::PROPERTY_CHANGE),
                        )
                        .unwrap();
                        conn.change_property32(
                            PropMode::REPLACE,
                            sr.requestor,
                            prop,
                            incr,
                            &[payload.len() as u32],
                        )
                        .unwrap();
                        incr_req = Some((sr.requestor, prop, sr.target, 0));
                    }
                    let notify = SelectionNotifyEvent {
                        response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                        sequence: 0,
                        time: sr.time,
                        requestor: sr.requestor,
                        selection: sr.selection,
                        target: sr.target,
                        property: prop,
                    };
                    conn.send_event(false, sr.requestor, EventMask::NO_EVENT, notify).unwrap();
                    conn.flush().unwrap();
                }
                XEvent::PropertyNotify(pn) if pn.state == Property::DELETE => {
                    if let Some((req_win, prop, target, ref mut offset)) = incr_req
                        && pn.window == req_win
                        && pn.atom == prop
                    {
                        if *offset < payload.len() {
                            let end = (*offset + 32_768).min(payload.len());
                            conn.change_property8(PropMode::REPLACE, req_win, prop, target, &payload[*offset..end])
                                .unwrap();
                            *offset = end;
                        } else {
                            conn.change_property8(PropMode::REPLACE, req_win, prop, target, &[]).unwrap();
                            incr_req = None;
                        }
                        conn.flush().unwrap();
                    }
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    reader.join().unwrap();
    let got = received.lock().unwrap().take().expect("Wayland reader finished");
    assert_eq!(got.len(), payload.len());
    assert_eq!(got, payload, "X11 -> Wayland INCR clipboard payload must match byte-for-byte");
}

#[test]
fn dnd_wayland_to_x11_early_drop_before_first_status() {
    // Regression test for Opus 5.5 #7: releasing a Wayland -> X11 drop BEFORE
    // the X11 target has replied to the initial XdndPosition with XdndStatus
    // must wait in `DroppingAwaitingStatus` and complete once XdndStatus(accept)
    // arrives rather than cancelling prematurely.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);

    let mut wl = WlClient::new(&c, "org.example.earlysrc", 0x3366bb, (240, 240));
    let w_src = c.wait_window("org.example.earlysrc");
    c.ok(Request::Move { id: Some(w_src.id), x: 60, y: 120 });

    let (conn, screen_num) = connect_x11(&display);
    let xwin = create_solid_x11_window(&conn, screen_num, 300, 240, 0x44aa66, "earlydst\0EarlyDst", "EarlyDst");
    let xdnd_aware = intern(&conn, "XdndAware");
    let xdnd_enter = intern(&conn, "XdndEnter");
    let xdnd_position = intern(&conn, "XdndPosition");
    let xdnd_status = intern(&conn, "XdndStatus");
    let xdnd_drop = intern(&conn, "XdndDrop");
    let xdnd_finished = intern(&conn, "XdndFinished");
    let xdnd_selection = intern(&conn, "XdndSelection");
    let xdnd_action_copy = intern(&conn, "XdndActionCopy");
    let utf8 = intern(&conn, "UTF8_STRING");
    let drop_prop = intern(&conn, "AIZOME_EARLY_DROP");

    conn.change_property32(PropMode::REPLACE, xwin, xdnd_aware, AtomEnum::ATOM, &[5]).unwrap();
    conn.flush().unwrap();

    let w_dst = c.wait_window("EarlyDst");
    c.ok(Request::Move { id: Some(w_dst.id), x: 460, y: 120 });
    c.settle();

    let w_src = c.window("org.example.earlysrc").unwrap();
    let w_dst = c.window("EarlyDst").unwrap();
    let (sx, sy) = centre(&w_src);
    let (dx, dy) = centre(&w_dst);

    wl.state.button_serial = None;
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: sx, y: sy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while wl.state.button_serial.is_none() && Instant::now() < deadline {
        wl.pump();
    }
    let serial = wl.state.button_serial.expect("button press serial");

    let src = wl.ddm.create_data_source(&wl.qh, ());
    src.offer("text/plain;charset=utf-8".into());
    src.set_actions(wl_data_device_manager::DndAction::Copy);
    wl.dd.start_drag(Some(&src), &wl.surface, None, serial);
    wl.pump();
    c.settle();

    // Move onto X11 target AND release immediately BEFORE pumping any X11 events
    // (so no XdndStatus has been sent yet when the button is released!).
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: dx, y: dy },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    c.settle();

    // Now the X11 client wakes up, sees XdndEnter + XdndPosition, replies with
    // XdndStatus(accept), and must receive XdndDrop + payload cleanly.
    let mut source_win = None;
    let mut got_drop = false;
    let mut dropped_data = None;
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline && !(got_drop && dropped_data.is_some() && wl.state.finished) {
        wl.pump();
        for (_mime, fd) in wl.state.send_requests.drain(..) {
            std::thread::spawn(move || {
                let mut f = std::fs::File::from(fd);
                let _ = f.write_all(b"early-drop-payload");
            });
        }
        while let Some(ev) = conn.poll_for_event().unwrap() {
            match ev {
                XEvent::ClientMessage(cm) if cm.window == xwin && cm.type_ == xdnd_enter => {
                    source_win = Some(cm.data.as_data32()[0]);
                }
                XEvent::ClientMessage(cm) if cm.window == xwin && cm.type_ == xdnd_position => {
                    let src_w = source_win.unwrap_or(cm.data.as_data32()[0]);
                    let reply = ClientMessageEvent::new(32, src_w, xdnd_status, [xwin, 1, 0, 0, xdnd_action_copy]);
                    conn.send_event(false, src_w, EventMask::NO_EVENT, reply).unwrap();
                    conn.flush().unwrap();
                }
                XEvent::ClientMessage(cm) if cm.window == xwin && cm.type_ == xdnd_drop => {
                    got_drop = true;
                    let ts = cm.data.as_data32()[2];
                    conn.convert_selection(xwin, xdnd_selection, utf8, drop_prop, ts).unwrap();
                    conn.flush().unwrap();
                }
                XEvent::SelectionNotify(sn) if sn.requestor == xwin && sn.selection == xdnd_selection => {
                    assert_ne!(sn.property, x11rb::NONE);
                    let r = conn.get_property(true, xwin, drop_prop, AtomEnum::ANY, 0, 4096).unwrap().reply().unwrap();
                    dropped_data = Some(String::from_utf8_lossy(&r.value).into_owned());
                    if let Some(src_w) = source_win {
                        let fin = ClientMessageEvent::new(32, src_w, xdnd_finished, [xwin, 1, xdnd_action_copy, 0, 0]);
                        conn.send_event(false, src_w, EventMask::NO_EVENT, fin).unwrap();
                        conn.flush().unwrap();
                    }
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }

    assert!(
        got_drop,
        "early drop must still deliver XdndDrop after delayed XdndStatus(accept) (source_win={source_win:?}, dropped_data={dropped_data:?}, drop_performed={}, cancelled={}, finished={})",
        wl.state.drop_performed,
        wl.state.cancelled,
        wl.state.finished
    );
    assert_eq!(dropped_data.as_deref(), Some("early-drop-payload"));
    assert!(wl.state.drop_performed, "Wayland source must receive dnd_drop_performed");
    assert!(wl.state.finished, "Wayland source must receive dnd_finished");
    assert!(!wl.state.cancelled, "early accepted drop must not cancel Wayland source");
}

#[test]
fn x11_last_client_exit_and_immediate_reconnect() {
    // Verifies `-terminate` + reconnect behavior in lazy mode: disconnecting the
    // last normal X11 client must not break or stall an immediate reconnect.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);

    {
        let (conn1, screen_num1) = connect_x11(&display);
        let _w1 = create_solid_x11_window(&conn1, screen_num1, 220, 160, 0x3366cc, "first\0FirstX", "FirstX");
        c.wait_window("FirstX");
        // Drop the sole X11 client connection cleanly.
    }
    c.wait_windows("FirstX unmapped after disconnect", |ws| ws.iter().all(|w| w.app_id != "FirstX"));
    std::thread::sleep(Duration::from_millis(200));

    // Reconnect immediately on the same DISPLAY.
    let (conn2, screen_num2) = connect_x11(&display);
    let _w2 = create_solid_x11_window(&conn2, screen_num2, 240, 180, 0xcc6633, "second\0SecondX", "SecondX");
    let w2 = c.wait_window("SecondX");
    assert_eq!(w2.title, "SecondX");
}

#[test]
fn x11_windows_still_map_after_randr_primary_output_change() {
    // Regression test for upstream Smithay `set_randr_primary_output` bug where
    // pushing `randr_set_output_primary`'s sequence number into
    // `sequences_to_ignore` without a trailing X11 request caused `X11Wm` to
    // drop all subsequent events from other X11 clients (`should_ignore=true`).
    let opts = Options {
        outputs: &["1280x800@1", "1024x768@1"],
        renderer: Some("pixman"),
        args: &["--with-xwayland"],
        ..Default::default()
    };
    let c = Compositor::start(opts);
    let display = wait_display(&c);

    // Trigger lazy XWayland and wait for X11Wm + RandR outputs to be up.
    let (conn1, screen_num1) = connect_x11(&display);
    let _w1 = create_solid_x11_window(&conn1, screen_num1, 220, 160, 0x3366cc, "before\0BeforePrimary", "BeforePrimary");
    c.wait_window("BeforePrimary");
    drop(conn1);
    c.wait_windows("BeforePrimary unmapped", |ws| ws.iter().all(|w| w.app_id != "BeforePrimary"));

    // Switch primary output twice so `wm.set_randr_primary_output(...)` is the
    // final X11 request sent by X11Wm, then map a fresh X11 client immediately
    // with no intervening Wayland activity.
    c.ok(Request::SetPrimaryOutput { name: "HEADLESS-2".into() });
    c.settle();

    let (conn2, screen_num2) = connect_x11(&display);
    let _w2 = create_solid_x11_window(&conn2, screen_num2, 260, 180, 0x229955, "after1\0AfterPrimary1", "AfterPrimary1");
    let w2 = c.wait_window("AfterPrimary1");
    assert_eq!(w2.title, "AfterPrimary1");

    c.ok(Request::SetPrimaryOutput { name: "HEADLESS-1".into() });
    c.settle();

    let (conn3, screen_num3) = connect_x11(&display);
    let _w3 = create_solid_x11_window(&conn3, screen_num3, 260, 180, 0xcc5533, "after2\0AfterPrimary2", "AfterPrimary2");
    let w3 = c.wait_window("AfterPrimary2");
    assert_eq!(w3.title, "AfterPrimary2");
}

#[test]
fn x11_overlapping_stacking_delivers_clicks_to_top_window() {
    // Regression test for hardware Issue #1: `sync_stacking` must push Aizome's
    // bottom->top stacking order into X11 via `update_stacking_order_upwards`
    // so clicks on the overlap always land on the top X11 window (both orders).
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let root = conn.setup().roots[screen_num].root;
    let net_client_list_stacking = intern(&conn, "_NET_CLIENT_LIST_STACKING");

    let win_a = create_solid_x11_window(&conn, screen_num, 320, 240, 0x3366cc, "stka\0StackA", "StackA");
    let w_a = c.wait_window("StackA");
    let win_b = create_solid_x11_window(&conn, screen_num, 320, 240, 0xcc5533, "stkb\0StackB", "StackB");
    let w_b = c.wait_window("StackB");

    // Place both windows at the exact same rectangle so they completely overlap.
    c.ok(Request::Move { id: Some(w_a.id), x: 200, y: 150 });
    c.ok(Request::Move { id: Some(w_b.id), x: 200, y: 150 });
    c.settle();

    let drain_presses = |conn: &RustConnection| -> Vec<XWindow> {
        let mut hits = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            while let Some(ev) = conn.poll_for_event().unwrap() {
                if let XEvent::ButtonPress(bp) = ev {
                    hits.push(bp.event);
                }
            }
            if !hits.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        hits
    };
    let x11_stacking = |conn: &RustConnection| -> Vec<XWindow> {
        let reply = conn
            .get_property(false, root, net_client_list_stacking, AtomEnum::WINDOW, 0, 64)
            .unwrap()
            .reply()
            .unwrap();
        reply.value32().map(|it| it.collect()).unwrap_or_default()
    };

    // 1) Raise A over B -> click overlap must hit A, and _NET_CLIENT_LIST_STACKING ends with A.
    c.ok(Request::Focus { id: w_a.id });
    c.settle();
    while conn.poll_for_event().unwrap().is_some() {}
    let (cx, cy) = centre(&c.window("StackA").unwrap());
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: cx, y: cy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let hits_a = drain_presses(&conn);
    assert_eq!(hits_a, vec![win_a], "click on overlap with StackA raised must hit StackA, not StackB");
    let stk_a = x11_stacking(&conn);
    assert!(
        stk_a.iter().position(|&w| w == win_b) < stk_a.iter().position(|&w| w == win_a),
        "_NET_CLIENT_LIST_STACKING must be bottom->top with StackA above StackB: {stk_a:?}"
    );

    // 2) Raise B over A -> click overlap must hit B, and _NET_CLIENT_LIST_STACKING ends with B.
    c.ok(Request::Focus { id: w_b.id });
    c.settle();
    while conn.poll_for_event().unwrap().is_some() {}
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: cx + 5.0, y: cy + 5.0 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let hits_b = drain_presses(&conn);
    assert_eq!(hits_b, vec![win_b], "click on overlap with StackB raised must hit StackB, not StackA");
    let stk_b = x11_stacking(&conn);
    assert!(
        stk_b.iter().position(|&w| w == win_a) < stk_b.iter().position(|&w| w == win_b),
        "_NET_CLIENT_LIST_STACKING must be bottom->top with StackB above StackA: {stk_b:?}"
    );
}

#[test]
fn x11_unshown_windows_on_other_desk_and_inactive_tab_do_not_steal_clicks() {
    // Regression test for hardware Issue #6: X11 windows that are not shown
    // (on another Desk or inactive members of a tab group) must be stacked
    // beneath shown X11 windows in X so they never steal clicks.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);

    // Part A: Desk 1 vs Desk 2 at identical geometry.
    let win_d1 = create_solid_x11_window(&conn, screen_num, 320, 240, 0x3366cc, "d1\0DeskOne", "DeskOne");
    let w_d1 = c.wait_window("DeskOne");
    c.ok(Request::Move { id: Some(w_d1.id), x: 220, y: 160 });

    c.ok(Request::AddDesk { name: "Two".into(), folder: None, index: None });
    c.ok(Request::SetDesk { desk: DeskSel::Index(2), output: None });
    c.settle();

    let win_d2 = create_solid_x11_window(&conn, screen_num, 320, 240, 0xcc5533, "d2\0DeskTwo", "DeskTwo");
    let w_d2 = c.wait_window("DeskTwo");
    c.ok(Request::Move { id: Some(w_d2.id), x: 220, y: 160 });
    c.settle();

    // Switch back to Desk 1; DeskTwo is newer (higher in X previously) and unshown.
    c.ok(Request::SetDesk { desk: DeskSel::Index(1), output: None });
    c.settle();
    while conn.poll_for_event().unwrap().is_some() {}

    let (cx, cy) = centre(&c.window("DeskOne").unwrap());
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: cx, y: cy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let mut hit = None;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && hit.is_none() {
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::ButtonPress(bp) = ev {
                hit = Some(bp.event);
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(hit, Some(win_d1), "click on Desk 1 must hit DeskOne, never hidden DeskTwo ({win_d2})");

    // Part B: Tab group — stack DeskTwo onto DeskOne's desk & tab group.
    c.ok(Request::MoveToDesk { id: Some(w_d2.id), desk: DeskSel::Index(1), follow: false });
    c.ok(Request::Stack { a: w_d1.id, b: w_d2.id });
    c.ok(Request::Focus { id: w_d1.id });
    c.settle();
    while conn.poll_for_event().unwrap().is_some() {}

    let (cx, cy) = centre(&c.window("DeskOne").unwrap());
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: cx + 4.0, y: cy + 4.0 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let mut tab_hit = None;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && tab_hit.is_none() {
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::ButtonPress(bp) = ev {
                tab_hit = Some(bp.event);
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(tab_hit, Some(win_d1), "click on active tab DeskOne must not go to inactive tab DeskTwo");

    // Switch active tab to DeskTwo and verify click now lands on DeskTwo.
    c.ok(Request::Focus { id: w_d2.id });
    c.settle();
    while conn.poll_for_event().unwrap().is_some() {}
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: cx - 4.0, y: cy - 4.0 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let mut tab_hit2 = None;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && tab_hit2.is_none() {
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::ButtonPress(bp) = ev {
                tab_hit2 = Some(bp.event);
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(tab_hit2, Some(win_d2), "click on newly active tab DeskTwo must hit DeskTwo");
}

#[test]
fn x11_transient_mapped_before_parent_gets_parented_raised_and_modal_focused() {
    // Regression test for hardware Issue #4 + modal dialog keyboard focus:
    // VLC maps its modal first-run dialog (`WM_TRANSIENT_FOR` main,
    // `_NET_WM_STATE_MODAL`) BEFORE mapping the main window. Once the parent
    // maps, the dialog must acquire `parent = Some(main.id)`, stay stacked
    // above the parent (receiving overlap clicks), and keep keyboard focus.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];
    let net_wm_name = intern(&conn, "_NET_WM_NAME");
    let utf8 = intern(&conn, "UTF8_STRING");
    let net_wm_state = intern(&conn, "_NET_WM_STATE");
    let net_wm_state_modal = intern(&conn, "_NET_WM_STATE_MODAL");
    let net_wm_type = intern(&conn, "_NET_WM_WINDOW_TYPE");
    let net_wm_type_dialog = intern(&conn, "_NET_WM_WINDOW_TYPE_DIALOG");

    // 1) Create parent X11 window WITHOUT mapping it yet.
    let parent_win = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        parent_win,
        screen.root,
        0,
        0,
        500,
        360,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .background_pixel(0x224466)
            .event_mask(EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY | EventMask::BUTTON_PRESS | EventMask::KEY_PRESS),
    )
    .unwrap();
    conn.change_property8(PropMode::REPLACE, parent_win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"mapp\0ModalParent").unwrap();
    conn.change_property8(PropMode::REPLACE, parent_win, net_wm_name, utf8, b"ModalParent").unwrap();
    conn.change_property8(PropMode::REPLACE, parent_win, AtomEnum::WM_NAME, AtomEnum::STRING, b"ModalParent").unwrap();

    // 2) Create and MAP the modal transient dialog BEFORE the parent maps!
    let dialog_win = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        dialog_win,
        screen.root,
        0,
        0,
        300,
        200,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .background_pixel(0xbb4433)
            .event_mask(EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY | EventMask::BUTTON_PRESS | EventMask::KEY_PRESS),
    )
    .unwrap();
    conn.change_property8(PropMode::REPLACE, dialog_win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"mapp\0ModalDialog").unwrap();
    conn.change_property8(PropMode::REPLACE, dialog_win, net_wm_name, utf8, b"ModalDialog").unwrap();
    conn.change_property8(PropMode::REPLACE, dialog_win, AtomEnum::WM_NAME, AtomEnum::STRING, b"ModalDialog").unwrap();
    conn.change_property32(PropMode::REPLACE, dialog_win, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW, &[parent_win]).unwrap();
    conn.change_property32(PropMode::REPLACE, dialog_win, net_wm_state, AtomEnum::ATOM, &[net_wm_state_modal]).unwrap();
    conn.change_property32(PropMode::REPLACE, dialog_win, net_wm_type, AtomEnum::ATOM, &[net_wm_type_dialog]).unwrap();
    conn.map_window(dialog_win).unwrap();
    conn.flush().unwrap();

    let w_dialog_initial = c.wait_window("ModalDialog");
    assert_eq!(w_dialog_initial.parent, None, "before parent maps, parent is not yet known");

    // 3) Now map the parent window.
    conn.map_window(parent_win).unwrap();
    conn.flush().unwrap();

    let w_parent = c.wait_window("ModalParent");
    c.settle();

    let w_dialog = c.window("ModalDialog").expect("ModalDialog still mapped");
    assert_eq!(
        w_dialog.parent,
        Some(w_parent.id),
        "transient mapped before parent must be linked when parent maps"
    );
    assert!(
        w_dialog.focused,
        "modal transient dialog must receive keyboard focus when its parent maps (dialog={w_dialog:?}, parent={w_parent:?})"
    );

    // Move parent directly behind dialog and click the dialog center -> must hit dialog.
    let (dx, dy) = centre(&w_dialog);
    c.ok(Request::Move {
        id: Some(w_parent.id),
        x: (dx as i32 - 200).max(40),
        y: (dy as i32 - 150).max(40),
    });
    c.settle();
    while conn.poll_for_event().unwrap().is_some() {}

    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: dx, y: dy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let mut click_hit = None;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && click_hit.is_none() {
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::ButtonPress(bp) = ev {
                click_hit = Some(bp.event);
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(click_hit, Some(dialog_win), "click on modal dialog over parent must hit dialog, not parent");

    // Trying to focus the modal-blocked parent must keep focus on the modal dialog.
    c.ok(Request::Focus { id: w_parent.id });
    c.settle();
    assert!(
        c.window("ModalDialog").unwrap().focused,
        "focusing modal-blocked parent must redirect focus to its modal dialog"
    );
}

#[test]
fn x11_dnd_wayland_to_x11_recovers_after_reject_echoing_action() {
    // Regression test for hardware Issue #2 (GTK / Chromium partial drop zone):
    // In a single continuous Wayland -> X11 drag, the target rejects the left
    // half, then pointer moves to the right half. The target mimics GTK/Chromium
    // by inspecting `XdndPosition.data[4]` (requested action) and rejecting if
    // it is `NONE`, echoing the requested action only when non-NONE.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);

    let mut wl = WlClient::new(&c, "org.example.dndrecover", 0x3377bb, (220, 220));
    let w_src = c.wait_window("org.example.dndrecover");
    c.ok(Request::Move { id: Some(w_src.id), x: 40, y: 120 });

    let (conn, screen_num) = connect_x11(&display);
    let dst = create_solid_x11_window(&conn, screen_num, 400, 240, 0x338855, "gtkdnd\0GtkDndDst", "GtkDndDst");
    let xdnd_aware = intern(&conn, "XdndAware");
    let xdnd_enter = intern(&conn, "XdndEnter");
    let xdnd_position = intern(&conn, "XdndPosition");
    let xdnd_status = intern(&conn, "XdndStatus");
    let xdnd_drop = intern(&conn, "XdndDrop");
    let xdnd_finished = intern(&conn, "XdndFinished");
    let xdnd_selection = intern(&conn, "XdndSelection");
    let xdnd_action_copy = intern(&conn, "XdndActionCopy");
    let utf8 = intern(&conn, "UTF8_STRING");
    let drop_prop = intern(&conn, "AIZOME_RECOVER_DROP");

    conn.change_property32(PropMode::REPLACE, dst, xdnd_aware, AtomEnum::ATOM, &[5]).unwrap();
    conn.flush().unwrap();
    let w_dst = c.wait_window("GtkDndDst");
    c.ok(Request::Move { id: Some(w_dst.id), x: 360, y: 120 });
    c.settle();

    let w_src = c.window("org.example.dndrecover").unwrap();
    let w_dst = c.window("GtkDndDst").unwrap();
    let mid_x = w_dst.geometry.x + w_dst.geometry.w / 2;
    let left_pt = ((mid_x - 100) as f64, (w_dst.geometry.y + 120) as f64);
    let right_pt = ((mid_x + 100) as f64, (w_dst.geometry.y + 120) as f64);

    let (sx, sy) = centre(&w_src);
    wl.state.button_serial = None;
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: sx, y: sy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while wl.state.button_serial.is_none() && Instant::now() < deadline {
        wl.pump();
    }
    let serial = wl.state.button_serial.expect("button press serial");

    let source = wl.ddm.create_data_source(&wl.qh, ());
    source.offer("text/plain;charset=utf-8".into());
    source.set_actions(wl_data_device_manager::DndAction::Copy);
    wl.dd.start_drag(Some(&source), &wl.surface, None, serial);
    wl.pump();

    // Step 1: Move onto the rejecting left half.
    synth(&c, vec![Synthetic::PointerMotion { x: left_pt.0, y: left_pt.1 }]);

    let mut saw_reject = false;
    let mut moved_right = false;
    let mut saw_right_accept = false;
    let mut released = false;
    let mut got_drop = false;
    let mut dropped_data: Option<String> = None;
    let mut xdnd_source_win = 0u32;
    let mut saw_none_action_on_right = false;

    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        wl.pump();
        for (_mime, fd) in wl.state.send_requests.drain(..) {
            std::thread::spawn(move || {
                let mut f = std::fs::File::from(fd);
                let _ = f.write_all(b"recovered-after-reject");
            });
        }
        while let Some(ev) = conn.poll_for_event().unwrap() {
            match ev {
                XEvent::ClientMessage(cm) if cm.window == dst && cm.type_ == xdnd_enter => {
                    xdnd_source_win = cm.data.as_data32()[0];
                }
                XEvent::ClientMessage(cm) if cm.window == dst && cm.type_ == xdnd_position => {
                    let src_win = cm.data.as_data32()[0];
                    xdnd_source_win = src_win;
                    let packed = cm.data.as_data32()[2];
                    let root_x = ((packed >> 16) as u16 as i16) as i32;
                    let req_action = cm.data.as_data32()[4];
                    if root_x >= mid_x && req_action == x11rb::NONE {
                        saw_none_action_on_right = true;
                    }
                    // GTK/Chromium behavior: accept ONLY on right half AND only when
                    // the bridge actually requests a non-NONE action (echoing it back).
                    let accept = root_x >= mid_x && req_action == xdnd_action_copy;
                    let flags = if accept { 1u32 } else { 0u32 };
                    let action = if accept { req_action } else { x11rb::NONE };
                    let status = ClientMessageEvent::new(32, src_win, xdnd_status, [dst, flags, 0, 0, action]);
                    conn.send_event(false, src_win, EventMask::NO_EVENT, status).unwrap();
                    conn.flush().unwrap();
                    if root_x < mid_x {
                        saw_reject = true;
                    } else if accept {
                        saw_right_accept = true;
                    }
                }
                XEvent::ClientMessage(cm) if cm.window == dst && cm.type_ == xdnd_drop => {
                    got_drop = true;
                    let ts = cm.data.as_data32()[2];
                    conn.convert_selection(dst, xdnd_selection, utf8, drop_prop, ts).unwrap();
                    conn.flush().unwrap();
                }
                XEvent::SelectionNotify(sn) if sn.requestor == dst && sn.selection == xdnd_selection => {
                    let reply = conn.get_property(true, dst, drop_prop, AtomEnum::ANY, 0, 4096).unwrap().reply().unwrap();
                    dropped_data = Some(String::from_utf8_lossy(&reply.value).into_owned());
                    let fin = ClientMessageEvent::new(32, xdnd_source_win, xdnd_finished, [dst, 1, xdnd_action_copy, 0, 0]);
                    conn.send_event(false, xdnd_source_win, EventMask::NO_EVENT, fin).unwrap();
                    conn.flush().unwrap();
                }
                _ => {}
            }
        }
        if saw_reject && !moved_right {
            // Give the bridge time to process the reject before moving into the accepting zone.
            std::thread::sleep(Duration::from_millis(50));
            wl.pump();
            synth(&c, vec![Synthetic::PointerMotion { x: right_pt.0, y: right_pt.1 }]);
            moved_right = true;
        }
        if saw_right_accept && !released {
            std::thread::sleep(Duration::from_millis(50));
            wl.pump();
            synth(&c, vec![Synthetic::PointerButton { button: "left".into(), pressed: false }]);
            released = true;
        }
        if released && dropped_data.is_some() && wl.state.finished {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }

    assert!(saw_reject, "expected initial left-half reject");
    assert!(!saw_none_action_on_right, "XdndPosition after reject must still request Copy, never NONE");
    assert!(saw_right_accept, "target echoing requested action must accept once pointer moves to right half");
    assert!(got_drop, "drop after recovering from reject must deliver XdndDrop");
    assert_eq!(dropped_data.as_deref(), Some("recovered-after-reject"));
    assert!(wl.state.finished && !wl.state.cancelled);
}

#[test]
fn x11_mapped_free_window_can_resize_itself_clamped() {
    // Regression test for hardware Issue #5: a mapped Free (floating) X11 window
    // (e.g. `xterm`, VST3 `onSize`, expanding dialogs) must be allowed to resize
    // itself via ConfigureRequest(width, height), clamped to the usable area,
    // while ignoring client-requested x/y moves.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let win = create_solid_x11_window(&conn, screen_num, 300, 220, 0x4488aa, "selfsz\0SelfResize", "SelfResize");
    let before = c.wait_window("SelfResize");
    c.ok(Request::Move { id: Some(before.id), x: 180, y: 140 });
    c.settle();
    let placed = c.window("SelfResize").unwrap();

    // 1) Reasonable self-resize + attempted x/y teleport to (0, 0):
    //    size must update to 520x340, position must NOT teleport to (0, 0).
    conn.configure_window(
        win,
        &x11rb::protocol::xproto::ConfigureWindowAux::new().x(0).y(0).width(520).height(340),
    )
    .unwrap();
    conn.flush().unwrap();
    c.settle();

    let resized = c.window("SelfResize").unwrap();
    assert_eq!((resized.geometry.w, resized.geometry.h), (520, 340), "Free X11 window must be able to self-resize");
    assert_eq!((resized.geometry.x, resized.geometry.y), (placed.geometry.x, placed.geometry.y), "x/y must stay WM-owned");

    // 2) Oversized self-resize must be clamped to the output's usable area (1280x800).
    conn.configure_window(
        win,
        &x11rb::protocol::xproto::ConfigureWindowAux::new().width(5000).height(4000),
    )
    .unwrap();
    conn.flush().unwrap();
    c.settle();

    let clamped = c.window("SelfResize").unwrap();
    assert!(clamped.geometry.w <= 1280 && clamped.geometry.h <= 800, "self-resize must clamp to usable area: {:?}", clamped.geometry);
    assert!(clamped.geometry.w > 520 && clamped.geometry.h > 340, "clamped resize must still grow toward usable area: {:?}", clamped.geometry);
}

#[test]
fn x11_urgency_hint_and_targets_deduplication() {
    // Regression test for hardware minor findings:
    // 1) Setting `WM_HINTS` `UrgencyHint` on an unfocused X11 window sets `urgent`
    //    without stealing focus.
    // 2) Wayland text clipboard TARGETS reply must not contain duplicate atoms.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);

    let win1 = create_solid_x11_window(&conn, screen_num, 240, 180, 0x3366aa, "urg1\0UrgOne", "UrgOne");
    let w1 = c.wait_window("UrgOne");
    let _win2 = create_solid_x11_window(&conn, screen_num, 240, 180, 0xaa6633, "urg2\0UrgTwo", "UrgTwo");
    let w2 = c.wait_window("UrgTwo");
    c.ok(Request::Focus { id: w2.id });
    c.settle();
    assert!(!c.window("UrgOne").unwrap().focused);

    // Set ICCCM WM_HINTS UrgencyHint (flag bit 8 = 1 << 8 = 256).
    let wm_hints: [u32; 9] = [1 << 8, 1, 1, 0, 0, 0, 0, 0, 0];
    conn.change_property32(PropMode::REPLACE, win1, AtomEnum::WM_HINTS, AtomEnum::WM_HINTS, &wm_hints).unwrap();
    conn.flush().unwrap();
    c.wait_windows("UrgOne marked urgent", |ws| {
        ws.iter().any(|w| w.id == w1.id && w.urgent && !w.focused)
    });
    assert!(c.window("UrgTwo").unwrap().focused, "UrgencyHint must not steal focus");

    // Wayland client advertises overlapping text MIME types (both UTF8_STRING & text/plain;charset=utf-8,
    // plus TEXT & text/plain) -> X11 TARGETS must contain each atom at most once.
    let mut wl = WlClient::new(&c, "org.example.targetsdedup", 0x33aa66, (220, 180));
    let w_wl = c.wait_window("org.example.targetsdedup");
    c.ok(Request::Focus { id: w_wl.id });
    c.settle();

    let (sx, sy) = centre(&c.window("org.example.targetsdedup").unwrap());
    wl.state.button_serial = None;
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: sx, y: sy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while wl.state.button_serial.is_none() && Instant::now() < deadline {
        wl.pump();
    }
    let serial = wl.state.button_serial.expect("click serial");
    let src = wl.ddm.create_data_source(&wl.qh, ());
    src.offer("text/plain;charset=utf-8".into());
    src.offer("UTF8_STRING".into());
    src.offer("text/plain".into());
    src.offer("TEXT".into());
    src.offer("text/plain".into());
    wl.dd.set_selection(Some(&src), serial);
    wl.pump();
    c.settle();

    // Focus an X11 window so X11 clipboard access is allowed, then query TARGETS.
    c.ok(Request::Focus { id: w1.id });
    c.settle();
    let clipboard = intern(&conn, "CLIPBOARD");
    let targets = intern(&conn, "TARGETS");
    let prop = intern(&conn, "AIZOME_TARGETS_OUT");
    conn.convert_selection(win1, clipboard, targets, prop, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();

    let mut atoms_reply: Option<Vec<u32>> = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && atoms_reply.is_none() {
        wl.pump();
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionNotify(sn) = ev
                && sn.requestor == win1
                && sn.selection == clipboard
                && sn.target == targets
            {
                assert_ne!(sn.property, x11rb::NONE, "TARGETS conversion must succeed");
                let reply = conn.get_property(true, win1, prop, AtomEnum::ATOM, 0, 128).unwrap().reply().unwrap();
                atoms_reply = Some(reply.value32().unwrap().collect());
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let atoms = atoms_reply.expect("received TARGETS reply");
    let mut seen = std::collections::HashSet::new();
    for a in &atoms {
        assert!(seen.insert(*a), "TARGETS must not contain duplicate atom {a}: {atoms:?}");
    }
}

#[test]
fn x11_client_audit_logging_is_safe_by_default_and_captures_probes() {
    let my_pid = std::process::id();

    // 1) Default logging (`AIZOME_LOG=info,smithay=warn`):
    //    - Xwayland MUST NOT be passed `-audit` (zero audit overhead for regular users).
    //    - `X11 window manager started` still reports `initial_clients` via a single XRes snapshot.
    //    - No `aizome::xwayland::clients` lines appear.
    {
        let c = Compositor::start(xwayland_opts(&[]));
        let display = wait_display(&c);
        let (_conn, _screen_num) = connect_x11(&display);

        let deadline = Instant::now() + Duration::from_secs(10);
        while !strip_ansi(&c.log_text()).contains("X11 window manager started") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let xw_pids = find_xwayland_children(c.pid());
        assert_eq!(xw_pids.len(), 1, "expected Xwayland child");
        let cmdline = std::fs::read(format!("/proc/{}/cmdline", xw_pids[0])).unwrap();
        let args: Vec<String> = cmdline
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        assert!(!args.iter().any(|a| a == "-audit"), "default mode must NOT pass -audit to Xwayland: {args:?}");

        let log = strip_ansi(&c.log_text());
        assert!(log.contains("initial_clients="), "startup log should include initial_clients snapshot:\n{log}");
        assert!(
            log.contains(&format!("({my_pid})")),
            "initial_clients should identify the connecting X11 client pid={my_pid}:\n{log}"
        );
        assert!(
            !log.contains("Xwayland("),
            "initial_clients must filter out Xwayland's own internal server client:\n{log}"
        );
        assert!(
            !log.contains("aizome::xwayland::clients"),
            "default mode must not emit per-client audit logs:\n{log}"
        );
    }

    // 2) Opt-in audit mode (`AIZOME_LOG=info,smithay=warn,aizome::xwayland::clients=debug`):
    //    - Xwayland IS passed `-audit 4`.
    //    - Even a windowless probe (connect + immediate drop) emits structured
    //      connect (`first=true`, pid) and disconnect (`active_clients=0`) entries.
    {
        let opts = Options {
            outputs: &["1280x800@1"],
            renderer: Some("pixman"),
            args: &["--with-xwayland"],
            env: &[("AIZOME_LOG", "info,smithay=warn,aizome::xwayland::clients=debug")],
            ..Default::default()
        };
        let c = Compositor::start(opts);
        let display = wait_display(&c);
        {
            let (_conn, _screen_num) = connect_x11(&display);
            // Windowless probe: drop immediately after X11 handshake.
        }

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut saw_connect = false;
        let mut saw_disconnect = false;
        while Instant::now() < deadline {
            let log = strip_ansi(&c.log_text());
            saw_connect = log.contains("aizome::xwayland::clients")
                && log.contains("X11 client connected")
                && log.contains("first=true")
                && log.contains(&format!("pid={my_pid}"));
            saw_disconnect = log.contains("aizome::xwayland::clients")
                && log.contains("X11 client disconnected")
                && log.contains(&format!("pid={my_pid}"))
                && log.contains("active_clients=0");
            if saw_connect && saw_disconnect {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let xw_pids = find_xwayland_children(c.pid());
        assert_eq!(xw_pids.len(), 1, "expected Xwayland child");
        let cmdline = std::fs::read(format!("/proc/{}/cmdline", xw_pids[0])).unwrap();
        let args: Vec<String> = cmdline
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        assert!(args.windows(2).any(|w| w == ["-audit", "4"]), "audit mode must pass `-audit 4` to Xwayland: {args:?}");

        let log = strip_ansi(&c.log_text());
        assert!(saw_connect, "expected first external X11 client connect audit line for pid={my_pid}:\n{log}");
        assert!(saw_disconnect, "expected X11 client disconnect audit line with active_clients=0:\n{log}");
    }
}

/// Reads `(rss_kib, pss_kib)` from `/proc/<pid>/smaps_rollup` (falls back to `status` VmRSS).
fn proc_mem_kib(pid: u32) -> (u64, u64) {
    if let Ok(text) = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")) {
        let mut rss = 0u64;
        let mut pss = 0u64;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("Rss:") {
                rss = rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("Pss:") {
                pss = rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
            }
        }
        return (rss, pss);
    }
    (0, 0)
}

fn median_f64(vals: &mut [f64]) -> f64 {
    vals.sort_by(|a, b| a.total_cmp(b));
    let n = vals.len();
    if n % 2 == 1 { vals[n / 2] } else { (vals[n / 2 - 1] + vals[n / 2]) / 2.0 }
}

/// Evaluates startup latency, first-X11-window map latency, and RSS/PSS memory
/// across `--no-xwayland`, lazy socket-activated XWayland (default), and
/// `--eager-xwayland`. Run via:
/// `cargo test -p aizome-comp --test xwayland bench_lazy_vs_eager_xwayland -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_lazy_vs_eager_xwayland() {
    const TRIALS: usize = 5;

    #[derive(Default)]
    struct Stats {
        ipc_ready_ms: Vec<f64>,
        xw_ready_ms: Vec<f64>,
        idle_az_pss_mib: Vec<f64>,
        idle_xw_pss_mib: Vec<f64>,
        idle_xw_rss_mib: Vec<f64>,
        first_x11_map_ms: Vec<f64>,
        second_x11_map_ms: Vec<f64>,
        active_xw_pss_mib: Vec<f64>,
        active_xw_rss_mib: Vec<f64>,
    }

    let mut baseline = Stats::default();
    let mut lazy = Stats::default();
    let mut eager = Stats::default();

    // 1. Baseline (--no-xwayland)
    for _ in 0..TRIALS {
        let t0 = Instant::now();
        let c = Compositor::start(Options { outputs: &["1280x800@1"], renderer: Some("pixman"), ..Default::default() });
        baseline.ipc_ready_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        c.settle();
        let (_, az_pss) = proc_mem_kib(c.pid());
        baseline.idle_az_pss_mib.push(az_pss as f64 / 1024.0);
        assert!(find_xwayland_children(c.pid()).is_empty());
    }

    // 2. Lazy socket-activated (default)
    for _ in 0..TRIALS {
        let t0 = Instant::now();
        let c = Compositor::start(xwayland_opts(&[]));
        lazy.ipc_ready_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        let display = wait_display(&c);
        c.settle();
        let (_, az_pss) = proc_mem_kib(c.pid());
        lazy.idle_az_pss_mib.push(az_pss as f64 / 1024.0);
        assert!(find_xwayland_children(c.pid()).is_empty(), "lazy mode must not spawn Xwayland while idle");
        lazy.idle_xw_pss_mib.push(0.0);
        lazy.idle_xw_rss_mib.push(0.0);

        // Cold first X11 window (triggers socket activation + Xwayland + X11Wm startup)
        let t_first = Instant::now();
        let (conn, screen_num) = connect_x11(&display);
        let _w1 = create_solid_x11_window(&conn, screen_num, 300, 200, 0x3366cc, "b1\0Bench1", "Bench1");
        c.wait_window("Bench1");
        lazy.first_x11_map_ms.push(t_first.elapsed().as_secs_f64() * 1000.0);

        // Warm second X11 window (Xwayland already running)
        let t_second = Instant::now();
        let _w2 = create_solid_x11_window(&conn, screen_num, 260, 180, 0xcc6633, "b2\0Bench2", "Bench2");
        c.wait_window("Bench2");
        lazy.second_x11_map_ms.push(t_second.elapsed().as_secs_f64() * 1000.0);

        let xw_pids = find_xwayland_children(c.pid());
        assert_eq!(xw_pids.len(), 1);
        let (xw_rss, xw_pss) = proc_mem_kib(xw_pids[0]);
        lazy.active_xw_rss_mib.push(xw_rss as f64 / 1024.0);
        lazy.active_xw_pss_mib.push(xw_pss as f64 / 1024.0);
    }

    // 3. Eager (--eager-xwayland)
    for _ in 0..TRIALS {
        let t0 = Instant::now();
        let c = Compositor::start(xwayland_opts(&["--eager-xwayland"]));
        eager.ipc_ready_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        let display = wait_display(&c);
        // Wait until eager X11Wm logs started.
        let deadline = Instant::now() + Duration::from_secs(10);
        while !strip_ansi(&c.log_text()).contains("X11 window manager started") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        eager.xw_ready_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        c.settle();

        let (_, az_pss) = proc_mem_kib(c.pid());
        eager.idle_az_pss_mib.push(az_pss as f64 / 1024.0);
        let xw_pids = find_xwayland_children(c.pid());
        assert_eq!(xw_pids.len(), 1, "eager mode must spawn Xwayland upfront");
        let (xw_rss, xw_pss) = proc_mem_kib(xw_pids[0]);
        eager.idle_xw_rss_mib.push(xw_rss as f64 / 1024.0);
        eager.idle_xw_pss_mib.push(xw_pss as f64 / 1024.0);

        // First X11 window (Xwayland already warm)
        let t_first = Instant::now();
        let (conn, screen_num) = connect_x11(&display);
        let _w1 = create_solid_x11_window(&conn, screen_num, 300, 200, 0x3366cc, "b1\0Bench1", "Bench1");
        c.wait_window("Bench1");
        eager.first_x11_map_ms.push(t_first.elapsed().as_secs_f64() * 1000.0);

        // Second X11 window
        let t_second = Instant::now();
        let _w2 = create_solid_x11_window(&conn, screen_num, 260, 180, 0xcc6633, "b2\0Bench2", "Bench2");
        c.wait_window("Bench2");
        eager.second_x11_map_ms.push(t_second.elapsed().as_secs_f64() * 1000.0);

        let (xw_rss2, xw_pss2) = proc_mem_kib(xw_pids[0]);
        eager.active_xw_rss_mib.push(xw_rss2 as f64 / 1024.0);
        eager.active_xw_pss_mib.push(xw_pss2 as f64 / 1024.0);
    }

    println!("\n=== XWayland Startup & Memory Benchmark ({TRIALS} trials, headless pixman) ===");
    println!(
        "Baseline (--no-xwayland): IPC ready = {:.1} ms | aizome idle PSS = {:.2} MiB | Xwayland idle = 0.00 MiB",
        median_f64(&mut baseline.ipc_ready_ms),
        median_f64(&mut baseline.idle_az_pss_mib),
    );
    println!(
        "Lazy (socket-activated):  IPC ready = {:.1} ms | aizome idle PSS = {:.2} MiB | Xwayland idle = 0.00 MiB | 1st X11 map (cold) = {:.1} ms | 2nd X11 map (warm) = {:.1} ms | Xwayland active PSS/RSS = {:.2}/{:.2} MiB",
        median_f64(&mut lazy.ipc_ready_ms),
        median_f64(&mut lazy.idle_az_pss_mib),
        median_f64(&mut lazy.first_x11_map_ms),
        median_f64(&mut lazy.second_x11_map_ms),
        median_f64(&mut lazy.active_xw_pss_mib),
        median_f64(&mut lazy.active_xw_rss_mib),
    );
    println!(
        "Eager (--eager-xwayland): IPC ready = {:.1} ms | Xwayland ready = {:.1} ms | aizome idle PSS = {:.2} MiB | Xwayland idle PSS/RSS = {:.2}/{:.2} MiB | 1st X11 map (warm) = {:.1} ms | 2nd X11 map = {:.1} ms | Xwayland active PSS/RSS = {:.2}/{:.2} MiB",
        median_f64(&mut eager.ipc_ready_ms),
        median_f64(&mut eager.xw_ready_ms),
        median_f64(&mut eager.idle_az_pss_mib),
        median_f64(&mut eager.idle_xw_pss_mib),
        median_f64(&mut eager.idle_xw_rss_mib),
        median_f64(&mut eager.first_x11_map_ms),
        median_f64(&mut eager.second_x11_map_ms),
        median_f64(&mut eager.active_xw_pss_mib),
        median_f64(&mut eager.active_xw_rss_mib),
    );
}

#[test]
fn x11_incr_owner_death_unblocks_wayland_paste() {
    // Regression test for hardware Issue #7: if an X11 clipboard owner starts an
    // INCR transfer and dies mid-stream without sending the 0-byte terminator,
    // the in-flight Wayland paste fd must close with EOF promptly rather than
    // hanging forever.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);

    let mut wl = WlClient::new(&c, "org.example.incrdeath", 0x336699, (240, 180));
    let w_wl = c.wait_window("org.example.incrdeath");

    let (conn, screen_num) = connect_x11(&display);
    let owner = create_solid_x11_window(&conn, screen_num, 220, 160, 0x996633, "incrowner\0IncrOwner", "IncrOwner");
    let _w_x11 = c.wait_window("IncrOwner");

    let clipboard = intern(&conn, "CLIPBOARD");
    let targets = intern(&conn, "TARGETS");
    let utf8 = intern(&conn, "UTF8_STRING");
    let incr = intern(&conn, "INCR");

    conn.set_selection_owner(owner, clipboard, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();

    // Focus the Wayland client so it receives the selection offer.
    c.ok(Request::Focus { id: w_wl.id });
    c.settle();

    // Serve TARGETS -> UTF8_STRING until the Wayland client gets the offer.
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        wl.pump();
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionRequest(req) = ev
                && req.selection == clipboard
                && req.target == targets
            {
                let prop = if req.property == x11rb::NONE { req.target } else { req.property };
                conn.change_property32(PropMode::REPLACE, req.requestor, prop, AtomEnum::ATOM, &[targets, utf8])
                    .unwrap();
                let notify = x11rb::protocol::xproto::SelectionNotifyEvent {
                    response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: req.time,
                    requestor: req.requestor,
                    selection: req.selection,
                    target: req.target,
                    property: prop,
                };
                conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify).unwrap();
                conn.flush().unwrap();
            }
        }
        if wl.state.selection_offer.is_some() && wl.state.selection_mimes.iter().any(|m| m == "text/plain;charset=utf-8")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let offer = wl.state.selection_offer.clone().expect("Wayland selection offer");

    // Start a Wayland paste; spawn reader thread to wait for EOF.
    let (mut reader, writer) = os_pipe_pair();
    offer.receive("text/plain;charset=utf-8".into(), writer.as_fd());
    drop(writer);
    wl.pump();

    let paste_done = Arc::new(Mutex::new(None::<Vec<u8>>));
    let paste_done_bg = paste_done.clone();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        *paste_done_bg.lock().unwrap() = Some(buf);
    });

    // Respond to the data SelectionRequest with INCR, then write one chunk and
    // abruptly drop the X11 connection (simulating owner crash mid-INCR).
    let mut incr_started = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !incr_started {
        wl.pump();
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionRequest(req) = ev
                && req.selection == clipboard
                && req.target == utf8
            {
                let prop = if req.property == x11rb::NONE { req.target } else { req.property };
                conn.change_property32(PropMode::REPLACE, req.requestor, prop, incr, &[131072]).unwrap();
                let notify = x11rb::protocol::xproto::SelectionNotifyEvent {
                    response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: req.time,
                    requestor: req.requestor,
                    selection: req.selection,
                    target: req.target,
                    property: prop,
                };
                conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify).unwrap();
                conn.flush().unwrap();
                // Wait briefly for compositor to delete the INCR property, write one chunk, then crash.
                std::thread::sleep(Duration::from_millis(80));
                conn.change_property8(PropMode::REPLACE, req.requestor, prop, utf8, b"partial-chunk-before-crash")
                    .unwrap();
                conn.flush().unwrap();
                incr_started = true;
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(incr_started, "expected X11 owner to receive SelectionRequest and start INCR");

    // Kill the X11 owner connection mid-INCR (no 0-byte terminator ever sent).
    drop(conn);

    // Wayland paste must unblock with EOF well under 3 s (not hang indefinitely).
    let deadline = Instant::now() + Duration::from_secs(3);
    while paste_done.lock().unwrap().is_none() && Instant::now() < deadline {
        wl.pump();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        paste_done.lock().unwrap().is_some(),
        "Wayland paste fd must close with EOF promptly when X11 INCR owner dies"
    );
}

#[test]
fn wayland_stalled_clipboard_source_times_out_for_x11() {
    // Regression test for hardware Issue #8: a Wayland clipboard source that
    // accepts send() but never writes or closes the pipe must time out and yield
    // a refusing SelectionNotify(property=NONE) to the X11 requestor.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);

    let mut wl = WlClient::new(&c, "org.example.stalledsrc", 0x558833, (220, 180));
    let w_wl = c.wait_window("org.example.stalledsrc");
    c.ok(Request::Focus { id: w_wl.id });
    c.settle();

    let (sx, sy) = centre(&c.window("org.example.stalledsrc").unwrap());
    wl.state.button_serial = None;
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: sx, y: sy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while wl.state.button_serial.is_none() && Instant::now() < deadline {
        wl.pump();
    }
    let serial = wl.state.button_serial.expect("click serial");
    let src = wl.ddm.create_data_source(&wl.qh, ());
    src.offer("text/plain;charset=utf-8".into());
    wl.dd.set_selection(Some(&src), serial);
    wl.pump();
    c.settle();

    let (conn, screen_num) = connect_x11(&display);
    let dst = create_solid_x11_window(&conn, screen_num, 220, 160, 0x335588, "stalldst\0StallDst", "StallDst");
    let w_dst = c.wait_window("StallDst");
    c.ok(Request::Focus { id: w_dst.id });
    c.settle();

    let clipboard = intern(&conn, "CLIPBOARD");
    let utf8 = intern(&conn, "UTF8_STRING");
    let prop = intern(&conn, "AIZOME_STALL_OUT");
    conn.convert_selection(dst, clipboard, utf8, prop, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();

    // Hold onto the received send fd without ever writing or closing it.
    let mut held_fds = Vec::new();
    let mut got_refusal = false;
    let deadline = Instant::now() + Duration::from_secs(14);
    while Instant::now() < deadline && !got_refusal {
        wl.pump();
        held_fds.extend(wl.state.send_requests.drain(..));
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionNotify(sn) = ev
                && sn.requestor == dst
                && sn.selection == clipboard
                && sn.target == utf8
            {
                assert_eq!(sn.property, x11rb::NONE, "stalled Wayland source must time out with property=NONE");
                got_refusal = true;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!held_fds.is_empty(), "Wayland source must have received send() request");
    assert!(got_refusal, "X11 requestor must receive refusing SelectionNotify after idle timeout");
}

#[test]
fn x11_keyboard_grab_releases_immediately_on_xungrabkeyboard() {
    // Regression test for hardware Issue #9: XUngrabKeyboard destroys
    // zwp_xwayland_keyboard_grab_v1 and must immediately clear Aizome's
    // keyboard grab without requiring a subsequent keystroke.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let win = create_solid_x11_window(&conn, screen_num, 260, 180, 0x6644aa, "kbgrab\0KbGrab", "KbGrab");
    let w = c.wait_window("KbGrab");
    c.ok(Request::Focus { id: w.id });
    c.settle();

    let input_state = |c: &Compositor| -> aizome_ipc::InputState {
        match c.request(Request::InputState) {
            aizome_ipc::Response::InputState { state } => state,
            other => panic!("unexpected InputState response: {other:?}"),
        }
    };
    assert!(!input_state(&c).keyboard_grab, "keyboard should not be grabbed initially");

    conn.grab_keyboard(
        false,
        win,
        x11rb::CURRENT_TIME,
        x11rb::protocol::xproto::GrabMode::ASYNC,
        x11rb::protocol::xproto::GrabMode::ASYNC,
    )
    .unwrap()
    .reply()
    .unwrap();
    conn.flush().unwrap();

    let deadline = Instant::now() + Duration::from_secs(4);
    while !input_state(&c).keyboard_grab && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(input_state(&c).keyboard_grab, "XGrabKeyboard on focused X11 window must install keyboard grab");

    // Ungrab while keeping the X11 window alive and focused — grab must clear immediately.
    conn.ungrab_keyboard(x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();

    let deadline = Instant::now() + Duration::from_secs(4);
    while input_state(&c).keyboard_grab && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!input_state(&c).keyboard_grab, "XUngrabKeyboard must immediately release keyboard grab");
}

#[test]
fn x11_dnd_cancel_via_xdnd_leave_does_not_drop_on_wayland() {
    // Regression test for hardware Issue #10: when an X11 drag source cancels
    // over a Wayland target (e.g. Escape -> XdndLeave while button still held),
    // the Wayland target must receive leave and must NOT receive a drop on
    // subsequent button release.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);

    let (conn, screen_num) = connect_x11(&display);
    let src = create_solid_x11_window(&conn, screen_num, 260, 200, 0xaa4455, "dndsrc\0DndCancelSrc", "DndCancelSrc");
    let w_src = c.wait_window("DndCancelSrc");
    c.ok(Request::Move { id: Some(w_src.id), x: 40, y: 100 });

    let mut wl = WlClient::new(&c, "org.example.dndcancel", 0x44aa55, (300, 220));
    wl.state.auto_accept_mime = Some("text/plain".into());
    let w_wl = c.wait_window("org.example.dndcancel");
    c.ok(Request::Move { id: Some(w_wl.id), x: 380, y: 100 });
    c.settle();

    let w_src = c.window("DndCancelSrc").unwrap();
    let w_wl = c.window("org.example.dndcancel").unwrap();
    let (sx, sy) = centre(&w_src);
    let (tx, ty) = centre(&w_wl);

    let xdnd_selection = intern(&conn, "XdndSelection");
    let xdnd_enter = intern(&conn, "XdndEnter");
    let xdnd_position = intern(&conn, "XdndPosition");
    let xdnd_leave = intern(&conn, "XdndLeave");
    let xdnd_status = intern(&conn, "XdndStatus");
    let xdnd_action_copy = intern(&conn, "XdndActionCopy");
    let xdnd_aware = intern(&conn, "XdndAware");
    let literal_text_plain = intern(&conn, "text/plain");
    let root = conn.setup().roots[screen_num].root;

    // Press left button on X11 source, claim XdndSelection, move onto Wayland target.
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: sx, y: sy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
        ],
    );
    c.settle();
    conn.set_selection_owner(src, xdnd_selection, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();
    std::thread::sleep(Duration::from_millis(80));
    synth(&c, vec![Synthetic::PointerMotion { x: tx, y: ty }]);

    // Locate Smithay's mapped XdndAware proxy window on the root.
    let mut proxy_win = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while proxy_win.is_none() && Instant::now() < deadline {
        wl.pump();
        let tree = conn.query_tree(root).unwrap().reply().unwrap();
        for &child in tree.children.iter().rev() {
            if child == src {
                continue;
            }
            if let Ok(Some(prop)) = conn.get_property(false, child, xdnd_aware, AtomEnum::ATOM, 0, 1).unwrap().reply_unchecked()
                && prop.value_len > 0
            {
                let attrs = conn.get_window_attributes(child).unwrap().reply().unwrap();
                if attrs.override_redirect && attrs.map_state == x11rb::protocol::xproto::MapState::VIEWABLE {
                    proxy_win = Some(child);
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let proxy = proxy_win.expect("Smithay XDND proxy window");

    // Send XdndEnter (offering literal `text/plain`) + XdndPosition to enter the Wayland target.
    let enter = ClientMessageEvent::new(32, proxy, xdnd_enter, [src, 5 << 24, literal_text_plain, 0, 0]);
    conn.send_event(false, proxy, EventMask::NO_EVENT, enter).unwrap();
    let packed_pos = (((tx as i32) as u32) << 16) | (((ty as i32) as u32) & 0xffff);
    let pos = ClientMessageEvent::new(32, proxy, xdnd_position, [src, 0, packed_pos, x11rb::CURRENT_TIME, xdnd_action_copy]);
    conn.send_event(false, proxy, EventMask::NO_EVENT, pos).unwrap();
    conn.flush().unwrap();

    let mut saw_status = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while (!wl.state.dnd_entered || !saw_status) && Instant::now() < deadline {
        wl.pump();
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::ClientMessage(cm) = ev && cm.type_ == xdnd_status {
                saw_status = true;
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(wl.state.dnd_entered, "Wayland target must enter drag before cancel");
    assert!(!wl.state.dnd_left, "Wayland target must not have left yet");

    // Cancel drag like GTK Escape: send XdndLeave while mouse button is STILL held.
    let leave = ClientMessageEvent::new(32, proxy, xdnd_leave, [src, 0, 0, 0, 0]);
    conn.send_event(false, proxy, EventMask::NO_EVENT, leave).unwrap();
    conn.flush().unwrap();

    let deadline = Instant::now() + Duration::from_secs(4);
    while !wl.state.dnd_left && Instant::now() < deadline {
        wl.pump();
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(wl.state.dnd_left, "XdndLeave cancel must send wl_data_device.leave immediately");

    // Now release the mouse button — must NOT drop!
    synth(&c, vec![Synthetic::PointerButton { button: "left".into(), pressed: false }]);
    c.settle();
    for _ in 0..10 {
        wl.pump();
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(!wl.state.dnd_dropped, "cancelled X11->Wayland drag must NOT drop on button release");
}

#[test]
fn x11_normal_hints_clamp_on_map_and_fixed_size_update() {
    // Regression test for hardware Issue #11:
    // 1) WM_NORMAL_HINTS min_size is enforced at initial map.
    // 2) Updating WM_NORMAL_HINTS to min == max resizes a Free window (e.g. Serum 2
    //    plugin editor resized by its internal corner) without needing a ConfigureRequest.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];

    // Part A: create window smaller than PMinSize before mapping.
    let win_a = conn.generate_id().unwrap();
    conn.create_window(
        x11rb::COPY_FROM_PARENT as u8,
        win_a,
        screen.root,
        0,
        0,
        120,
        90,
        0,
        x11rb::protocol::xproto::WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &x11rb::protocol::xproto::CreateWindowAux::new()
            .background_pixel(0x336699)
            .event_mask(EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY),
    )
    .unwrap();
    conn.change_property8(PropMode::REPLACE, win_a, AtomEnum::WM_CLASS, AtomEnum::STRING, b"hintmap\0HintMap")
        .unwrap();
    conn.change_property8(PropMode::REPLACE, win_a, AtomEnum::WM_NAME, AtomEnum::STRING, b"HintMap")
        .unwrap();
    // XSizeHints: flags = PMinSize (1 << 4), min_width = 320, min_height = 240.
    let mut hints = [0u32; 18];
    hints[0] = 1 << 4;
    hints[5] = 320;
    hints[6] = 240;
    conn.change_property32(PropMode::REPLACE, win_a, AtomEnum::WM_NORMAL_HINTS, AtomEnum::WM_SIZE_HINTS, &hints)
        .unwrap();
    conn.map_window(win_a).unwrap();
    conn.flush().unwrap();

    let w_a = c.wait_window("HintMap");
    assert!(
        w_a.geometry.w >= 320 && w_a.geometry.h >= 240,
        "initial map must honor WM_NORMAL_HINTS min_size (expected >= 320x240, got {:?})",
        w_a.geometry
    );

    // Part B: map a larger Free window, then shrink via WM_NORMAL_HINTS min == max only.
    let win_b = create_solid_x11_window(&conn, screen_num, 600, 420, 0x448866, "hintfix\0HintFix", "HintFix");
    let _w_b = c.wait_window("HintFix");
    c.settle();

    // XSizeHints: flags = PMinSize (1 << 4) | PMaxSize (1 << 5), min = max = 420x300.
    let mut fixed = [0u32; 18];
    fixed[0] = (1 << 4) | (1 << 5);
    fixed[5] = 420;
    fixed[6] = 300;
    fixed[7] = 420;
    fixed[8] = 300;
    conn.change_property32(PropMode::REPLACE, win_b, AtomEnum::WM_NORMAL_HINTS, AtomEnum::WM_SIZE_HINTS, &fixed)
        .unwrap();
    conn.flush().unwrap();

    c.wait_windows("HintFix resized via WM_NORMAL_HINTS", |ws| {
        ws.iter().any(|w| w.title == "HintFix" && w.geometry.w == 420 && w.geometry.h == 300)
    });
}

#[test]
fn x11_literal_text_plain_clipboard_and_targets_filtering() {
    // Regression test for hardware Issue #12 + GTK3 TARGETS minor deficiency:
    // - X11 owner offering ONLY literal `text/plain` (not `TEXT`) plus control
    //   atoms `MULTIPLE`, `SAVE_TARGETS`, `DELETE` and duplicates must advertise
    //   deduplicated `text/plain` without control atoms on Wayland, and Wayland
    //   pastes must ask for literal `text/plain` (not `TEXT`) and receive the payload.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);

    let mut wl = WlClient::new(&c, "org.example.literalmime", 0x3377aa, (240, 180));
    let w_wl = c.wait_window("org.example.literalmime");

    let (conn, screen_num) = connect_x11(&display);
    let owner = create_solid_x11_window(&conn, screen_num, 220, 160, 0xaa7733, "litown\0LitOwner", "LitOwner");
    let _w_x11 = c.wait_window("LitOwner");

    let clipboard = intern(&conn, "CLIPBOARD");
    let targets = intern(&conn, "TARGETS");
    let timestamp = intern(&conn, "TIMESTAMP");
    let multiple = intern(&conn, "MULTIPLE");
    let save_targets = intern(&conn, "SAVE_TARGETS");
    let delete = intern(&conn, "DELETE");
    let literal_text_plain = intern(&conn, "text/plain");
    let text_atom = intern(&conn, "TEXT");

    conn.set_selection_owner(owner, clipboard, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();
    c.ok(Request::Focus { id: w_wl.id });
    c.settle();

    let offered_targets = [
        targets,
        timestamp,
        multiple,
        save_targets,
        delete,
        literal_text_plain,
        literal_text_plain,
    ];
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        wl.pump();
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionRequest(req) = ev
                && req.selection == clipboard
                && req.target == targets
            {
                let prop = if req.property == x11rb::NONE { req.target } else { req.property };
                conn.change_property32(PropMode::REPLACE, req.requestor, prop, AtomEnum::ATOM, &offered_targets)
                    .unwrap();
                let notify = x11rb::protocol::xproto::SelectionNotifyEvent {
                    response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: req.time,
                    requestor: req.requestor,
                    selection: req.selection,
                    target: req.target,
                    property: prop,
                };
                conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify).unwrap();
                conn.flush().unwrap();
            }
        }
        if wl.state.selection_offer.is_some() && !wl.state.selection_mimes.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }

    assert_eq!(
        wl.state.selection_mimes,
        vec!["text/plain".to_string()],
        "Wayland offer must filter MULTIPLE/SAVE_TARGETS/DELETE and deduplicate text/plain"
    );

    let offer = wl.state.selection_offer.clone().expect("selection offer");
    let (mut reader, writer) = os_pipe_pair();
    offer.receive("text/plain".into(), writer.as_fd());
    drop(writer);
    wl.pump();

    let received = Arc::new(Mutex::new(None::<Vec<u8>>));
    let received_bg = received.clone();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        *received_bg.lock().unwrap() = Some(buf);
    });

    let mut requested_target = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while received.lock().unwrap().is_none() && Instant::now() < deadline {
        wl.pump();
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionRequest(req) = ev
                && req.selection == clipboard
                && req.target != targets
            {
                requested_target = Some(req.target);
                let prop = if req.property == x11rb::NONE { req.target } else { req.property };
                let ok = req.target == literal_text_plain;
                if ok {
                    conn.change_property8(
                        PropMode::REPLACE,
                        req.requestor,
                        prop,
                        literal_text_plain,
                        b"literal-text-plain-ok",
                    )
                    .unwrap();
                }
                let notify = x11rb::protocol::xproto::SelectionNotifyEvent {
                    response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: req.time,
                    requestor: req.requestor,
                    selection: req.selection,
                    target: req.target,
                    property: if ok { prop } else { x11rb::NONE },
                };
                conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify).unwrap();
                conn.flush().unwrap();
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(
        requested_target,
        Some(literal_text_plain),
        "must request offered literal text/plain atom ({literal_text_plain}), not TEXT ({text_atom})"
    );
    assert_eq!(received.lock().unwrap().as_deref(), Some(b"literal-text-plain-ok".as_slice()));
}

#[test]
fn x11_cursor_xsettings_resources_and_ewmh_states() {
    // Regression test for cursor/XSETTINGS/RESOURCE_MANAGER publishing,
    // pre-map MAXIMIZED, ABOVE/STICKY states (pre-map & runtime),
    // _NET_MOVERESIZE_WINDOW, and borderless SPLASH windows.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;

    // 1) Wait for lazy X11Wm startup to publish RESOURCE_MANAGER (Xft.dpi, Xcursor.theme, Xcursor.size).
    let mut rm = String::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let rm_reply = conn
            .get_property(false, root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, 0, 64 * 1024)
            .unwrap()
            .reply()
            .unwrap();
        rm = String::from_utf8_lossy(&rm_reply.value).into_owned();
        if rm.contains("Xft.dpi:") {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(rm.contains("Xft.dpi:\t96"), "RESOURCE_MANAGER missing Xft.dpi: {rm:?}");
    assert!(rm.contains("Xcursor.theme:\t"), "RESOURCE_MANAGER missing Xcursor.theme: {rm:?}");
    assert!(rm.contains("Xcursor.size:\t"), "RESOURCE_MANAGER missing Xcursor.size: {rm:?}");

    // 2) Check _XSETTINGS_SETTINGS carries cursor, theme, font, and Xft keys.
    let xsettings_s0 = intern(&conn, "_XSETTINGS_S0");
    let xsettings_prop = intern(&conn, "_XSETTINGS_SETTINGS");
    let xsettings_win = conn.get_selection_owner(xsettings_s0).unwrap().reply().unwrap().owner;
    assert_ne!(xsettings_win, x11rb::NONE, "_XSETTINGS_S0 owner must exist");
    let xs_reply = conn
        .get_property(false, xsettings_win, xsettings_prop, xsettings_prop, 0, 64 * 1024)
        .unwrap()
        .reply()
        .unwrap();
    let xs_text = String::from_utf8_lossy(&xs_reply.value);
    for key in [
        "Gtk/CursorThemeName",
        "Gtk/CursorThemeSize",
        "Net/ThemeName",
        "Net/DoubleClickTime",
        "Net/DoubleClickDistance",
        "Net/DndDragThreshold",
        "Gtk/FontName",
        "Xft/Antialias",
    ] {
        assert!(xs_text.contains(key), "XSETTINGS missing {key}");
    }

    let net_wm_state = intern(&conn, "_NET_WM_STATE");
    let max_h = intern(&conn, "_NET_WM_STATE_MAXIMIZED_HORZ");
    let max_v = intern(&conn, "_NET_WM_STATE_MAXIMIZED_VERT");
    let above = intern(&conn, "_NET_WM_STATE_ABOVE");
    let sticky = intern(&conn, "_NET_WM_STATE_STICKY");
    let moveresize_window = intern(&conn, "_NET_MOVERESIZE_WINDOW");
    let wm_window_type = intern(&conn, "_NET_WM_WINDOW_TYPE");
    let wm_type_splash = intern(&conn, "_NET_WM_WINDOW_TYPE_SPLASH");

    // 3) Pre-map MAXIMIZED_HORZ + MAXIMIZED_VERT must open maximized (Fill).
    let win_max = conn.generate_id().unwrap();
    conn.create_window(
        x11rb::COPY_FROM_PARENT as u8,
        win_max,
        root,
        0,
        0,
        300,
        200,
        0,
        x11rb::protocol::xproto::WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &x11rb::protocol::xproto::CreateWindowAux::new().background_pixel(0x224488),
    )
    .unwrap();
    conn.change_property8(PropMode::REPLACE, win_max, AtomEnum::WM_CLASS, AtomEnum::STRING, b"premax\0PreMax")
        .unwrap();
    conn.change_property8(PropMode::REPLACE, win_max, AtomEnum::WM_NAME, AtomEnum::STRING, b"PreMax")
        .unwrap();
    conn.change_property32(PropMode::REPLACE, win_max, net_wm_state, AtomEnum::ATOM, &[max_h, max_v])
        .unwrap();
    conn.map_window(win_max).unwrap();
    conn.flush().unwrap();

    c.wait_windows("PreMax opens maximized", |ws| {
        ws.iter().any(|w| w.title == "PreMax" && w.fill)
    });
    let max_atoms: Vec<u32> = conn
        .get_property(false, win_max, net_wm_state, AtomEnum::ATOM, 0, 64)
        .unwrap()
        .reply()
        .unwrap()
        .value32()
        .unwrap()
        .collect();
    assert!(
        max_atoms.contains(&max_h) && max_atoms.contains(&max_v),
        "pre-map MAXIMIZED must remain set in _NET_WM_STATE: {max_atoms:?}"
    );

    // 4) Runtime _NET_WM_STATE_ABOVE is ignored (matching Wayland and
    //    xwayland-satellite so X11 clients cannot float themselves above
    //    dialogs/other apps), while _NET_WM_STATE_STICKY and
    //    _NET_MOVERESIZE_WINDOW are honored and compositor Request::Float
    //    syncs _NET_WM_STATE_ABOVE outbound to X11.
    let win_st = create_solid_x11_window(&conn, screen_num, 300, 200, 0x884422, "ewmhst\0EwmhState", "EwmhState");
    let w_st = c.wait_window("EwmhState");
    assert!(!w_st.float && !w_st.sticky);

    let add_above_sticky = ClientMessageEvent::new(32, win_st, net_wm_state, [1, above, sticky, 1, 0]);
    conn.send_event(false, root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, add_above_sticky)
        .unwrap();
    conn.flush().unwrap();
    c.wait_windows("EwmhState sticky enabled without client-requested float", |ws| {
        ws.iter().any(|w| w.title == "EwmhState" && w.sticky && !w.float)
    });

    // Compositor/user Float still sets _NET_WM_STATE_ABOVE outbound on X11.
    c.ok(Request::Float { id: Some(w_st.id), state: Some(true) });
    c.wait_windows("EwmhState floated by compositor", |ws| {
        ws.iter().any(|w| w.title == "EwmhState" && w.float)
    });
    let mut synced_above = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !synced_above && Instant::now() < deadline {
        let reply = conn
            .get_property(false, win_st, net_wm_state, AtomEnum::ATOM, 0, 64)
            .unwrap()
            .reply()
            .unwrap();
        synced_above = reply.value32().is_some_and(|mut it| it.any(|a| a == above));
        if !synced_above {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    assert!(synced_above, "compositor Float must sync _NET_WM_STATE_ABOVE outbound to X11");
    c.ok(Request::Float { id: Some(w_st.id), state: Some(false) });

    // Pre-map _NET_WM_STATE_ABOVE must also not float the window and is cleared.
    let win_pre_above = conn.generate_id().unwrap();
    conn.create_window(
        x11rb::COPY_FROM_PARENT as u8,
        win_pre_above,
        root,
        0,
        0,
        260,
        160,
        0,
        x11rb::protocol::xproto::WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &x11rb::protocol::xproto::CreateWindowAux::new().background_pixel(0x448866),
    )
    .unwrap();
    conn.change_property8(PropMode::REPLACE, win_pre_above, AtomEnum::WM_CLASS, AtomEnum::STRING, b"preabove\0PreAbove")
        .unwrap();
    conn.change_property8(PropMode::REPLACE, win_pre_above, AtomEnum::WM_NAME, AtomEnum::STRING, b"PreAbove")
        .unwrap();
    conn.change_property32(PropMode::REPLACE, win_pre_above, net_wm_state, AtomEnum::ATOM, &[above])
        .unwrap();
    conn.map_window(win_pre_above).unwrap();
    conn.flush().unwrap();
    let w_pre_above = c.wait_window("PreAbove");
    assert!(!w_pre_above.float, "pre-map client _NET_WM_STATE_ABOVE must not float the window");
    let pre_above_atoms: Vec<u32> = conn
        .get_property(false, win_pre_above, net_wm_state, AtomEnum::ATOM, 0, 64)
        .unwrap()
        .reply()
        .unwrap()
        .value32()
        .unwrap()
        .collect();
    assert!(
        !pre_above_atoms.contains(&above),
        "ungranted pre-map _NET_WM_STATE_ABOVE must be cleared from _NET_WM_STATE: {pre_above_atoms:?}"
    );

    // Resize via _NET_MOVERESIZE_WINDOW (flags bits 10 & 11 = width & height).
    let mrw = ClientMessageEvent::new(32, win_st, moveresize_window, [(1 << 10) | (1 << 11), 0, 0, 480, 320]);
    conn.send_event(false, root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, mrw)
        .unwrap();
    conn.flush().unwrap();
    c.wait_windows("EwmhState resized via _NET_MOVERESIZE_WINDOW", |ws| {
        ws.iter().any(|w| w.title == "EwmhState" && w.geometry.w == 480 && w.geometry.h == 320)
    });

    // 5) SPLASH window type opens borderless (client_side_decorations = true, no SSD tab).
    let win_sp = conn.generate_id().unwrap();
    conn.create_window(
        x11rb::COPY_FROM_PARENT as u8,
        win_sp,
        root,
        0,
        0,
        240,
        140,
        0,
        x11rb::protocol::xproto::WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &x11rb::protocol::xproto::CreateWindowAux::new().background_pixel(0x445566),
    )
    .unwrap();
    conn.change_property8(PropMode::REPLACE, win_sp, AtomEnum::WM_CLASS, AtomEnum::STRING, b"splash\0SplashWin")
        .unwrap();
    conn.change_property8(PropMode::REPLACE, win_sp, AtomEnum::WM_NAME, AtomEnum::STRING, b"SplashWin")
        .unwrap();
    conn.change_property32(PropMode::REPLACE, win_sp, wm_window_type, AtomEnum::ATOM, &[wm_type_splash])
        .unwrap();
    conn.map_window(win_sp).unwrap();
    conn.flush().unwrap();

    let w_sp = c.wait_window("SplashWin");
    assert!(w_sp.client_side_decorations, "SPLASH window must not get server-side decorations");
}

#[test]
fn x11_cli_can_read_wayland_clipboard_while_wayland_focused() {
    // Regression test for xwayland-satellite parity: an unmapped X11 CLI client
    // (xclip/xsel/tmux-yank) must be able to read the Wayland clipboard while a
    // Wayland terminal holds keyboard focus.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);

    let mut wl = WlClient::new(&c, "org.example.wlterm", 0x336699, (260, 180));
    let w_wl = c.wait_window("org.example.wlterm");
    c.ok(Request::Focus { id: w_wl.id });
    c.settle();

    let (sx, sy) = centre(&c.window("org.example.wlterm").unwrap());
    wl.state.button_serial = None;
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: sx, y: sy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while wl.state.button_serial.is_none() && Instant::now() < deadline {
        wl.pump();
    }
    let serial = wl.state.button_serial.expect("click serial");
    let src = wl.ddm.create_data_source(&wl.qh, ());
    src.offer("text/plain;charset=utf-8".into());
    wl.dd.set_selection(Some(&src), serial);
    wl.pump();
    c.settle();

    // Connect an unmapped X11 client (like xclip -o) while the Wayland window stays focused.
    let (conn, screen_num) = connect_x11(&display);
    let root = conn.setup().roots[screen_num].root;
    let req_win = conn.generate_id().unwrap();
    conn.create_window(
        0,
        req_win,
        root,
        0,
        0,
        1,
        1,
        0,
        x11rb::protocol::xproto::WindowClass::INPUT_ONLY,
        x11rb::COPY_FROM_PARENT,
        &x11rb::protocol::xproto::CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .unwrap();
    let clipboard = intern(&conn, "CLIPBOARD");
    let utf8 = intern(&conn, "UTF8_STRING");
    let prop = intern(&conn, "XCLIP_OUT");

    // Wait for lazy X11Wm startup to claim CLIPBOARD on behalf of the Wayland selection.
    let deadline = Instant::now() + Duration::from_secs(5);
    while conn.get_selection_owner(clipboard).unwrap().reply().unwrap().owner == x11rb::NONE
        && Instant::now() < deadline
    {
        wl.pump();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(c.window("org.example.wlterm").unwrap().focused, "Wayland window must remain focused");

    conn.convert_selection(req_win, clipboard, utf8, prop, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();

    let mut pasted: Option<String> = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while pasted.is_none() && Instant::now() < deadline {
        wl.pump();
        for (_mime, fd) in wl.state.send_requests.drain(..) {
            std::thread::spawn(move || {
                let mut f = std::fs::File::from(fd);
                let _ = f.write_all(b"xclip-from-wayland-terminal");
            });
        }
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionNotify(sn) = ev
                && sn.requestor == req_win
                && sn.selection == clipboard
                && sn.target == utf8
            {
                assert_ne!(sn.property, x11rb::NONE, "X11 CLI clipboard read must not be denied while Wayland focused");
                let reply = conn.get_property(true, req_win, prop, AtomEnum::ANY, 0, 4096).unwrap().reply().unwrap();
                pasted = Some(String::from_utf8_lossy(&reply.value).into_owned());
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(pasted.as_deref(), Some("xclip-from-wayland-terminal"));
}

#[test]
fn x11_self_resize_and_normal_hints_work_while_button_held() {
    // Regression test for hardware Issue #11b: dragging an in-app resize grip
    // (e.g. Serum 2's own corner) holds the left mouse button inside the X11
    // window, installing Smithay's implicit click grab (`pointer.is_grabbed()`
    // is true, `has_logic_pointer_grab()` is false). Both ConfigureRequest and
    // WM_NORMAL_HINTS min==max updates must still resize the Free window live.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let win = create_solid_x11_window(&conn, screen_num, 600, 420, 0x337755, "grip\0GripResize", "GripResize");
    let w = c.wait_window("GripResize");
    c.ok(Request::Focus { id: w.id });
    c.settle();
    let w = c.window("GripResize").unwrap();
    let (cx, cy) = centre(&w);

    // Hold left mouse button inside the X11 window to activate implicit click grab.
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: cx, y: cy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
        ],
    );
    c.settle();
    let st = match c.request(Request::InputState) {
        aizome_ipc::Response::InputState { state } => state,
        other => panic!("unexpected InputState response: {other:?}"),
    };
    assert!(
        st.pointer_grab.as_deref().is_some_and(|g| g.contains("GripResize")),
        "expected implicit client click grab to be active while left button is held: {st:?}"
    );

    // 1) ConfigureRequest resize while button is held.
    conn.configure_window(
        win,
        &x11rb::protocol::xproto::ConfigureWindowAux::new().width(500).height(360),
    )
    .unwrap();
    conn.flush().unwrap();
    c.wait_windows("GripResize resized via ConfigureRequest while button held", |ws| {
        ws.iter().any(|w| w.title == "GripResize" && w.geometry.w == 500 && w.geometry.h == 360)
    });

    // 2) WM_NORMAL_HINTS min==max resize while button is STILL held (Serum 2 corner drag).
    let mut fixed = [0u32; 18];
    fixed[0] = (1 << 4) | (1 << 5);
    fixed[5] = 420;
    fixed[6] = 300;
    fixed[7] = 420;
    fixed[8] = 300;
    conn.change_property32(PropMode::REPLACE, win, AtomEnum::WM_NORMAL_HINTS, AtomEnum::WM_SIZE_HINTS, &fixed)
        .unwrap();
    conn.flush().unwrap();
    c.wait_windows("GripResize resized via WM_NORMAL_HINTS while button held", |ws| {
        ws.iter().any(|w| w.title == "GripResize" && w.geometry.w == 420 && w.geometry.h == 300)
    });

    // Release button and confirm final size sticks.
    synth(&c, vec![Synthetic::PointerButton { button: "left".into(), pressed: false }]);
    c.settle();
    let final_w = c.window("GripResize").unwrap();
    assert_eq!((final_w.geometry.w, final_w.geometry.h), (420, 300));
}

#[test]
fn x11_interactive_left_resize_anchors_and_clamps_split_window() {
    // Regression test for #507 + native XWayland: X11 windows have no
    // xdg_toplevel configure serial, so interactive resize uses synthetic
    // anchor tracking. Dragging a SplitRight X11 window's right edge must not
    // bleed onto display 2, and dragging its left edge must keep the right
    // edge anchored at display 1's right bound.
    let c = Compositor::start(Options {
        outputs: &["1280x800@1", "1280x800@1"],
        ..xwayland_opts(&[])
    });
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let _win = create_solid_x11_window(&conn, screen_num, 500, 400, 0x226688, "splitx11\0SplitX11", "SplitX11");
    let w = c.wait_window("SplitX11");
    c.ok(Request::Split { id: Some(w.id), side: aizome_ipc::Side::Right });
    let split = c.wait_windows("X11 split right on left output", |ws| {
        ws.iter().any(|win| win.id == w.id && win.geometry.x + win.geometry.w == 1279)
    });
    let g = split.into_iter().find(|win| win.id == w.id).unwrap().geometry;
    assert!(g.x >= 640 && g.x + g.w == 1279, "unexpected split rect: {g:?}");

    // 1) Dragging the right edge rightward onto display 2 must stay clamped.
    let right_edge = ((g.x + g.w + 2) as f64, (g.y + g.h / 2) as f64);
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: right_edge.0, y: right_edge.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: right_edge.0 + 300.0, y: right_edge.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    c.settle();
    let after_right = c.window("SplitX11").unwrap().geometry;
    assert!(
        after_right.x + after_right.w <= 1279,
        "right drag of split X11 window bled onto adjacent display: {after_right:?}"
    );

    // 2) Re-split right and drag the left edge leftward: width must grow while
    //    the right edge stays anchored at 1279 instead of shifting rightward.
    c.ok(Request::Split { id: Some(w.id), side: aizome_ipc::Side::Right });
    c.settle();
    let g = c.window("SplitX11").unwrap().geometry;
    let left_edge = ((g.x - 2) as f64, (g.y + g.h / 2) as f64);
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: left_edge.0, y: left_edge.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: left_edge.0 - 200.0, y: left_edge.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let after_left = c
        .wait_windows("X11 left-edge drag widened window", |ws| {
            ws.iter().any(|win| win.id == w.id && win.geometry.w >= g.w + 180)
        })
        .into_iter()
        .find(|win| win.id == w.id)
        .unwrap()
        .geometry;
    assert_eq!(
        after_left.x + after_left.w,
        1279,
        "left-edge drag of X11 window must keep right edge anchored: before={g:?} after={after_left:?}"
    );
}

#[test]
fn x11_auth_prompt_floats_syncs_above_and_protects_focus() {
    // Regression test for #508 + native XWayland:
    // 1) An X11 window with WM_CLASS SshAskpass auto-floats, syncs
    //    _NET_WM_STATE_ABOVE to X11, and refuses startup focus theft.
    // 2) An initially-unidentified X11 window that sets WM_CLASS=SshAskpass
    //    within the 1 s grace window promotes to floating + _NET_WM_STATE_ABOVE.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let net_wm_state = intern(&conn, "_NET_WM_STATE");
    let net_wm_state_above = intern(&conn, "_NET_WM_STATE_ABOVE");

    let prompt_xid =
        create_solid_x11_window(&conn, screen_num, 360, 180, 0xaa6622, "x11-ssh-askpass\0SshAskpass", "SSH Prompt");
    let prompt = c.wait_window("SshAskpass");
    assert!(prompt.float, "X11 SshAskpass must auto-float: {prompt:?}");
    assert!(prompt.focused, "X11 SshAskpass must focus on map: {prompt:?}");

    // Verify _NET_WM_STATE_ABOVE was synced to the X11 window.
    let mut has_above = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !has_above && Instant::now() < deadline {
        let reply = conn
            .get_property(false, prompt_xid, net_wm_state, AtomEnum::ATOM, 0, 64)
            .unwrap()
            .reply()
            .unwrap();
        has_above = reply.value32().is_some_and(|mut it| it.any(|a| a == net_wm_state_above));
        if !has_above {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    assert!(has_above, "auto-floated X11 auth prompt must have _NET_WM_STATE_ABOVE");

    // A newly mapped startup window must not steal focus from the prompt.
    let _startup = create_solid_x11_window(&conn, screen_num, 640, 420, 0x334455, "startup\0StartupApp", "StartupApp");
    let startup = c.wait_window("StartupApp");
    assert!(!startup.focused, "startup window must not steal focus from X11 auth prompt");
    assert!(c.window("SshAskpass").unwrap().focused, "X11 auth prompt must retain focus");

    // Dismiss first prompt, then test late WM_CLASS promotion within grace window.
    conn.destroy_window(prompt_xid).unwrap();
    conn.flush().unwrap();
    c.wait_windows("SSH Prompt closed", |ws| !ws.iter().any(|w| w.title == "SSH Prompt"));

    let late_xid = create_solid_x11_window(&conn, screen_num, 340, 170, 0x995533, "", "LatePrompt");
    let late = c
        .wait_windows("LatePrompt mapped", |ws| ws.iter().any(|w| w.title == "LatePrompt"))
        .into_iter()
        .find(|w| w.title == "LatePrompt")
        .unwrap();
    assert!(!late.float, "unidentified window starts non-floating");
    conn.change_property8(PropMode::REPLACE, late_xid, AtomEnum::WM_CLASS, AtomEnum::STRING, b"x11-ssh-askpass\0SshAskpass")
        .unwrap();
    conn.flush().unwrap();
    c.wait_windows("LatePrompt promoted to floating", |ws| {
        ws.iter().any(|w| w.title == "LatePrompt" && w.float)
    });
    let mut late_has_above = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !late_has_above && Instant::now() < deadline {
        let reply = conn
            .get_property(false, late_xid, net_wm_state, AtomEnum::ATOM, 0, 64)
            .unwrap()
            .reply()
            .unwrap();
        late_has_above = reply.value32().is_some_and(|mut it| it.any(|a| a == net_wm_state_above));
        if !late_has_above {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    assert!(late_has_above, "late-promoted X11 auth prompt must sync _NET_WM_STATE_ABOVE");
}

#[test]
fn x11_presses_under_a_still_pointer_send_no_motion_or_xi2_slave_switch() {
    // Regression test for Bitwig Studio double-click loss:
    // A no-op `wl_pointer.motion` injected before each press makes Xwayland
    // switch the master pointer between `xwayland-pointer` and
    // `xwayland-relative-pointer` (`XI_DeviceChanged` / `SlaveSwitch`), causing
    // XI2 clients to drop double-clicks. Exercise real XI2 (Bitwig-style
    // XI2-only window + root `DEVICE_CHANGED`) at 1.5x HiDPI.
    use x11rb::protocol::xinput::{self, ConnectionExt as _, EventMask as XiMask, XIEventMask};

    let c = Compositor::start(Options {
        outputs: &["1920x1200@1.5"],
        renderer: Some("pixman"),
        args: &["--with-xwayland"],
        ..Default::default()
    });
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;

    let xi_ver = conn.xinput_xi_query_version(2, 2).unwrap().reply().unwrap();
    assert!(xi_ver.major_version >= 2, "Xwayland must expose XI2: {xi_ver:?}");

    // Watch master pointer slave switches on root (same as `xinput test-xi2 --root`).
    conn.xinput_xi_select_events(
        root,
        &[XiMask { deviceid: u16::from(xinput::Device::ALL_MASTER), mask: vec![XIEventMask::DEVICE_CHANGED] }],
    )
    .unwrap();

    // Bitwig-like XI2-only toplevel (no core pointer mask, no WM_HINTS, no WM_TAKE_FOCUS).
    let win = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        win,
        root,
        0,
        0,
        400,
        300,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new().background_pixel(0x3366cc),
    )
    .unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"xi2dbl\0Xi2Dbl")
        .unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, b"Xi2DoubleClick")
        .unwrap();
    conn.xinput_xi_select_events(
        win,
        &[XiMask {
            deviceid: u16::from(xinput::Device::ALL_MASTER),
            mask: vec![
                XIEventMask::BUTTON_PRESS
                    | XIEventMask::BUTTON_RELEASE
                    | XIEventMask::MOTION
                    | XIEventMask::DEVICE_CHANGED,
            ],
        }],
    )
    .unwrap();
    conn.map_window(win).unwrap();
    conn.flush().unwrap();

    let w = c.wait_window("Xi2Dbl");
    c.ok(Request::Focus { id: w.id });
    let (cx, cy) = centre(&c.window("Xi2Dbl").unwrap());
    synth(&c, vec![Synthetic::PointerMotion { x: cx, y: cy }]);
    c.settle();
    while conn.poll_for_event().unwrap().is_some() {}

    let collect = |conn: &RustConnection, until: &dyn Fn(&[XEvent]) -> bool| -> Vec<XEvent> {
        let mut evs = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !until(&evs) {
            while let Some(ev) = conn.poll_for_event().unwrap() {
                evs.push(ev);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        evs
    };

    // Two clicks under a still pointer (double-click).
    for _ in 0..2 {
        synth(
            &c,
            vec![
                Synthetic::PointerButton { button: "left".into(), pressed: true },
                Synthetic::PointerButton { button: "left".into(), pressed: false },
            ],
        );
        std::thread::sleep(Duration::from_millis(40));
    }
    let evs = collect(&conn, &|evs| {
        evs.iter().filter(|e| matches!(e, XEvent::XinputButtonRelease(_))).count() == 2
    });
    let presses: Vec<_> = evs
        .iter()
        .filter_map(|e| if let XEvent::XinputButtonPress(b) = e { Some((b.event, b.sourceid)) } else { None })
        .collect();
    assert_eq!(presses.len(), 2, "both XI2 presses must reach the window: {evs:?}");
    assert_eq!(presses[0].0, win);
    assert_eq!(presses[1].0, win);
    assert_eq!(presses[0].1, presses[1].1, "both clicks must come from the same XI2 source device: {evs:?}");
    assert!(
        !evs.iter().any(|e| matches!(e, XEvent::XinputMotion(_))),
        "still clicks must not emit spurious XI_Motion: {evs:?}"
    );
    // Allow at most the initial switch into the button device before click 1;
    // zero XI_DeviceChanged may occur between click 1 press and click 2 release.
    let first_press_idx = evs.iter().position(|e| matches!(e, XEvent::XinputButtonPress(_))).unwrap();
    let mid_switches: Vec<_> = evs[first_press_idx..]
        .iter()
        .filter(|e| matches!(e, XEvent::XinputDeviceChanged(_)))
        .collect();
    assert!(
        mid_switches.is_empty(),
        "no XI_DeviceChanged (SlaveSwitch) allowed between clicks of a double-click: {evs:?}"
    );

    // Real pointer movement still reaches the XI2 window.
    synth(&c, vec![Synthetic::PointerMotion { x: cx + 8.0, y: cy }]);
    let evs = collect(&conn, &|evs| evs.iter().any(|e| matches!(e, XEvent::XinputMotion(_))));
    assert!(
        evs.iter().any(|e| matches!(e, XEvent::XinputMotion(m) if m.event == win)),
        "a real motion must reach the XI2 window: {evs:?}"
    );
}

#[test]
fn x11_pointer_warp_honored_while_button_held() {
    // DAWs and audio plugins (Bitwig, JUCE, Serum 2) warp the cursor back to a
    // knob center while holding the left mouse button (implicit `ClickGrab`).
    // `PointerWarpHandler::warp_pointer` must update Aizome's compositor pointer
    // position during `ClickGrab` (per `wp_pointer_warp_v1`), not silently drop
    // the warp so the cursor snaps back on the next event.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let win = create_solid_x11_window(&conn, screen_num, 400, 300, 0x226688, "warp\0WarpKnob", "WarpKnob");
    let w = c.wait_window("WarpKnob");
    c.ok(Request::Focus { id: w.id });
    let (cx, cy) = centre(&c.window("WarpKnob").unwrap());

    // Enter window, hold left button (installs ClickGrab), drag away from center.
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: cx, y: cy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: cx + 60.0, y: cy + 40.0 },
        ],
    );
    c.settle();

    // Warp cursor to surface-local (50, 60) while left button is STILL held.
    conn.warp_pointer(x11rb::NONE, win, 0, 0, 0, 0, 50, 60).unwrap();
    conn.flush().unwrap();
    c.settle();
    std::thread::sleep(Duration::from_millis(80));
    c.settle();

    // Release left button, drain prior events, then click WITHOUT moving the pointer:
    // if Aizome dropped the held-button warp, `pointer_pos` stayed at (cx+60, cy+40)
    // and this stationary click would snap back there instead of landing at (50, 60).
    synth(&c, vec![Synthetic::PointerButton { button: "left".into(), pressed: false }]);
    c.settle();
    while conn.poll_for_event().unwrap().is_some() {}

    synth(&c, vec![Synthetic::Click { button: "left".into() }]);
    let mut press = None;
    let deadline = Instant::now() + Duration::from_secs(3);
    while press.is_none() && Instant::now() < deadline {
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::ButtonPress(b) = ev
                && b.event == win
            {
                press = Some((b.event_x, b.event_y));
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let (px, py) = press.expect("stationary click after held-button warp must arrive");
    assert!(
        (px - 50).abs() <= 2 && (py - 60).abs() <= 2,
        "held-button XWarpPointer must update compositor pointer_pos to ~(50, 60), got ({px}, {py})"
    );
}

fn parse_xsettings_ints(data: &[u8]) -> std::collections::HashMap<String, i32> {
    let mut map = std::collections::HashMap::new();
    if data.len() < 12 {
        return map;
    }
    let le = data[0] == 0;
    let read_u16 = |b: &[u8]| if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) };
    let read_u32 =
        |b: &[u8]| if le { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) };
    let read_i32 =
        |b: &[u8]| if le { i32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { i32::from_be_bytes([b[0], b[1], b[2], b[3]]) };
    let count = read_u32(&data[8..12]) as usize;
    let mut off = 12usize;
    for _ in 0..count {
        if off + 4 > data.len() {
            break;
        }
        let stype = data[off];
        let name_len = read_u16(&data[off + 2..off + 4]) as usize;
        off += 4;
        if off + name_len > data.len() {
            break;
        }
        let name = String::from_utf8_lossy(&data[off..off + name_len]).into_owned();
        off += name_len + ((4 - (name_len % 4)) % 4);
        off += 4; // last_change_serial
        match stype {
            0 => {
                if off + 4 > data.len() {
                    break;
                }
                map.insert(name, read_i32(&data[off..off + 4]));
                off += 4;
            }
            1 => {
                if off + 4 > data.len() {
                    break;
                }
                let vlen = read_u32(&data[off..off + 4]) as usize;
                off += 4 + vlen + ((4 - (vlen % 4)) % 4);
            }
            2 => {
                off += 8;
            }
            _ => break,
        }
    }
    map
}

#[test]
fn x11_xsettings_publishes_scale_aware_double_click_and_drag_thresholds() {
    // At fractional HiDPI (e.g. 1.5x), Gdk/WindowScalingFactor is 1 while
    // Xwayland scales pointer coordinates by 1.5x, so a normal 4pt hand drift
    // between clicks becomes 6 X11 px (exceeding GTK's default 5 px threshold)
    // unless Net/DoubleClickDistance is scaled alongside Net/DoubleClickTime
    // and Net/DndDragThreshold.
    for (output_spec, expected_dist, expected_dnd) in [("1280x800@1", 5, 8), ("1920x1200@1.5", 8, 12)] {
        let c = Compositor::start(Options {
            outputs: &[output_spec],
            renderer: Some("pixman"),
            args: &["--with-xwayland"],
            ..Default::default()
        });
        let display = wait_display(&c);
        let (conn, _screen_num) = connect_x11(&display);
        let xsettings_s0 = intern(&conn, "_XSETTINGS_S0");
        let xsettings_prop = intern(&conn, "_XSETTINGS_SETTINGS");

        let mut ints = std::collections::HashMap::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let owner = conn.get_selection_owner(xsettings_s0).unwrap().reply().unwrap().owner;
            if owner != x11rb::NONE {
                let reply = conn
                    .get_property(false, owner, xsettings_prop, xsettings_prop, 0, 64 * 1024)
                    .unwrap()
                    .reply()
                    .unwrap();
                ints = parse_xsettings_ints(&reply.value);
                if ints.contains_key("Net/DoubleClickTime") {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(ints.get("Net/DoubleClickTime"), Some(&400), "{output_spec}: {ints:?}");
        assert_eq!(ints.get("Net/DoubleClickDistance"), Some(&expected_dist), "{output_spec}: {ints:?}");
        assert_eq!(ints.get("Net/DndDragThreshold"), Some(&expected_dnd), "{output_spec}: {ints:?}");
    }
}

fn fill_x11_window(conn: &RustConnection, win: XWindow, w: u16, h: u16, color: u32) {
    let gc = conn.generate_id().unwrap();
    conn.create_gc(gc, win, &CreateGCAux::new().foreground(color)).unwrap();
    conn.poly_fill_rectangle(win, gc, &[XRect { x: 0, y: 0, width: w, height: h }]).unwrap();
    conn.free_gc(gc).unwrap();
    conn.flush().unwrap();
}

fn wait_pixel(c: &Compositor, x: i32, y: i32, want: [u8; 3], timeout: Duration, label: &str) {
    let deadline = Instant::now() + timeout;
    let mut last = [0u8; 3];
    while Instant::now() < deadline {
        last = c.screenshot().px(x, y);
        if last == want {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("{label}: pixel ({x}, {y}) expected {want:?}, last saw {last:?} after {timeout:?}");
}

#[test]
fn x11_override_redirect_popup_repaints_after_map() {
    // Regression test for frozen X11 override-redirect menus/tooltips:
    // Xwayland commits one buffer per X window and waits for `wl_surface.frame`
    // before committing any subsequent X11 damage. OR windows live in
    // `az.x11_override_redirect` (not `az.windows`), so `update_primary_outputs`,
    // `send_frames`, `take_feedback`, and `pacing::each_surface` must all cover them.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let _main = create_solid_x11_window(&conn, screen_num, 360, 260, 0x2233dd, "host\0Host", "Host");
    let w = c.wait_window("Host");

    let screen = &conn.setup().roots[screen_num];
    let popup = conn.generate_id().unwrap();
    let px = (w.geometry.x + 40) as i16;
    let py = (w.geometry.y + 40) as i16;
    conn.create_window(
        screen.root_depth,
        popup,
        screen.root,
        px,
        py,
        140,
        90,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new().override_redirect(1).background_pixel(0x22dd44).event_mask(EventMask::EXPOSURE),
    )
    .unwrap();
    conn.map_window(popup).unwrap();
    fill_x11_window(&conn, popup, 140, 90, 0x22dd44);

    let sx = w.geometry.x + 90;
    let sy = w.geometry.y + 70;
    wait_pixel(&c, sx, sy, rgb(0x22dd44), Duration::from_secs(5), "initial OR map green");

    // Second frame after map: without `send_frames` covering OR surfaces,
    // Xwayland never receives a frame callback and the screen stays green forever.
    fill_x11_window(&conn, popup, 140, 90, 0xdd2233);
    wait_pixel(&c, sx, sy, rgb(0xdd2233), Duration::from_secs(2), "OR repaint red");

    // Rapid multi-frame sequence: all 4 sequential repaints must reach the screen
    // well faster than the 995 ms occluded fallback throttle, proving
    // `update_primary_outputs` populated `surface_primary_scanout_output` from
    // `frame.states` for OR `SceneItem::Surface` elements.
    let rapid_start = Instant::now();
    for (i, color) in [0xeeaa11u32, 0x22ccdd, 0xcc22dd, 0xf0f022].into_iter().enumerate() {
        fill_x11_window(&conn, popup, 140, 90, color);
        wait_pixel(&c, sx, sy, rgb(color), Duration::from_secs(2), &format!("rapid OR repaint #{i}"));
    }
    let rapid_elapsed = rapid_start.elapsed();
    assert!(
        rapid_elapsed < Duration::from_millis(900),
        "4 sequential OR repaints took {rapid_elapsed:?} (>= 900 ms) — primary scanout output may be missing (995 ms throttle fallback)"
    );
}

#[test]
fn x11_override_redirect_repaints_after_move_and_resize_at_hidpi() {
    // Verify OR frame callbacks, damage, and `wl_surface.enter` / `leave` across
    // map, repaint, move+resize (`configure_notify`), and unmap on a HiDPI 1.5x output.
    let c = Compositor::start(Options {
        outputs: &["1920x1200@1.5"],
        renderer: Some("pixman"),
        args: &["--with-xwayland"],
        ..Default::default()
    });
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let _main = create_solid_x11_window(&conn, screen_num, 600, 420, 0x2233dd, "host\0Host", "Host");
    let _w = c.wait_window("Host");

    let screen = &conn.setup().roots[screen_num];
    let popup = conn.generate_id().unwrap();
    // At 1920x1200@1.5, Xwayland client_scale is 1.5, so X11 pixels match physical
    // screenshot pixels 1:1.
    conn.create_window(
        screen.root_depth,
        popup,
        screen.root,
        150,
        150,
        180,
        120,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new().override_redirect(1).background_pixel(0x22dd44).event_mask(EventMask::EXPOSURE),
    )
    .unwrap();
    conn.map_window(popup).unwrap();
    fill_x11_window(&conn, popup, 180, 120, 0x22dd44);
    wait_pixel(&c, 240, 210, rgb(0x22dd44), Duration::from_secs(5), "HiDPI OR initial green");

    fill_x11_window(&conn, popup, 180, 120, 0xdd2233);
    wait_pixel(&c, 240, 210, rgb(0xdd2233), Duration::from_secs(2), "HiDPI OR repaint red");

    // Move and resize the OR window to a non-overlapping rectangle, then repaint twice.
    conn.configure_window(
        popup,
        &x11rb::protocol::xproto::ConfigureWindowAux::new().x(420).y(270).width(240).height(150),
    )
    .unwrap();
    fill_x11_window(&conn, popup, 240, 150, 0xeeaa11);
    wait_pixel(&c, 540, 345, rgb(0xeeaa11), Duration::from_secs(2), "HiDPI OR moved+resized amber");

    let old_px = c.screenshot().px(240, 210);
    assert_ne!(old_px, rgb(0xdd2233), "old OR position must be redrawn after move");
    assert_ne!(old_px, rgb(0xeeaa11), "old OR position must not show moved OR content");

    fill_x11_window(&conn, popup, 240, 150, 0x22ccdd);
    wait_pixel(&c, 540, 345, rgb(0x22ccdd), Duration::from_secs(2), "HiDPI OR post-move repaint cyan");

    // Unmap and verify the OR surface disappears cleanly.
    conn.unmap_window(popup).unwrap();
    conn.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if c.screenshot().px(540, 345) != rgb(0x22ccdd) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("HiDPI OR window remained visible after unmap");
}

fn frames_rendered(c: &Compositor) -> u64 {
    match c.request(Request::Stats { reset: false }) {
        aizome_ipc::Response::Stats { stats } => stats.outputs.iter().map(|o| o.frames_rendered).sum(),
        r => panic!("unexpected Stats response: {r:?}"),
    }
}

#[test]
fn x11_idle_window_and_or_popup_produce_no_frames() {
    // Verify idle-means-no-frames both before Xwayland activates (lazy mode)
    // and while an idle managed X11 window + idle X11 OR popup are open.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    assert!(find_xwayland_children(c.pid()).is_empty(), "lazy mode must not spawn Xwayland eagerly");
    c.settle();
    let lazy_before = frames_rendered(&c);
    std::thread::sleep(Duration::from_millis(350));
    assert_eq!(frames_rendered(&c), lazy_before, "lazy mode must stay strictly idle with 0 extra frames");
    assert!(find_xwayland_children(c.pid()).is_empty(), "idle wait must not spawn Xwayland");

    let (conn, screen_num) = connect_x11(&display);
    let _main = create_solid_x11_window(&conn, screen_num, 360, 260, 0x2233dd, "idle\0Idle", "Idle");
    let w = c.wait_window("Idle");

    let screen = &conn.setup().roots[screen_num];
    let popup = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        popup,
        screen.root,
        (w.geometry.x + 30) as i16,
        (w.geometry.y + 30) as i16,
        120,
        80,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new().override_redirect(1).background_pixel(0x22dd44).event_mask(EventMask::EXPOSURE),
    )
    .unwrap();
    conn.map_window(popup).unwrap();
    fill_x11_window(&conn, popup, 120, 80, 0x22dd44);
    wait_pixel(&c, w.geometry.x + 80, w.geometry.y + 60, rgb(0x22dd44), Duration::from_secs(5), "OR popup visible");
    c.settle();

    let active_before = frames_rendered(&c);
    std::thread::sleep(Duration::from_millis(450));
    let active_after = frames_rendered(&c);
    assert_eq!(
        active_after, active_before,
        "idle X11 window + idle OR popup must produce 0 extra frames (before={active_before}, after={active_after})"
    );

    // Drawing into the OR popup must still trigger a frame promptly.
    fill_x11_window(&conn, popup, 120, 80, 0xdd2233);
    wait_pixel(&c, w.geometry.x + 80, w.geometry.y + 60, rgb(0xdd2233), Duration::from_secs(2), "OR redraw works");
    assert!(frames_rendered(&c) > active_after);
}

#[test]
fn x11_wayland_focus_switch_causes_no_x11_stacking_churn() {
    // Switching focus between Wayland windows must not trigger X11 GrabServer /
    // restack / _NET_CLIENT_LIST_STACKING writes when the X11 stacking order is
    // unchanged.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];
    let xwin = create_solid_x11_window(&conn, screen_num, 300, 220, 0x2244aa, "stack\0Stack", "Stack");
    let _xw = c.wait_window("Stack");

    let _wl_a = c.client(Spec::new("org.example.wlA", 0x33aa44).size(300, 220));
    let wa = c.wait_window("org.example.wlA");
    let _wl_b = c.client(Spec::new("org.example.wlB", 0xaa4433).size(300, 220));
    let wb = c.wait_window("org.example.wlB");
    c.settle();

    let net_stacking = intern(&conn, "_NET_CLIENT_LIST_STACKING");
    conn.change_window_attributes(
        screen.root,
        &x11rb::protocol::xproto::ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .unwrap();
    conn.flush().unwrap();
    c.settle();
    while conn.poll_for_event().unwrap().is_some() {}

    for i in 0..8 {
        let target = if i % 2 == 0 { wa.id } else { wb.id };
        c.ok(Request::Focus { id: target });
    }
    c.settle();

    let mut stacking_updates = 0usize;
    let mut xwin_configures = 0usize;
    while let Some(ev) = conn.poll_for_event().unwrap() {
        match ev {
            XEvent::PropertyNotify(p) if p.window == screen.root && p.atom == net_stacking => {
                stacking_updates += 1;
            }
            XEvent::ConfigureNotify(cfg) if cfg.window == xwin => {
                xwin_configures += 1;
            }
            _ => {}
        }
    }
    assert_eq!(stacking_updates, 0, "Wayland-only focus switches must not rewrite _NET_CLIENT_LIST_STACKING");
    assert_eq!(xwin_configures, 0, "Wayland-only focus switches must not restack/reconfigure X11 windows");
}

#[test]
fn x11_xdnd_cannot_hijack_wayland_click_grab() {
    // Regression test for S-1: an X11 client asserting `XdndSelection` while a
    // Wayland surface holds a left-button `ClickGrab` must NOT hijack that grab
    // into an X11 `DnDGrab`.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let xwin = create_solid_x11_window(&conn, screen_num, 220, 160, 0xaa3344, "hijack\0Hijack", "Hijack");
    let xw = c.wait_window("Hijack");
    c.ok(Request::Move { id: Some(xw.id), x: 80, y: 80 });

    let mut wl = WlClient::new(&c, "org.example.wlclickvictim", 0x3366cc, (280, 220));
    let w_wl = c.wait_window("org.example.wlclickvictim");
    c.ok(Request::Move { id: Some(w_wl.id), x: 420, y: 120 });
    c.ok(Request::Focus { id: w_wl.id });
    c.settle();

    let (vx, vy) = centre(&c.window("org.example.wlclickvictim").unwrap());
    // Press left button on the Wayland window so the seat holds a Wayland ClickGrab.
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: vx, y: vy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(4);
    while wl.state.button_serial.is_none() && Instant::now() < deadline {
        wl.pump();
    }
    assert!(wl.state.button_serial.is_some(), "Wayland victim must receive button press");

    // Hostile X11 client asserts XdndSelection mid-ClickGrab.
    let xdnd_sel = intern(&conn, "XdndSelection");
    conn.set_selection_owner(xwin, xdnd_sel, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();
    c.settle();
    wl.pump();

    // Pointer must NOT have been hijacked into a DnDGrab; releasing on the Wayland
    // window must still deliver motion + release (no DnD enter on Wayland).
    let releases_before = wl.state.button_releases;
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: vx + 10.0, y: vy + 10.0 },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(4);
    while wl.state.button_releases == releases_before && Instant::now() < deadline {
        wl.pump();
    }
    assert!(
        wl.state.button_releases > releases_before,
        "Wayland victim must still receive button release (ClickGrab not hijacked by XdndSelection)"
    );
    assert!(wl.state.dnd_offer.is_none(), "Wayland victim must not receive a spoofed X11 DnD offer");
}

#[test]
fn x11_legacy_string_and_literal_utf8_clipboard_and_incr_epipe_abort() {
    // Regression test for C-10 + S-6:
    // 1) Legacy X11 owner offering only `STRING` (ISO-8859-1) pastes into Wayland as UTF-8.
    // 2) Wayland UTF-8 clipboard advertises UTF8_STRING, literal `text/plain;charset=utf-8`,
    //    and `STRING`, serving UTF-8 for literal UTF-8 and ISO-8859-1 for `STRING`.
    // 3) Closing the Wayland reader fd mid-INCR aborts the incoming X11 transfer immediately
    //    (destroying the requestor window instead of buffering chunks for 10 s).
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let xwin = create_solid_x11_window(&conn, screen_num, 260, 180, 0x3377aa, "strclip\0StrClip", "StrClip");
    let xw = c.wait_window("StrClip");

    let mut wl = WlClient::new(&c, "org.example.strclip", 0x44aa55, (260, 180));
    let w_wl = c.wait_window("org.example.strclip");
    c.ok(Request::Focus { id: w_wl.id });
    c.settle();

    let clipboard = intern(&conn, "CLIPBOARD");
    let targets = intern(&conn, "TARGETS");
    let utf8_string = intern(&conn, "UTF8_STRING");
    let literal_utf8 = intern(&conn, "text/plain;charset=utf-8");
    let incr = intern(&conn, "INCR");
    let string_atom: u32 = AtomEnum::STRING.into();

    // --- Part 1: Legacy X11 owner offering ONLY `STRING` with Latin-1 "caf\xe9" ---
    conn.set_selection_owner(xwin, clipboard, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        wl.pump();
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionRequest(req) = ev
                && req.selection == clipboard
                && req.target == targets
            {
                let prop = if req.property == x11rb::NONE { req.target } else { req.property };
                conn.change_property32(PropMode::REPLACE, req.requestor, prop, AtomEnum::ATOM, &[targets, string_atom])
                    .unwrap();
                let notify = x11rb::protocol::xproto::SelectionNotifyEvent {
                    response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: req.time,
                    requestor: req.requestor,
                    selection: req.selection,
                    target: req.target,
                    property: prop,
                };
                conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify).unwrap();
                conn.flush().unwrap();
            }
        }
        if wl.state.selection_offer.is_some()
            && wl.state.selection_mimes.iter().any(|m| m == "text/plain;charset=utf-8")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        wl.state.selection_mimes.iter().any(|m| m == "text/plain;charset=utf-8"),
        "STRING-only X11 owner must map to text/plain;charset=utf-8 on Wayland: {:?}",
        wl.state.selection_mimes
    );

    let offer = wl.state.selection_offer.clone().unwrap();
    let (mut reader, writer) = os_pipe_pair();
    offer.receive("text/plain;charset=utf-8".into(), writer.as_fd());
    drop(writer);
    wl.pump();

    let received = Arc::new(Mutex::new(None::<Vec<u8>>));
    let received_bg = received.clone();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        *received_bg.lock().unwrap() = Some(buf);
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    while received.lock().unwrap().is_none() && Instant::now() < deadline {
        wl.pump();
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionRequest(req) = ev
                && req.selection == clipboard
                && req.target == string_atom
            {
                let prop = if req.property == x11rb::NONE { req.target } else { req.property };
                conn.change_property8(PropMode::REPLACE, req.requestor, prop, AtomEnum::STRING, b"caf\xe9")
                    .unwrap();
                let notify = x11rb::protocol::xproto::SelectionNotifyEvent {
                    response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: req.time,
                    requestor: req.requestor,
                    selection: req.selection,
                    target: req.target,
                    property: prop,
                };
                conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify).unwrap();
                conn.flush().unwrap();
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(
        received.lock().unwrap().as_deref(),
        Some("café".as_bytes()),
        "ISO-8859-1 STRING payload must transcode to UTF-8 for Wayland"
    );

    // --- Part 2: Wayland UTF-8 -> X11 TARGETS, literal `text/plain;charset=utf-8`, and `STRING` ---
    let (sx, sy) = centre(&c.window("org.example.strclip").unwrap());
    wl.state.button_serial = None;
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: sx, y: sy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(4);
    while wl.state.button_serial.is_none() && Instant::now() < deadline {
        wl.pump();
    }
    let serial = wl.state.button_serial.expect("click serial");
    let src = wl.ddm.create_data_source(&wl.qh, ());
    src.offer("text/plain;charset=utf-8".into());
    wl.dd.set_selection(Some(&src), serial);
    wl.pump();
    c.settle();

    c.ok(Request::Focus { id: xw.id });
    c.settle();

    let out_prop = intern(&conn, "AIZOME_STR_TEST");
    conn.convert_selection(xwin, clipboard, targets, out_prop, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();
    let mut offered_targets: Option<Vec<u32>> = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while offered_targets.is_none() && Instant::now() < deadline {
        wl.pump();
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionNotify(sn) = ev
                && sn.requestor == xwin
                && sn.target == targets
            {
                let reply = conn.get_property(true, xwin, out_prop, AtomEnum::ATOM, 0, 128).unwrap().reply().unwrap();
                offered_targets = Some(reply.value32().unwrap().collect());
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let offered_targets = offered_targets.expect("TARGETS reply");
    assert!(offered_targets.contains(&utf8_string), "TARGETS must include UTF8_STRING");
    assert!(offered_targets.contains(&literal_utf8), "TARGETS must include literal text/plain;charset=utf-8");
    assert!(offered_targets.contains(&string_atom), "TARGETS must include STRING");

    // Request literal `text/plain;charset=utf-8` -> exact UTF-8.
    let fetch_target = |target: u32, wl: &mut WlClient| -> Vec<u8> {
        conn.convert_selection(xwin, clipboard, target, out_prop, x11rb::CURRENT_TIME).unwrap();
        conn.flush().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            wl.pump();
            for (_mime, fd) in wl.state.send_requests.drain(..) {
                use std::io::Write;
                let mut f = std::fs::File::from(fd);
                let _ = f.write_all("résumé".as_bytes());
            }
            while let Some(ev) = conn.poll_for_event().unwrap() {
                if let XEvent::SelectionNotify(sn) = ev
                    && sn.requestor == xwin
                    && sn.target == target
                {
                    assert_ne!(sn.property, x11rb::NONE, "target {target} conversion must succeed");
                    let reply = conn.get_property(true, xwin, out_prop, AtomEnum::ANY, 0, 4096).unwrap().reply().unwrap();
                    return reply.value;
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        panic!("timed out fetching target {target}");
    };
    assert_eq!(fetch_target(literal_utf8, &mut wl), "résumé".as_bytes());
    assert_eq!(fetch_target(string_atom, &mut wl), b"r\xe9sum\xe9");

    // --- Part 3: Incoming INCR EPIPE aborts immediately ---
    c.ok(Request::Focus { id: w_wl.id });
    c.settle();
    // Drain the Part-2 Wayland offer sent upon focus before X11 takes CLIPBOARD.
    wl.pump();
    wl.state.selection_offer = None;
    wl.state.selection_mimes.clear();
    conn.set_selection_owner(xwin, clipboard, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();

    let mut saw_part3_targets = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        wl.pump();
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionRequest(req) = ev
                && req.selection == clipboard
                && req.target == targets
            {
                saw_part3_targets = true;
                let prop = if req.property == x11rb::NONE { req.target } else { req.property };
                conn.change_property32(PropMode::REPLACE, req.requestor, prop, AtomEnum::ATOM, &[targets, utf8_string])
                    .unwrap();
                let notify = x11rb::protocol::xproto::SelectionNotifyEvent {
                    response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: req.time,
                    requestor: req.requestor,
                    selection: req.selection,
                    target: req.target,
                    property: prop,
                };
                conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify).unwrap();
                conn.flush().unwrap();
            }
        }
        if saw_part3_targets && wl.state.selection_offer.is_some() && !wl.state.selection_mimes.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }

    let offer = wl.state.selection_offer.clone().unwrap();
    let (reader, writer) = os_pipe_pair();
    offer.receive("text/plain;charset=utf-8".into(), writer.as_fd());
    drop(writer);
    // Immediately close reader so the compositor hits EPIPE on the first INCR chunk write.
    drop(reader);
    wl.pump();

    let mut req_win = None;
    let mut requestor_destroyed = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !requestor_destroyed {
        wl.pump();
        while let Some(ev) = conn.poll_for_event().unwrap() {
            match ev {
                XEvent::SelectionRequest(req) if req.selection == clipboard && req.target == utf8_string => {
                    req_win = Some(req.requestor);
                    let _ = conn.change_window_attributes(
                        req.requestor,
                        &x11rb::protocol::xproto::ChangeWindowAttributesAux::new()
                            .event_mask(EventMask::STRUCTURE_NOTIFY),
                    );
                    let prop = if req.property == x11rb::NONE { req.target } else { req.property };
                    conn.change_property32(PropMode::REPLACE, req.requestor, prop, incr, &[128 * 1024]).unwrap();
                    let notify = x11rb::protocol::xproto::SelectionNotifyEvent {
                        response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                        sequence: 0,
                        time: req.time,
                        requestor: req.requestor,
                        selection: req.selection,
                        target: req.target,
                        property: prop,
                    };
                    conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify).unwrap();
                    conn.flush().unwrap();
                    std::thread::sleep(Duration::from_millis(40));
                    let _ = conn.change_property8(PropMode::REPLACE, req.requestor, prop, utf8_string, b"chunk-1");
                    let _ = conn.flush();
                }
                XEvent::DestroyNotify(dn) if Some(dn.window) == req_win => {
                    requestor_destroyed = true;
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(req_win.is_some(), "X11 owner must receive INCR SelectionRequest");
    assert!(
        requestor_destroyed,
        "EPIPE on incoming INCR must destroy requestor window immediately instead of waiting for 10s watchdog"
    );
}

#[test]
fn x11_rapid_selection_set_and_clear_does_not_leave_stale_proxy() {
    // Regression test for S-7: setting and immediately clearing a Wayland
    // selection before XFixesSelectionNotify returns must not leave the XWM
    // proxy window owning X11 CLIPBOARD.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let _xwin = create_solid_x11_window(&conn, screen_num, 220, 160, 0x226688, "clr\0Clr", "Clr");
    let _xw = c.wait_window("Clr");

    let mut wl = WlClient::new(&c, "org.example.rapidclear", 0x66aa44, (220, 160));
    let w_wl = c.wait_window("org.example.rapidclear");
    c.ok(Request::Focus { id: w_wl.id });
    c.settle();

    let (sx, sy) = centre(&c.window("org.example.rapidclear").unwrap());
    wl.state.button_serial = None;
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: sx, y: sy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(4);
    while wl.state.button_serial.is_none() && Instant::now() < deadline {
        wl.pump();
    }
    let serial = wl.state.button_serial.expect("click serial");
    let src = wl.ddm.create_data_source(&wl.qh, ());
    src.offer("text/plain;charset=utf-8".into());
    // Set and clear back-to-back in one flush before X11 round-trips complete.
    wl.dd.set_selection(Some(&src), serial);
    wl.dd.set_selection(None, serial);
    wl.pump();
    c.settle();

    let clipboard = intern(&conn, "CLIPBOARD");
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut owner = u32::MAX;
    while Instant::now() < deadline {
        owner = conn.get_selection_owner(clipboard).unwrap().reply().unwrap().owner;
        if owner == x11rb::NONE {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(owner, x11rb::NONE, "rapid Wayland set+clear must not leave a stale X11 CLIPBOARD proxy owner");
}

#[test]
fn x11_churn_50_managed_and_50_or_windows_no_fd_thread_or_state_leaks() {
    // Regression test for S-3 + S-5 + resource hygiene: opening and closing 50
    // managed X11 windows and 50 OR popups must not leak compositor fds,
    // threads, or stale window entries.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];

    // Warm up Xwayland & settle baseline fd/thread counts.
    let warmup = create_solid_x11_window(&conn, screen_num, 200, 160, 0x334455, "warm\0Warm", "Warm");
    let _ = c.wait_window("Warm");
    conn.destroy_window(warmup).unwrap();
    conn.flush().unwrap();
    c.wait_windows("warmup closed", |ws| ws.is_empty());
    c.settle();

    let count_dir = |path: String| std::fs::read_dir(path).unwrap().count();
    let baseline_fds = count_dir(format!("/proc/{}/fd", c.pid()));
    let baseline_threads = count_dir(format!("/proc/{}/task", c.pid()));

    // Churn 50 managed windows + 50 OR popups in batches of 5.
    for batch in 0..10 {
        let mut managed = Vec::with_capacity(5);
        let mut ors = Vec::with_capacity(5);
        for j in 0..5 {
            let idx = batch * 5 + j;
            let title = format!("Churn{idx}");
            let win = create_solid_x11_window(&conn, screen_num, 180, 120, 0x446688, "churn\0Churn", &title);
            managed.push(win);

            let or = conn.generate_id().unwrap();
            conn.create_window(
                screen.root_depth,
                or,
                screen.root,
                (50 + j * 20) as i16,
                (50 + j * 15) as i16,
                80,
                50,
                0,
                WindowClass::INPUT_OUTPUT,
                screen.root_visual,
                &CreateWindowAux::new().override_redirect(1).background_pixel(0x88aa44),
            )
            .unwrap();
            conn.map_window(or).unwrap();
            fill_x11_window(&conn, or, 80, 50, 0x88aa44);
            ors.push(or);
        }
        conn.flush().unwrap();
        let last_title = format!("Churn{}", batch * 5 + 4);
        c.wait_windows(&last_title, |ws| ws.iter().any(|w| w.title == last_title));

        for or in ors {
            conn.unmap_window(or).unwrap();
            conn.destroy_window(or).unwrap();
        }
        for win in managed {
            conn.destroy_window(win).unwrap();
        }
        conn.flush().unwrap();
        c.wait_windows("batch closed", |ws| ws.is_empty());
    }
    c.settle();

    let after_fds = count_dir(format!("/proc/{}/fd", c.pid()));
    let after_threads = count_dir(format!("/proc/{}/task", c.pid()));
    assert!(
        after_fds <= baseline_fds + 8,
        "compositor fd count leaked during 50+50 X11 churn: baseline={baseline_fds}, after={after_fds}"
    );
    assert!(
        after_threads <= baseline_threads + 1,
        "compositor thread count grew during 50+50 X11 churn: baseline={baseline_threads}, after={after_threads}"
    );
    assert!(c.windows().is_empty(), "all churned X11 windows must be removed");
}

#[test]
fn x11_no_input_window_does_not_steal_keyboard_focus() {
    // Regression test for C-1: ICCCM WmInputModel::None (WM_HINTS InputHint=0,
    // no WM_TAKE_FOCUS, e.g. xeyes/xclock/floating toolbars) must not steal
    // keyboard focus on map or pointer click.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];

    let _main = create_solid_x11_window(&conn, screen_num, 300, 220, 0x2244aa, "main\0MainApp", "MainApp");
    let w_main = c.wait_window("MainApp");
    c.ok(Request::Move { id: Some(w_main.id), x: 60, y: 80 });
    c.settle();
    assert!(c.window("MainApp").unwrap().focused);

    // Create a No-Input X11 window (`WM_HINTS` flags = InputHint (1), input = 0, no WM_TAKE_FOCUS).
    let no_in = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        no_in,
        screen.root,
        0,
        0,
        200,
        140,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new().background_pixel(0x44aa66),
    )
    .unwrap();
    conn.change_property8(PropMode::REPLACE, no_in, AtomEnum::WM_CLASS, AtomEnum::STRING, b"noin\0NoInput")
        .unwrap();
    conn.change_property8(PropMode::REPLACE, no_in, AtomEnum::WM_NAME, AtomEnum::STRING, b"NoInput")
        .unwrap();
    let wm_hints: [u32; 9] = [1 /* InputHint */, 0 /* input = False */, 1, 0, 0, 0, 0, 0, 0];
    conn.change_property32(PropMode::REPLACE, no_in, AtomEnum::WM_HINTS, AtomEnum::WM_HINTS, &wm_hints).unwrap();
    conn.map_window(no_in).unwrap();
    fill_x11_window(&conn, no_in, 200, 140, 0x44aa66);

    let w_no = c.wait_window("NoInput");
    c.ok(Request::Move { id: Some(w_no.id), x: 460, y: 120 });
    c.settle();
    assert!(c.window("MainApp").unwrap().focused, "No-Input X11 window must not steal focus on map");
    assert!(!c.window("NoInput").unwrap().focused, "No-Input X11 window must not be focused on map");

    // Clicking inside NoInput must raise it without stealing focus from MainApp.
    let (nx, ny) = centre(&c.window("NoInput").unwrap());
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: nx, y: ny },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    c.settle();
    assert!(c.window("MainApp").unwrap().focused, "clicking a No-Input X11 window must not steal keyboard focus");
    assert!(!c.window("NoInput").unwrap().focused, "No-Input X11 window must stay unfocused after click");
}

#[test]
fn x11_wm_take_focus_delivers_nonzero_timestamp() {
    // Regression test for C-2: GloballyActive / LocallyActive X11 windows
    // (Java Swing, JetBrains IDEs, Tk, Wine) must receive WM_TAKE_FOCUS with a
    // real non-zero X11 server timestamp, not CurrentTime (0).
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];

    let win = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        win,
        screen.root,
        0,
        0,
        280,
        200,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .background_pixel(0x336699)
            .event_mask(EventMask::FOCUS_CHANGE | EventMask::STRUCTURE_NOTIFY),
    )
    .unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"tf\0TakeFocus")
        .unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, b"TakeFocus")
        .unwrap();
    let wm_hints: [u32; 9] = [1 /* InputHint */, 0 /* GloballyActive */, 1, 0, 0, 0, 0, 0, 0];
    conn.change_property32(PropMode::REPLACE, win, AtomEnum::WM_HINTS, AtomEnum::WM_HINTS, &wm_hints).unwrap();
    let wm_protocols = intern(&conn, "WM_PROTOCOLS");
    let wm_take_focus = intern(&conn, "WM_TAKE_FOCUS");
    let wm_delete = intern(&conn, "WM_DELETE_WINDOW");
    conn.change_property32(PropMode::REPLACE, win, wm_protocols, AtomEnum::ATOM, &[wm_take_focus, wm_delete])
        .unwrap();
    conn.map_window(win).unwrap();
    fill_x11_window(&conn, win, 280, 200, 0x336699);

    let w = c.wait_window("TakeFocus");
    c.ok(Request::Focus { id: w.id });
    c.settle();

    let mut take_focus_ts = None;
    let deadline = Instant::now() + Duration::from_secs(4);
    while take_focus_ts.is_none() && Instant::now() < deadline {
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::ClientMessage(cm) = ev
                && cm.window == win
                && cm.type_ == wm_protocols
                && cm.data.as_data32()[0] == wm_take_focus
            {
                take_focus_ts = Some(cm.data.as_data32()[1]);
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let ts = take_focus_ts.expect("GloballyActive X11 window must receive WM_TAKE_FOCUS");
    assert_ne!(ts, 0, "WM_TAKE_FOCUS timestamp must be a non-zero X11 server timestamp (not CurrentTime)");
}

#[test]
fn x11_or_popup_keyboard_grab_from_pointer_focus_and_restore() {
    // Regression test for C-3: an X11 OR popup opened while pointer is on an
    // X11 window (even if a Wayland window held keyboard focus) may grab the
    // keyboard, and ungrabbing must immediately clear the grab and restore focus.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];

    let _xwin = create_solid_x11_window(&conn, screen_num, 260, 180, 0x4466aa, "orparent\0OrParent", "OrParent");
    let xw = c.wait_window("OrParent");
    c.ok(Request::Move { id: Some(xw.id), x: 80, y: 100 });

    let _wl = c.client(Spec::new("org.example.wlkb", 0xaa6644).size(260, 180));
    let w_wl = c.wait_window("org.example.wlkb");
    c.ok(Request::Move { id: Some(w_wl.id), x: 500, y: 100 });
    c.ok(Request::Focus { id: w_wl.id });
    c.settle();
    assert!(c.window("org.example.wlkb").unwrap().focused);

    // Hover pointer over the unfocused X11 window (keyboard focus stays on Wayland).
    let (px, py) = centre(&c.window("OrParent").unwrap());
    synth(&c, vec![Synthetic::PointerMotion { x: px, y: py }]);
    c.settle();

    // Open an X11 OR menu under pointer and grab keyboard.
    let popup = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        popup,
        screen.root,
        (px as i32 - 20) as i16,
        (py as i32 - 20) as i16,
        120,
        80,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new().override_redirect(1).background_pixel(0x22dd44),
    )
    .unwrap();
    conn.map_window(popup).unwrap();
    fill_x11_window(&conn, popup, 120, 80, 0x22dd44);
    wait_pixel(&c, px as i32, py as i32, rgb(0x22dd44), Duration::from_secs(4), "OR menu visible");

    conn.grab_keyboard(
        false,
        popup,
        x11rb::CURRENT_TIME,
        x11rb::protocol::xproto::GrabMode::ASYNC,
        x11rb::protocol::xproto::GrabMode::ASYNC,
    )
    .unwrap()
    .reply()
    .unwrap();
    conn.flush().unwrap();

    let input_state = |c: &Compositor| -> aizome_ipc::InputState {
        match c.request(Request::InputState) {
            aizome_ipc::Response::InputState { state } => state,
            other => panic!("unexpected InputState: {other:?}"),
        }
    };
    let deadline = Instant::now() + Duration::from_secs(4);
    while !input_state(&c).keyboard_grab && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        input_state(&c).keyboard_grab,
        "OR popup opened while pointer is on X11 must be allowed to acquire XWaylandKeyboardGrab"
    );

    // Ungrab keyboard -> grab clears immediately and focus restores to Wayland window.
    conn.ungrab_keyboard(x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    while input_state(&c).keyboard_grab && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!input_state(&c).keyboard_grab, "XUngrabKeyboard must release OR popup keyboard grab");
    assert!(c.window("org.example.wlkb").unwrap().focused, "focused window must remain intact after OR ungrab");
}

#[test]
fn x11_window_xid_reuse_resets_state_after_withdraw() {
    // Regression test for C-4: withdrawing a fullscreen X11 window (ICCCM 4.1.4)
    // and re-mapping the SAME XID without _NET_WM_STATE_FULLSCREEN must not
    // inherit stale fullscreen state from its previous lifetime.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];
    let net_wm_state = intern(&conn, "_NET_WM_STATE");
    let net_fs = intern(&conn, "_NET_WM_STATE_FULLSCREEN");

    let win = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        win,
        screen.root,
        0,
        0,
        300,
        200,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new().background_pixel(0x5533aa),
    )
    .unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"reuse\0ReuseXid")
        .unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, b"ReuseXid")
        .unwrap();
    conn.change_property32(PropMode::REPLACE, win, net_wm_state, AtomEnum::ATOM, &[net_fs]).unwrap();
    conn.map_window(win).unwrap();
    fill_x11_window(&conn, win, 300, 200, 0x5533aa);

    c.wait_windows("ReuseXid maps fullscreen", |ws| {
        ws.iter().any(|w| w.app_id == "ReuseXid" && w.fullscreen)
    });

    // Withdraw window per ICCCM §4.1.4 (UnmapWindow + synthetic UnmapNotify to root).
    conn.unmap_window(win).unwrap();
    let unmap_ev = x11rb::protocol::xproto::UnmapNotifyEvent {
        response_type: x11rb::protocol::xproto::UNMAP_NOTIFY_EVENT,
        sequence: 0,
        event: screen.root,
        window: win,
        from_configure: false,
    };
    conn.send_event(false, screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, unmap_ev)
        .unwrap();
    conn.flush().unwrap();
    c.wait_windows("ReuseXid withdrawn", |ws| ws.is_empty());

    // Client clears _NET_WM_STATE and re-maps the same XID.
    conn.delete_property(win, net_wm_state).unwrap();
    conn.map_window(win).unwrap();
    fill_x11_window(&conn, win, 300, 200, 0x33aa55);

    let remapped = c.wait_window("ReuseXid");
    assert!(!remapped.fullscreen, "re-mapped XID must not inherit stale FULLSCREEN state from prior map");
}

#[test]
fn x11_gtk_frame_extents_aligns_configure_and_fill() {
    // Regression test for C-5: an X11 CSD window with `_GTK_FRAME_EXTENTS` must
    // keep Aizome's `m.view.rect` in content space while expanding outbound X11
    // configures outward by the shadow extents so Fill fills the usable area
    // cleanly without shrinking by the shadow margins.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];
    let gtk_extents = intern(&conn, "_GTK_FRAME_EXTENTS");
    let motif = intern(&conn, "_MOTIF_WM_HINTS");

    let win = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        win,
        screen.root,
        0,
        0,
        340, // 300 content + 20 left + 20 right
        240, // 200 content + 10 top + 30 bottom
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .background_pixel(0x2266aa)
            .event_mask(EventMask::STRUCTURE_NOTIFY),
    )
    .unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"gtkcsd\0GtkCsd")
        .unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, b"GtkCsd")
        .unwrap();
    // CSD via _MOTIF_WM_HINTS (flags = MWM_HINTS_DECORATIONS (2), decorations = 0).
    conn.change_property32(PropMode::REPLACE, win, motif, motif, &[2, 0, 0, 0, 0]).unwrap();
    // _GTK_FRAME_EXTENTS = [left, right, top, bottom].
    conn.change_property32(PropMode::REPLACE, win, gtk_extents, AtomEnum::CARDINAL, &[20, 20, 10, 30]).unwrap();
    conn.map_window(win).unwrap();
    fill_x11_window(&conn, win, 340, 240, 0x2266aa);

    let w = c.wait_window("GtkCsd");
    assert_eq!((w.geometry.w, w.geometry.h), (300, 200), "initial mapped geometry must subtract _GTK_FRAME_EXTENTS");

    // Fill: X11 wire configure must expand outward by [20, 20, 10, 30].
    c.ok(Request::Fill { id: Some(w.id), state: Some(true) });
    c.settle();
    let filled = c.window("GtkCsd").unwrap();
    assert!(filled.fill);

    let mut saw_expanded = false;
    let expected_w = (filled.geometry.w + 40) as u16;
    let expected_h = (filled.geometry.h + 40) as u16;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !saw_expanded {
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::ConfigureNotify(cfg) = ev
                && cfg.window == win
                && cfg.width == expected_w
                && cfg.height == expected_h
            {
                saw_expanded = true;
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        saw_expanded,
        "X11 wire ConfigureNotify for Fill must expand content {}x{} by _GTK_FRAME_EXTENTS to {expected_w}x{expected_h}",
        filled.geometry.w, filled.geometry.h
    );
}

#[test]
fn x11_pre_map_fullscreen_client_message_honored() {
    // Regression test for C-6: a `_NET_WM_STATE` ClientMessage sent before the
    // X11 window completes mapping must be queued and applied when it maps.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];
    let net_wm_state = intern(&conn, "_NET_WM_STATE");
    let net_fs = intern(&conn, "_NET_WM_STATE_FULLSCREEN");

    let win = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        win,
        screen.root,
        0,
        0,
        320,
        240,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new().background_pixel(0x883355),
    )
    .unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"premsg\0PreMsgFs")
        .unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, b"PreMsgFs")
        .unwrap();
    // Send _NET_WM_STATE ADD FULLSCREEN ClientMessage BEFORE mapping.
    let msg = ClientMessageEvent::new(32, win, net_wm_state, [1, net_fs, 0, 1, 0]);
    conn.send_event(false, screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, msg)
        .unwrap();
    conn.map_window(win).unwrap();
    fill_x11_window(&conn, win, 320, 240, 0x883355);

    c.wait_windows("PreMsgFs opens fullscreen", |ws| {
        ws.iter().any(|w| w.app_id == "PreMsgFs" && w.fullscreen)
    });
}

#[test]
fn x11_resize_inc_window_settles_after_split() {
    // Regression test for C-7: an X11 window with WM_NORMAL_HINTS PResizeInc
    // (e.g. xterm/Emacs) that commits a cell-snapped buffer smaller than the
    // exact Split rect must settle cleanly without hanging on requested_size.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];

    let win = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        win,
        screen.root,
        0,
        0,
        220, // base 20 + 10 * 20
        200, // base 20 + 9 * 20
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .background_pixel(0x224433)
            .event_mask(EventMask::STRUCTURE_NOTIFY),
    )
    .unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"xterm\0CellTerm")
        .unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, b"CellTerm")
        .unwrap();
    // WM_SIZE_HINTS: flags = PMinSize (1<<4) | PResizeInc (1<<6) | PBaseSize (1<<8).
    // Fields: [flags, x, y, w, h, min_w, min_h, max_w, max_h, width_inc, height_inc, min_num, min_den, max_num, max_den, base_w, base_h, win_gravity]
    let hints: [u32; 18] = [
        (1 << 4) | (1 << 6) | (1 << 8),
        0, 0, 0, 0,
        100, 100, // min
        0, 0,     // max
        20, 20,   // size_inc
        0, 0, 0, 0,
        20, 20,   // base_size
        0,
    ];
    conn.change_property32(PropMode::REPLACE, win, AtomEnum::WM_NORMAL_HINTS, AtomEnum::WM_SIZE_HINTS, &hints)
        .unwrap();
    conn.map_window(win).unwrap();
    fill_x11_window(&conn, win, 220, 200, 0x224433);

    let w = c.wait_window("CellTerm");
    c.ok(Request::Split { id: Some(w.id), side: aizome_ipc::Side::Left });
    c.settle();

    // Simulate xterm snapping its buffer size down to base_size + n * size_inc
    // and committing the snapped geometry.
    let split = c.window("CellTerm").unwrap();
    let snap_w = 20 + ((split.geometry.w - 20) / 20) * 20;
    let snap_h = 20 + ((split.geometry.h - 20) / 20) * 20;
    conn.configure_window(
        win,
        &x11rb::protocol::xproto::ConfigureWindowAux::new().width(snap_w as u32).height(snap_h as u32),
    )
    .unwrap();
    fill_x11_window(&conn, win, snap_w as u16, snap_h as u16, 0x224433);
    c.settle();

    // Subsequent resize must still take effect cleanly (not blocked by an unsettled request).
    c.ok(Request::Fill { id: Some(w.id), state: Some(true) });
    c.wait_windows("CellTerm transitions cleanly to Fill", |ws| {
        ws.iter().any(|win| win.id == w.id && win.fill)
    });
}

#[test]
fn x11_dynamic_modal_unminimize_and_demands_attention() {
    // Regression test for C-9: runtime _NET_WM_STATE_MODAL, WM_CHANGE_STATE
    // IconicState -> NormalState (unminimize), and _NET_WM_STATE_DEMANDS_ATTENTION.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];
    let net_wm_state = intern(&conn, "_NET_WM_STATE");
    let net_modal = intern(&conn, "_NET_WM_STATE_MODAL");
    let net_urgent = intern(&conn, "_NET_WM_STATE_DEMANDS_ATTENTION");
    let wm_change_state = intern(&conn, "WM_CHANGE_STATE");

    let parent = create_solid_x11_window(&conn, screen_num, 360, 260, 0x3355aa, "pwin\0DynParent", "DynParent");
    let wp = c.wait_window("DynParent");
    let child = create_solid_x11_window(&conn, screen_num, 220, 150, 0xaa5533, "cwin\0DynChild", "DynChild");
    conn.change_property32(PropMode::REPLACE, child, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW, &[parent])
        .unwrap();
    conn.flush().unwrap();
    let wc = c.wait_window("DynChild");

    // Focus parent first, then dynamically mark child MODAL -> child takes focus.
    c.ok(Request::Focus { id: wp.id });
    c.settle();
    assert!(c.window("DynParent").unwrap().focused);

    let add_modal = ClientMessageEvent::new(32, child, net_wm_state, [1, net_modal, 0, 1, 0]);
    conn.send_event(false, screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, add_modal)
        .unwrap();
    conn.flush().unwrap();
    c.wait_windows("DynChild focused when dynamically marked modal", |ws| {
        ws.iter().any(|w| w.id == wc.id && w.focused)
    });

    // Minimize via WM_CHANGE_STATE = IconicState (3), then restore via NormalState (1).
    let iconic = ClientMessageEvent::new(32, child, wm_change_state, [3, 0, 0, 0, 0]);
    conn.send_event(false, screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, iconic)
        .unwrap();
    conn.flush().unwrap();
    c.wait_windows("DynChild minimized", |ws| ws.iter().any(|w| w.id == wc.id && w.minimised));

    let normal = ClientMessageEvent::new(32, child, wm_change_state, [1, 0, 0, 0, 0]);
    conn.send_event(false, screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, normal)
        .unwrap();
    conn.flush().unwrap();
    c.wait_windows("DynChild unminimized", |ws| ws.iter().any(|w| w.id == wc.id && !w.minimised));

    // Dynamic DEMANDS_ATTENTION set & clear on unfocused parent.
    let add_urg = ClientMessageEvent::new(32, parent, net_wm_state, [1, net_urgent, 0, 1, 0]);
    conn.send_event(false, screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, add_urg)
        .unwrap();
    conn.flush().unwrap();
    c.wait_windows("DynParent demands attention", |ws| {
        ws.iter().any(|w| w.id == wp.id && w.urgent && !w.focused)
    });

    let rem_urg = ClientMessageEvent::new(32, parent, net_wm_state, [0, net_urgent, 0, 1, 0]);
    conn.send_event(false, screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, rem_urg)
        .unwrap();
    conn.flush().unwrap();
    c.wait_windows("DynParent clears demands attention", |ws| {
        ws.iter().any(|w| w.id == wp.id && !w.urgent)
    });
}

#[test]
fn x11_session_lock_releases_keyboard_grab_and_blocks_clipboard() {
    // Regression test for Fable 5 blind spot #1: engaging ext-session-lock-v1
    // while an X11 window holds an XWaylandKeyboardGrab must immediately release
    // the keyboard grab, reject new grabs while locked, and deny X11 clipboard
    // selection reads while the session is locked.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);

    // Put a Wayland selection on the clipboard before locking.
    let mut wl = WlClient::new(&c, "org.example.lockclip", 0x336699, (220, 160));
    let w_wl = c.wait_window("org.example.lockclip");
    c.ok(Request::Focus { id: w_wl.id });
    c.settle();
    let (sx, sy) = centre(&c.window("org.example.lockclip").unwrap());
    wl.state.button_serial = None;
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: sx, y: sy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(4);
    while wl.state.button_serial.is_none() && Instant::now() < deadline {
        wl.pump();
    }
    let serial = wl.state.button_serial.expect("click serial");
    let src = wl.ddm.create_data_source(&wl.qh, ());
    src.offer("text/plain;charset=utf-8".into());
    wl.dd.set_selection(Some(&src), serial);
    wl.pump();
    c.settle();

    let xwin = create_solid_x11_window(&conn, screen_num, 260, 180, 0x664488, "lockgrab\0LockGrab", "LockGrab");
    let xw = c.wait_window("LockGrab");
    c.ok(Request::Focus { id: xw.id });
    c.settle();

    let input_state = |c: &Compositor| -> aizome_ipc::InputState {
        match c.request(Request::InputState) {
            aizome_ipc::Response::InputState { state } => state,
            other => panic!("unexpected InputState: {other:?}"),
        }
    };

    conn.grab_keyboard(
        false,
        xwin,
        x11rb::CURRENT_TIME,
        x11rb::protocol::xproto::GrabMode::ASYNC,
        x11rb::protocol::xproto::GrabMode::ASYNC,
    )
    .unwrap()
    .reply()
    .unwrap();
    conn.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    while !input_state(&c).keyboard_grab && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(input_state(&c).keyboard_grab, "XGrabKeyboard must install keyboard grab before lock");

    // Lock the session -> XWaylandKeyboardGrab must be released immediately.
    let lock = LockClient::spawn(&c, 0x222233);
    let deadline = Instant::now() + Duration::from_secs(4);
    while input_state(&c).keyboard_grab && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!input_state(&c).keyboard_grab, "session lock must release XWaylandKeyboardGrab immediately");

    // While locked, X11 clipboard access must be refused (property == NONE).
    let clipboard = intern(&conn, "CLIPBOARD");
    let utf8 = intern(&conn, "UTF8_STRING");
    let prop = intern(&conn, "AIZOME_LOCK_CLIP");
    conn.convert_selection(xwin, clipboard, utf8, prop, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();
    let mut got_refusal = false;
    let deadline = Instant::now() + Duration::from_secs(4);
    while !got_refusal && Instant::now() < deadline {
        wl.pump();
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionNotify(sn) = ev
                && sn.requestor == xwin
                && sn.selection == clipboard
                && sn.target == utf8
            {
                assert_eq!(sn.property, x11rb::NONE, "clipboard read while session is locked must be refused");
                got_refusal = true;
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(got_refusal, "X11 client must receive refusing SelectionNotify while locked");
    drop(lock);
}

#[test]
fn x11_primary_selection_bidirectional_and_lazy_startup_sync() {
    // Test bidirectional PRIMARY selection including lazy Xwayland startup sync
    // (Wayland PRIMARY set BEFORE Xwayland ever spawns -> X11 reads it -> X11
    // takes PRIMARY -> Wayland reads it).
    use wayland_protocols::wp::primary_selection::zv1::client::{
        zwp_primary_selection_device_manager_v1, zwp_primary_selection_device_v1, zwp_primary_selection_offer_v1,
        zwp_primary_selection_source_v1,
    };

    #[derive(Default)]
    struct PrimProbe {
        configured: bool,
        button_serial: Option<u32>,
        offer: Option<zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1>,
        offer_mimes: Vec<String>,
        send_requests: Vec<(String, std::os::fd::OwnedFd)>,
    }
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for PrimProbe {
        fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<wl_compositor::WlCompositor, ()> for PrimProbe {
        fn event(_: &mut Self, _: &wl_compositor::WlCompositor, _: wl_compositor::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<wl_surface::WlSurface, ()> for PrimProbe {
        fn event(_: &mut Self, _: &wl_surface::WlSurface, _: wl_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<wl_shm::WlShm, ()> for PrimProbe {
        fn event(_: &mut Self, _: &wl_shm::WlShm, _: wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<wl_shm_pool::WlShmPool, ()> for PrimProbe {
        fn event(_: &mut Self, _: &wl_shm_pool::WlShmPool, _: wl_shm_pool::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<wl_buffer::WlBuffer, ()> for PrimProbe {
        fn event(_: &mut Self, _: &wl_buffer::WlBuffer, _: wl_buffer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<xdg_wm_base::XdgWmBase, ()> for PrimProbe {
        fn event(_: &mut Self, wm: &xdg_wm_base::XdgWmBase, ev: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            if let xdg_wm_base::Event::Ping { serial } = ev { wm.pong(serial); }
        }
    }
    impl Dispatch<xdg_surface::XdgSurface, ()> for PrimProbe {
        fn event(p: &mut Self, xs: &xdg_surface::XdgSurface, ev: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            if let xdg_surface::Event::Configure { serial } = ev {
                xs.ack_configure(serial);
                p.configured = true;
            }
        }
    }
    impl Dispatch<xdg_toplevel::XdgToplevel, ()> for PrimProbe {
        fn event(_: &mut Self, _: &xdg_toplevel::XdgToplevel, _: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<wl_seat::WlSeat, ()> for PrimProbe {
        fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<wl_pointer::WlPointer, ()> for PrimProbe {
        fn event(p: &mut Self, _: &wl_pointer::WlPointer, ev: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            if let wl_pointer::Event::Button { serial, state: WEnum::Value(wl_pointer::ButtonState::Pressed), .. } = ev {
                p.button_serial = Some(serial);
            }
        }
    }
    impl Dispatch<zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1, ()> for PrimProbe {
        fn event(_: &mut Self, _: &zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1, _: zwp_primary_selection_device_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1, ()> for PrimProbe {
        fn event(p: &mut Self, _: &zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1, ev: zwp_primary_selection_offer_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            if let zwp_primary_selection_offer_v1::Event::Offer { mime_type } = ev {
                p.offer_mimes.push(mime_type);
            }
        }
    }
    impl Dispatch<zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1, ()> for PrimProbe {
        fn event(p: &mut Self, _: &zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1, ev: zwp_primary_selection_device_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            match ev {
                zwp_primary_selection_device_v1::Event::DataOffer { .. } => {
                    p.offer_mimes.clear();
                }
                zwp_primary_selection_device_v1::Event::Selection { id } => {
                    p.offer = id;
                }
                _ => {}
            }
        }
        wayland_client::event_created_child!(PrimProbe, zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1, [
            zwp_primary_selection_device_v1::EVT_DATA_OFFER_OPCODE => (zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1, ()),
        ]);
    }
    impl Dispatch<zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1, ()> for PrimProbe {
        fn event(p: &mut Self, _: &zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1, ev: zwp_primary_selection_source_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            if let zwp_primary_selection_source_v1::Event::Send { mime_type, fd } = ev {
                p.send_requests.push((mime_type, fd));
            }
        }
    }

    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    // Confirm Xwayland has NOT started yet (lazy mode).
    assert!(find_xwayland_children(c.pid()).is_empty());

    let sock = c.dir.join(&c.socket);
    let stream = UnixStream::connect(sock).unwrap();
    let wl_conn = Connection::from_socket(stream).unwrap();
    let (globals, mut queue) = registry_queue_init::<PrimProbe>(&wl_conn).unwrap();
    let qh = queue.handle();
    let mut st = PrimProbe::default();
    let comp: wl_compositor::WlCompositor = globals.bind(&qh, 4..=6, ()).unwrap();
    let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).unwrap();
    let wm: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=6, ()).unwrap();
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=9, ()).unwrap();
    let psm: zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1 =
        globals.bind(&qh, 1..=1, ()).unwrap();
    let _ptr = seat.get_pointer(&qh, ());
    let pdev = psm.get_device(&seat, &qh, ());
    let surf = comp.create_surface(&qh, ());
    let xs = wm.get_xdg_surface(&surf, &qh, ());
    let tl = xs.get_toplevel(&qh, ());
    tl.set_app_id("org.example.primwl".into());
    surf.commit();
    while !st.configured {
        dispatch_round(&wl_conn, &mut queue, &mut st);
    }
    let buf = common::solid_buffer(&shm, (220, 160), 0x4488aa, &qh);
    surf.attach(Some(&buf), 0, 0);
    surf.commit();
    dispatch_round(&wl_conn, &mut queue, &mut st);
    let w_wl = c.wait_window("org.example.primwl");
    c.ok(Request::Focus { id: w_wl.id });
    c.settle();

    let (sx, sy) = centre(&c.window("org.example.primwl").unwrap());
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: sx, y: sy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(4);
    while st.button_serial.is_none() && Instant::now() < deadline {
        dispatch_round(&wl_conn, &mut queue, &mut st);
    }
    let serial = st.button_serial.expect("click serial");
    let psrc = psm.create_source(&qh, ());
    psrc.offer("text/plain;charset=utf-8".into());
    pdev.set_selection(Some(&psrc), serial);
    dispatch_round(&wl_conn, &mut queue, &mut st);
    c.settle();

    // NOW connect the first X11 client (lazy activation) and read PRIMARY!
    let (conn, screen_num) = connect_x11(&display);
    let xwin = create_solid_x11_window(&conn, screen_num, 220, 160, 0xaa6644, "primx\0PrimX", "PrimX");
    let _xw = c.wait_window("PrimX");
    let primary: u32 = AtomEnum::PRIMARY.into();
    let utf8 = intern(&conn, "UTF8_STRING");
    let targets = intern(&conn, "TARGETS");
    let prop = intern(&conn, "AIZOME_PRIM_OUT");

    conn.convert_selection(xwin, primary, utf8, prop, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();
    let mut pasted = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while pasted.is_none() && Instant::now() < deadline {
        dispatch_round(&wl_conn, &mut queue, &mut st);
        for (_mime, fd) in st.send_requests.drain(..) {
            let mut f = std::fs::File::from(fd);
            let _ = f.write_all(b"lazy-primary-from-wayland");
        }
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionNotify(sn) = ev && sn.requestor == xwin && sn.selection == primary {
                assert_ne!(sn.property, x11rb::NONE, "lazy PRIMARY read must succeed");
                let r = conn.get_property(true, xwin, prop, AtomEnum::ANY, 0, 4096).unwrap().reply().unwrap();
                pasted = Some(r.value);
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(pasted.as_deref(), Some(b"lazy-primary-from-wayland".as_slice()));

    // Reverse direction: X11 sets PRIMARY -> Wayland reads it.
    c.ok(Request::Focus { id: w_wl.id });
    c.settle();
    dispatch_round(&wl_conn, &mut queue, &mut st);
    st.offer = None;
    st.offer_mimes.clear();
    conn.set_selection_owner(xwin, primary, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();

    let mut answered_targets = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        dispatch_round(&wl_conn, &mut queue, &mut st);
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionRequest(req) = ev && req.selection == primary && req.target == targets {
                answered_targets = true;
                let dest = if req.property == x11rb::NONE { req.target } else { req.property };
                conn.change_property32(PropMode::REPLACE, req.requestor, dest, AtomEnum::ATOM, &[targets, utf8]).unwrap();
                let notify = SelectionNotifyEvent {
                    response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: req.time,
                    requestor: req.requestor,
                    selection: req.selection,
                    target: req.target,
                    property: dest,
                };
                conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify).unwrap();
                conn.flush().unwrap();
            }
        }
        if answered_targets && st.offer.is_some() && !st.offer_mimes.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let offer = st.offer.clone().expect("Wayland PRIMARY offer from X11");
    let (mut reader, writer) = os_pipe_pair();
    offer.receive("text/plain;charset=utf-8".into(), writer.as_fd());
    drop(writer);
    dispatch_round(&wl_conn, &mut queue, &mut st);

    let received = Arc::new(Mutex::new(None::<Vec<u8>>));
    let recv_bg = received.clone();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        *recv_bg.lock().unwrap() = Some(buf);
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while received.lock().unwrap().is_none() && Instant::now() < deadline {
        dispatch_round(&wl_conn, &mut queue, &mut st);
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionRequest(req) = ev && req.selection == primary && req.target == utf8 {
                let dest = if req.property == x11rb::NONE { req.target } else { req.property };
                conn.change_property8(PropMode::REPLACE, req.requestor, dest, utf8, b"primary-from-x11").unwrap();
                let notify = SelectionNotifyEvent {
                    response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: req.time,
                    requestor: req.requestor,
                    selection: req.selection,
                    target: req.target,
                    property: dest,
                };
                conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify).unwrap();
                conn.flush().unwrap();
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(received.lock().unwrap().as_deref(), Some(b"primary-from-x11".as_slice()));
}

#[test]
fn x11_to_wayland_large_incr_and_binary_png_clipboard() {
    // Test X11 -> Wayland large multi-chunk INCR binary (`image/png`) transfer
    // end-to-end with byte-for-byte verification.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let xwin = create_solid_x11_window(&conn, screen_num, 220, 160, 0x336699, "binclip\0BinClip", "BinClip");
    let _xw = c.wait_window("BinClip");

    let mut wl = WlClient::new(&c, "org.example.binrecv", 0x66aa44, (220, 160));
    let w_wl = c.wait_window("org.example.binrecv");
    c.ok(Request::Focus { id: w_wl.id });
    c.settle();

    let clipboard = intern(&conn, "CLIPBOARD");
    let targets = intern(&conn, "TARGETS");
    let png_atom = intern(&conn, "image/png");
    let incr = intern(&conn, "INCR");

    // 180 KiB deterministic binary payload with PNG magic header + NUL bytes.
    let mut payload = Vec::with_capacity(180 * 1024);
    payload.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    for i in 8..(180 * 1024) {
        payload.push(((i * 31 + 17) & 0xff) as u8);
    }

    conn.set_selection_owner(xwin, clipboard, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        wl.pump();
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::SelectionRequest(req) = ev && req.selection == clipboard && req.target == targets {
                let prop = if req.property == x11rb::NONE { req.target } else { req.property };
                conn.change_property32(PropMode::REPLACE, req.requestor, prop, AtomEnum::ATOM, &[targets, png_atom])
                    .unwrap();
                let notify = SelectionNotifyEvent {
                    response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: req.time,
                    requestor: req.requestor,
                    selection: req.selection,
                    target: req.target,
                    property: prop,
                };
                conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify).unwrap();
                conn.flush().unwrap();
            }
        }
        if wl.state.selection_offer.is_some() && wl.state.selection_mimes.iter().any(|m| m == "image/png") {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let offer = wl.state.selection_offer.clone().expect("image/png offer");
    let (mut reader, writer) = os_pipe_pair();
    offer.receive("image/png".into(), writer.as_fd());
    drop(writer);
    wl.pump();

    let received = Arc::new(Mutex::new(None::<Vec<u8>>));
    let recv_bg = received.clone();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        *recv_bg.lock().unwrap() = Some(buf);
    });

    let mut incr_state: Option<(XWindow, Atom, usize)> = None;
    let deadline = Instant::now() + Duration::from_secs(6);
    while received.lock().unwrap().is_none() && Instant::now() < deadline {
        wl.pump();
        while let Some(ev) = conn.poll_for_event().unwrap() {
            match ev {
                XEvent::SelectionRequest(req) if req.selection == clipboard && req.target == png_atom => {
                    let prop = if req.property == x11rb::NONE { req.target } else { req.property };
                    conn.change_window_attributes(
                        req.requestor,
                        &x11rb::protocol::xproto::ChangeWindowAttributesAux::new()
                            .event_mask(EventMask::PROPERTY_CHANGE),
                    )
                    .unwrap();
                    conn.change_property32(PropMode::REPLACE, req.requestor, prop, incr, &[payload.len() as u32])
                        .unwrap();
                    let notify = SelectionNotifyEvent {
                        response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                        sequence: 0,
                        time: req.time,
                        requestor: req.requestor,
                        selection: req.selection,
                        target: req.target,
                        property: prop,
                    };
                    conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify).unwrap();
                    conn.flush().unwrap();
                    incr_state = Some((req.requestor, prop, 0));
                }
                XEvent::PropertyNotify(pn) if pn.state == Property::DELETE => {
                    if let Some((req_win, prop, ref mut offset)) = incr_state
                        && pn.window == req_win
                        && pn.atom == prop
                    {
                        let end = (*offset + 60 * 1024).min(payload.len());
                        conn.change_property8(PropMode::REPLACE, req_win, prop, png_atom, &payload[*offset..end])
                            .unwrap();
                        conn.flush().unwrap();
                        *offset = end;
                        if end == payload.len() {
                            // Next PropertyNotify(DELETE) writes the 0-byte terminator.
                            if *offset == payload.len() && end == *offset {
                                // Handled on the next DELETE via empty slice `payload[len..len]`.
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let got = received.lock().unwrap().take().expect("received 180 KiB INCR PNG payload");
    assert_eq!(got.len(), payload.len(), "INCR binary payload length mismatch");
    assert_eq!(got, payload, "INCR binary image/png payload must match byte-for-byte");
}

#[test]
fn x11_live_xsettings_and_resource_manager_updates_on_scale_and_theme() {
    // Changing output scale and theme at runtime must live-update both
    // RESOURCE_MANAGER (Xft.dpi) and _XSETTINGS_SETTINGS (Net/ThemeName).
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let root = conn.setup().roots[screen_num].root;
    let _win = create_solid_x11_window(&conn, screen_num, 240, 180, 0x336688, "live\0LiveSet", "LiveSet");
    let _w = c.wait_window("LiveSet");

    let read_rm = || -> String {
        let r = conn
            .get_property(false, root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, 0, 64 * 1024)
            .unwrap()
            .reply()
            .unwrap();
        String::from_utf8_lossy(&r.value).into_owned()
    };
    assert!(read_rm().contains("Xft.dpi:\t96"), "initial Xft.dpi must be 96");

    // 1) Runtime output scale 1.0 -> 2.0 updates Xft.dpi to 192.
    c.ok(Request::OutputConfig {
        name: "HEADLESS-1".into(),
        mode: None,
        scale: Some(2.0),
        position: None,
        transform: None,
        enabled: None,
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while !read_rm().contains("Xft.dpi:\t192") && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(read_rm().contains("Xft.dpi:\t192"), "runtime scale 2x must update Xft.dpi to 192: {:?}", read_rm());

    // 2) Runtime theme switch Day -> Night updates XSETTINGS Net/ThemeName.
    let cfg_path = c.dir.join("config/aizome/settings.toml");
    std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
    std::fs::write(&cfg_path, "[appearance]\ntheme = \"night\"\n").unwrap();
    c.ok(Request::ReloadConfig);

    let xsettings_s0 = intern(&conn, "_XSETTINGS_S0");
    let xsettings_prop = intern(&conn, "_XSETTINGS_SETTINGS");
    let xsettings_win = conn.get_selection_owner(xsettings_s0).unwrap().reply().unwrap().owner;
    let mut xs_text = String::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let r = conn
            .get_property(false, xsettings_win, xsettings_prop, xsettings_prop, 0, 64 * 1024)
            .unwrap()
            .reply()
            .unwrap();
        xs_text = String::from_utf8_lossy(&r.value).into_owned();
        if xs_text.contains("Adwaita-dark") {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(xs_text.contains("Adwaita-dark"), "runtime Night theme reload must publish Adwaita-dark in XSETTINGS");
}

#[test]
fn x11_multi_monitor_offset_coords_and_output_disable_rescue() {
    // Test X11 window + OR popup on a secondary offset output (non-zero X & Y
    // with mixed scale), click hit-testing on the secondary monitor, and clean
    // rescue when that output is disabled.
    let mut opts = xwayland_opts(&[]);
    opts.outputs = &["1280x800@1", "1280x800@2"];
    let c = Compositor::start(opts);
    let display = wait_display(&c);

    // Position HEADLESS-2 at offset [1280, 120] to the right of HEADLESS-1.
    c.ok(Request::OutputConfig {
        name: "HEADLESS-2".into(),
        mode: None,
        scale: None,
        position: Some([1280, 120]),
        transform: None,
        enabled: None,
    });
    c.settle();

    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];
    let win = create_solid_x11_window(&conn, screen_num, 300, 220, 0x3355aa, "off\0OffsetWin", "OffsetWin");
    let w = c.wait_window("OffsetWin");
    c.ok(Request::Move { id: Some(w.id), x: 1360, y: 200 });
    c.settle();
    let moved = c.window("OffsetWin").unwrap();
    assert!(moved.geometry.x >= 1280, "OffsetWin should sit on HEADLESS-2: {:?}", moved.geometry);

    // Map an OR popup at offset global coordinates over OffsetWin and click it.
    let popup = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        popup,
        screen.root,
        (moved.geometry.x + 40) as i16,
        (moved.geometry.y + 40) as i16,
        100,
        70,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .override_redirect(1)
            .background_pixel(0x22cc55)
            .event_mask(EventMask::BUTTON_PRESS),
    )
    .unwrap();
    conn.map_window(popup).unwrap();
    fill_x11_window(&conn, popup, 100, 70, 0x22cc55);
    c.settle();

    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: (moved.geometry.x + 80) as f64, y: (moved.geometry.y + 70) as f64 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let mut hit_or = false;
    let deadline = Instant::now() + Duration::from_secs(4);
    while !hit_or && Instant::now() < deadline {
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::ButtonPress(bp) = ev && bp.event == popup {
                hit_or = true;
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(hit_or, "OR popup on offset secondary monitor must receive pointer clicks");
    let _ = win;

    // Disable HEADLESS-2 -> OffsetWin must be rescued onto HEADLESS-1 (x < 1280).
    c.ok(Request::OutputConfig {
        name: "HEADLESS-2".into(),
        mode: None,
        scale: None,
        position: None,
        transform: None,
        enabled: Some(false),
    });
    c.wait_windows("OffsetWin rescued to surviving output", |ws| {
        ws.iter().any(|w| w.app_id == "OffsetWin" && w.geometry.x >= 0 && w.geometry.x < 1280)
    });
}

#[test]
fn x11_net_wm_ping_hung_client_appears_in_recovery() {
    // An X11 client advertising _NET_WM_PING that stops answering pings must
    // receive _NET_WM_PING messages and show up with its real PID in Recovery.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];
    let wm_protocols = intern(&conn, "WM_PROTOCOLS");
    let wm_delete = intern(&conn, "WM_DELETE_WINDOW");
    let net_wm_ping = intern(&conn, "_NET_WM_PING");

    let win = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        win,
        screen.root,
        0,
        0,
        260,
        180,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new().background_pixel(0xaa3344),
    )
    .unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"hung\0HungX11")
        .unwrap();
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, b"HungX11")
        .unwrap();
    conn.change_property32(PropMode::REPLACE, win, wm_protocols, AtomEnum::ATOM, &[wm_delete, net_wm_ping]).unwrap();
    conn.map_window(win).unwrap();
    fill_x11_window(&conn, win, 260, 180, 0xaa3344);
    let _w = c.wait_window("HungX11");

    // Open Ctrl+Alt+Del recovery overlay (triggers _NET_WM_PING on X11 windows).
    c.ok(Request::Recovery { state: Some(true) });
    let mut saw_ping = false;
    let deadline = Instant::now() + Duration::from_secs(4);
    while !saw_ping && Instant::now() < deadline {
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::ClientMessage(cm) = ev
                && cm.window == win
                && cm.type_ == wm_protocols
                && cm.data.as_data32()[0] == net_wm_ping
            {
                saw_ping = true;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(saw_ping, "opening Recovery overlay must send _NET_WM_PING to X11 window");

    let rec = match c.request(Request::RecoveryState) {
        aizome_ipc::Response::Recovery { state } => state,
        other => panic!("unexpected RecoveryState: {other:?}"),
    };
    assert!(
        rec.apps.iter().any(|a| a.app_id == "HungX11" && a.pids.contains(&(std::process::id() as i32))),
        "Recovery overlay must list HungX11 with its real XRes PID: {:?}",
        rec.apps
    );
    c.ok(Request::Recovery { state: Some(false) });
}

#[test]
fn x11_client_moveresize_move_resize_and_cancel() {
    // Regression test for _NET_WM_MOVERESIZE (move = 8, bottom-right resize = 4,
    // and cancel = 11).
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];
    let net_mr = intern(&conn, "_NET_WM_MOVERESIZE");

    let win = create_solid_x11_window(&conn, screen_num, 260, 180, 0x3377aa, "mr\0MoveResize", "MoveResize");
    let w = c.wait_window("MoveResize");
    c.ok(Request::Move { id: Some(w.id), x: 200, y: 150 });
    c.settle();
    let start = c.window("MoveResize").unwrap();
    let (cx, cy) = centre(&start);

    // 1) Press left button inside MoveResize, send _NET_WM_MOVERESIZE Move (8), drag +80,+50.
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: cx, y: cy },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
        ],
    );
    c.settle();
    let move_msg = ClientMessageEvent::new(32, win, net_mr, [cx as u32, cy as u32, 8, 1, 1]);
    conn.send_event(false, screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, move_msg)
        .unwrap();
    conn.flush().unwrap();
    c.settle();

    synth(&c, vec![Synthetic::PointerMotion { x: cx + 80.0, y: cy + 50.0 }]);
    c.settle();
    let moved = c.window("MoveResize").unwrap();
    assert!(moved.geometry.x > start.geometry.x + 50, "client Move must move X11 window: {moved:?}");

    // 2) Cancel active move via _NET_WM_MOVERESIZE_CANCEL (11) while button is still held.
    let cancel_msg = ClientMessageEvent::new(32, win, net_mr, [0, 0, 11, 1, 1]);
    conn.send_event(false, screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, cancel_msg)
        .unwrap();
    conn.flush().unwrap();
    c.settle();
    let after_cancel_x = c.window("MoveResize").unwrap().geometry.x;
    synth(&c, vec![Synthetic::PointerMotion { x: cx + 160.0, y: cy + 100.0 }]);
    c.settle();
    assert_eq!(
        c.window("MoveResize").unwrap().geometry.x,
        after_cancel_x,
        "_NET_WM_MOVERESIZE_CANCEL must stop the move grab immediately"
    );
    synth(&c, vec![Synthetic::PointerButton { button: "left".into(), pressed: false }]);
    c.settle();

    // 3) Client-initiated BottomRight resize (4).
    let before_rz = c.window("MoveResize").unwrap();
    let (rx, ry) = centre(&before_rz);
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: rx, y: ry },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
        ],
    );
    c.settle();
    let rz_msg = ClientMessageEvent::new(32, win, net_mr, [rx as u32, ry as u32, 4, 1, 1]);
    conn.send_event(false, screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, rz_msg)
        .unwrap();
    conn.flush().unwrap();
    c.settle();
    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: rx + 70.0, y: ry + 40.0 },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    c.settle();
    // Repaint at configured size so X11 commits the resized buffer.
    let mut new_size = None;
    while let Some(ev) = conn.poll_for_event().unwrap() {
        if let XEvent::ConfigureNotify(cfg) = ev && cfg.window == win {
            new_size = Some((cfg.width, cfg.height));
        }
    }
    if let Some((nw, nh)) = new_size {
        fill_x11_window(&conn, win, nw, nh, 0x3377aa);
    }
    c.wait_windows("MoveResize grew via client resize", |ws| {
        ws.iter().any(|w| w.app_id == "MoveResize" && w.geometry.w > before_rz.geometry.w + 40)
    });
}

#[test]
fn x11_fullscreen_with_or_popup_renders_above_and_receives_clicks() {
    // An X11 OR popup opened over a Fullscreen X11 window must render above it
    // and receive pointer clicks.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];

    let win = create_solid_x11_window(&conn, screen_num, 400, 300, 0x1122aa, "fs\0FsOr", "FsOr");
    let w = c.wait_window("FsOr");
    c.ok(Request::Fullscreen { id: Some(w.id), state: Some(true) });
    c.wait_windows("FsOr fullscreen", |ws| ws.iter().any(|win| win.id == w.id && win.fullscreen));
    fill_x11_window(&conn, win, 1280, 800, 0x1122aa);
    wait_pixel(&c, 640, 400, rgb(0x1122aa), Duration::from_secs(4), "fullscreen blue visible");

    let popup = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        popup,
        screen.root,
        580,
        360,
        120,
        80,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .override_redirect(1)
            .background_pixel(0xee3322)
            .event_mask(EventMask::BUTTON_PRESS),
    )
    .unwrap();
    conn.map_window(popup).unwrap();
    fill_x11_window(&conn, popup, 120, 80, 0xee3322);
    wait_pixel(&c, 640, 400, rgb(0xee3322), Duration::from_secs(4), "OR popup visible over fullscreen");

    synth(
        &c,
        vec![
            Synthetic::PointerMotion { x: 640.0, y: 400.0 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    );
    let mut clicked_or = false;
    let deadline = Instant::now() + Duration::from_secs(4);
    while !clicked_or && Instant::now() < deadline {
        while let Some(ev) = conn.poll_for_event().unwrap() {
            if let XEvent::ButtonPress(bp) = ev && bp.event == popup {
                clicked_or = true;
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(clicked_or, "OR popup above fullscreen X11 window must receive pointer clicks");
}

#[test]
fn x11_motif_live_csd_toggle_and_hidden_wm_state_on_minimize_and_desk_switch() {
    // 1) Live _MOTIF_WM_HINTS decorations toggle CSD <-> SSD.
    // 2) Minimise/Unminimise and Desk switch sync _NET_WM_STATE_HIDDEN + WM_STATE.
    let c = Compositor::start(xwayland_opts(&[]));
    let display = wait_display(&c);
    let (conn, screen_num) = connect_x11(&display);
    let motif = intern(&conn, "_MOTIF_WM_HINTS");
    let net_wm_state = intern(&conn, "_NET_WM_STATE");
    let net_hidden = intern(&conn, "_NET_WM_STATE_HIDDEN");
    let wm_state = intern(&conn, "WM_STATE");

    let win = create_solid_x11_window(&conn, screen_num, 280, 200, 0x448866, "mwm\0MotifState", "MotifState");
    let w = c.wait_window("MotifState");
    assert!(!w.client_side_decorations, "default X11 window must start SSD");

    // Live toggle SSD -> CSD -> SSD.
    conn.change_property32(PropMode::REPLACE, win, motif, motif, &[2, 0, 0, 0, 0]).unwrap();
    conn.flush().unwrap();
    c.wait_windows("switched to CSD", |ws| ws.iter().any(|x| x.id == w.id && x.client_side_decorations));

    conn.change_property32(PropMode::REPLACE, win, motif, motif, &[2, 0, 1, 0, 0]).unwrap();
    conn.flush().unwrap();
    c.wait_windows("switched back to SSD", |ws| ws.iter().any(|x| x.id == w.id && !x.client_side_decorations));

    let read_hidden_and_wm_state = || -> (bool, Option<u32>) {
        let states: Vec<u32> = conn
            .get_property(false, win, net_wm_state, AtomEnum::ATOM, 0, 64)
            .unwrap()
            .reply()
            .unwrap()
            .value32()
            .map(|v| v.collect())
            .unwrap_or_default();
        let ws = conn
            .get_property(false, win, wm_state, wm_state, 0, 4)
            .unwrap()
            .reply()
            .unwrap()
            .value32()
            .and_then(|mut v| v.next());
        (states.contains(&net_hidden), ws)
    };

    // Minimize -> HIDDEN + IconicState (3).
    c.ok(Request::Minimise { id: Some(w.id) });
    c.settle();
    assert_eq!(read_hidden_and_wm_state(), (true, Some(3)), "minimized X11 window must set HIDDEN + IconicState");

    // Unminimize -> cleared + NormalState (1).
    c.ok(Request::Unminimise { id: w.id });
    c.settle();
    assert_eq!(read_hidden_and_wm_state(), (false, Some(1)), "unminimized X11 window must clear HIDDEN + NormalState");

    // Switch to Desk 2 -> HIDDEN + IconicState (3); switch back -> NormalState (1).
    c.ok(Request::AddDesk { name: "Two".into(), folder: None, index: None });
    c.ok(Request::SetDesk { desk: DeskSel::Index(2), output: None });
    c.settle();
    assert_eq!(read_hidden_and_wm_state(), (true, Some(3)), "off-desk X11 window must set HIDDEN + IconicState");

    c.ok(Request::SetDesk { desk: DeskSel::Index(1), output: None });
    c.settle();
    assert_eq!(read_hidden_and_wm_state(), (false, Some(1)), "returned-desk X11 window must clear HIDDEN + NormalState");
}

#[test]
fn x11_net_active_window_policy_and_eager_xwayland_parity() {
    // 1) --eager-xwayland spawns Xwayland immediately at compositor start.
    // 2) _NET_ACTIVE_WINDOW from same-app X11 window transfers focus without urgency.
    // 3) _NET_ACTIVE_WINDOW while a Wayland window holds focus marks urgent without stealing.
    let c = Compositor::start(xwayland_opts(&["--eager-xwayland"]));
    let display = wait_display(&c);
    let deadline = Instant::now() + Duration::from_secs(5);
    while find_xwayland_children(c.pid()).is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(!find_xwayland_children(c.pid()).is_empty(), "--eager-xwayland must spawn Xwayland before any client");

    let (conn, screen_num) = connect_x11(&display);
    let screen = &conn.setup().roots[screen_num];
    let net_active = intern(&conn, "_NET_ACTIVE_WINDOW");

    let win_a = create_solid_x11_window(&conn, screen_num, 240, 180, 0x3366aa, "act\0ActA", "ActA");
    let wa = c.wait_window("ActA");
    let win_b = create_solid_x11_window(&conn, screen_num, 240, 180, 0xaa6633, "act\0ActB", "ActB");
    let wb = c.wait_window("ActB");
    c.ok(Request::Focus { id: wb.id });
    c.settle();
    assert!(c.window("ActB").unwrap().focused);

    // Same-PID X11 app activating its sibling window ActA -> focus transfers cleanly.
    let msg_a = ClientMessageEvent::new(32, win_a, net_active, [1, 0, win_b, 0, 0]);
    conn.send_event(false, screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, msg_a)
        .unwrap();
    conn.flush().unwrap();
    c.wait_windows("same-PID _NET_ACTIVE_WINDOW focuses ActA", |ws| {
        ws.iter().any(|w| w.id == wa.id && w.focused && !w.urgent)
    });

    // Focus a Wayland window, then send _NET_ACTIVE_WINDOW from X11 -> must NOT steal focus; marks urgent.
    let _wl = c.client(Spec::new("org.example.wlguard", 0x33aa55).size(260, 180));
    let w_wl = c.wait_window("org.example.wlguard");
    c.ok(Request::Focus { id: w_wl.id });
    c.settle();
    assert!(c.window("org.example.wlguard").unwrap().focused);

    let msg_b = ClientMessageEvent::new(32, win_b, net_active, [1, 0, win_a, 0, 0]);
    conn.send_event(false, screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, msg_b)
        .unwrap();
    conn.flush().unwrap();
    c.wait_windows("cross-app _NET_ACTIVE_WINDOW marks ActB urgent without stealing focus", |ws| {
        ws.iter().any(|w| w.id == wb.id && w.urgent && !w.focused)
    });
    assert!(c.window("org.example.wlguard").unwrap().focused, "Wayland window must keep focus");
}

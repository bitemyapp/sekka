//! End-to-end HDR & colour-management integration tests against a real headless
//! `aizome` compositor:
//! - IPC `output-config` HDR toggle, `sdr_brightness` validation, `settings.toml`
//!   persistence/reload, `--headless-output ...+hdr`, and pixman rejection.
//! - `wp_color_management_v1` (versions 1, 2, 3) and `wp_color_representation_v1`
//!   protocol conformance, error handling, output descriptions, and surface
//!   preferred-description feedback across SDR ↔ HDR display moves.
//! - Real PQ HDR client rendering on an HDR GLES output (with Full effects blur
//!   and Night Light enabled) plus BT.2390 tone-mapped SDR screenshots.

mod common;

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use aizome_ipc::{Client, Event, OutputInfo, Request, Response};
use common::*;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_output, wl_registry, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::wp::color_management::v1::client::{
    wp_color_management_output_v1 as cm_output, wp_color_management_surface_feedback_v1 as cm_feedback,
    wp_color_management_surface_v1 as cm_surface, wp_color_manager_v1 as cm_manager,
    wp_image_description_creator_icc_v1 as icc_creator, wp_image_description_creator_params_v1 as params_creator,
    wp_image_description_info_v1 as desc_info, wp_image_description_v1 as img_desc,
};
use wayland_protocols::wp::color_representation::v1::client::{
    wp_color_representation_manager_v1 as cr_manager, wp_color_representation_surface_v1 as cr_surface,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

fn outputs(c: &Compositor) -> Vec<OutputInfo> {
    match c.request(Request::Outputs) {
        Response::Outputs { outputs } => outputs,
        r => panic!("{r:?}"),
    }
}

fn output(c: &Compositor, name: &str) -> OutputInfo {
    outputs(c).into_iter().find(|o| o.name == name).unwrap_or_else(|| panic!("no {name}"))
}

fn renderer_is_gles(c: &Compositor) -> bool {
    match c.request(Request::Stats { reset: false }) {
        Response::Stats { stats } => stats.renderer == "gles",
        r => panic!("{r:?}"),
    }
}

fn hdr_req(name: &str, hdr: Option<bool>, sdr_brightness: Option<u32>) -> Request {
    Request::OutputConfig {
        name: name.into(),
        mode: None,
        scale: None,
        position: None,
        transform: None,
        enabled: None,
        hdr,
        sdr_brightness,
    }
}

#[test]
fn hdr_ipc_toggle_config_reload_and_pixman_rejection() {
    // 1. Pixman backend must report hdr_supported = false and reject enabling HDR.
    let pix = Compositor::start(Options { renderer: Some("pixman"), ..Default::default() });
    let o = output(&pix, "HEADLESS-1");
    assert!(!o.hdr_supported && !o.hdr);
    assert!(matches!(pix.request(hdr_req("HEADLESS-1", Some(true), None)), Response::Error { .. }));
    drop(pix);

    // 2. GLES backend: toggle HDR, adjust sdr_brightness, verify Night Light & events.
    let c = Compositor::start(Options { renderer: Some("gles"), ..Default::default() });
    if !renderer_is_gles(&c) {
        eprintln!("skipping GLES HDR IPC test: no render node available");
        return;
    }
    let o = output(&c, "HEADLESS-1");
    assert!(o.hdr_supported, "headless GLES output should support HDR: {o:?}");
    assert!(!o.hdr);
    assert_eq!(o.max_luminance, Some(1000));

    let mut events = Client::connect_to(&c.ipc).unwrap().events().unwrap();
    events.stream().set_read_timeout(Some(Duration::from_secs(3))).unwrap();

    c.ok(hdr_req("HEADLESS-1", Some(true), Some(250)));
    let o = output(&c, "HEADLESS-1");
    assert!(o.hdr && o.sdr_brightness == 250 && o.gamma, "{o:?}");

    // Verify outputs-changed event reflected HDR state.
    let mut saw_hdr_event = false;
    for ev in &mut events {
        if let Ok(Event::OutputsChanged { outputs }) = ev
            && outputs.iter().any(|x| x.name == "HEADLESS-1" && x.hdr && x.sdr_brightness == 250)
        {
            saw_hdr_event = true;
            break;
        }
    }
    assert!(saw_hdr_event, "expected outputs-changed event with hdr=true, sdr_brightness=250");

    // Night Light reports the HDR output as capable.
    match c.request(Request::NightLight { enabled: Some(true), temperature: Some(3600) }) {
        Response::NightLight { state } => {
            assert!(state.outputs.contains(&"HEADLESS-1".to_string()), "{state:?}");
        }
        r => panic!("{r:?}"),
    }

    // Out-of-range sdr_brightness must fail cleanly.
    assert!(matches!(c.request(hdr_req("HEADLESS-1", None, Some(20))), Response::Error { .. }));
    assert!(matches!(c.request(hdr_req("HEADLESS-1", None, Some(900))), Response::Error { .. }));

    // Turn HDR off again.
    c.ok(hdr_req("HEADLESS-1", Some(false), None));
    assert!(!output(&c, "HEADLESS-1").hdr);

    // Config reload applies [[outputs]] hdr & sdr_brightness live.
    std::fs::write(
        c.dir.join("config/aizome/settings.toml"),
        "[[outputs]]\nname = \"HEADLESS-1\"\nhdr = true\nsdr_brightness = 300\n",
    )
    .unwrap();
    c.ok(Request::ReloadConfig);
    let o = output(&c, "HEADLESS-1");
    assert!(o.hdr && o.sdr_brightness == 300, "{o:?}");

    // 3. Startup CLI flag `--headless-output ...+hdr` enables HDR immediately.
    let c_cli =
        Compositor::start(Options { outputs: &["1280x800@1+hdr"], renderer: Some("gles"), ..Default::default() });
    let o_cli = output(&c_cli, "HEADLESS-1");
    assert!(o_cli.hdr && o_cli.sdr_brightness == 203, "{o_cli:?}");
}

// ---- Wayland colour-management & colour-representation test client --------

#[derive(Default)]
struct ColorClient {
    intents: Vec<cm_manager::RenderIntent>,
    features: Vec<cm_manager::Feature>,
    tfs: Vec<cm_manager::TransferFunction>,
    primaries: Vec<cm_manager::Primaries>,
    cm_done: bool,
    alpha_modes: Vec<cr_surface::AlphaMode>,
    coeff_ranges: Vec<(cr_surface::Coefficients, cr_surface::Range)>,
    cr_done: bool,

    output_desc_changes: u32,
    preferred_ids: Vec<u64>,
    ready_ids: Vec<u64>,
    failed_causes: Vec<img_desc::Cause>,

    last_primaries_named: Option<cm_manager::Primaries>,
    last_tf_named: Option<cm_manager::TransferFunction>,
    last_luminances: Option<(u32, u32, u32)>,
    has_target_primaries: bool,
    has_target_luminance: bool,
    info_done_count: u32,

    configured: bool,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for ColorClient {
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

macro_rules! noop {
    ($($t:ty),*) => {$(
        impl Dispatch<$t, ()> for ColorClient {
            fn event(
                _: &mut Self,
                _: &$t,
                _: <$t as wayland_client::Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {}
        }
    )*};
}

noop!(
    wl_compositor::WlCompositor,
    wl_surface::WlSurface,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    wl_output::WlOutput,
    xdg_toplevel::XdgToplevel,
    cm_surface::WpColorManagementSurfaceV1,
    params_creator::WpImageDescriptionCreatorParamsV1,
    icc_creator::WpImageDescriptionCreatorIccV1,
    cr_surface::WpColorRepresentationSurfaceV1
);

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for ColorClient {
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

impl Dispatch<xdg_surface::XdgSurface, ()> for ColorClient {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            state.configured = true;
        }
    }
}

impl Dispatch<cm_manager::WpColorManagerV1, ()> for ColorClient {
    fn event(
        s: &mut Self,
        _: &cm_manager::WpColorManagerV1,
        event: cm_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            cm_manager::Event::SupportedIntent { render_intent: WEnum::Value(i) } => s.intents.push(i),
            cm_manager::Event::SupportedFeature { feature: WEnum::Value(f) } => s.features.push(f),
            cm_manager::Event::SupportedTfNamed { tf: WEnum::Value(t) } => s.tfs.push(t),
            cm_manager::Event::SupportedPrimariesNamed { primaries: WEnum::Value(p) } => s.primaries.push(p),
            cm_manager::Event::Done => s.cm_done = true,
            _ => {}
        }
    }
}

impl Dispatch<cm_output::WpColorManagementOutputV1, ()> for ColorClient {
    fn event(
        s: &mut Self,
        _: &cm_output::WpColorManagementOutputV1,
        event: cm_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let cm_output::Event::ImageDescriptionChanged = event {
            s.output_desc_changes += 1;
        }
    }
}

impl Dispatch<cm_feedback::WpColorManagementSurfaceFeedbackV1, ()> for ColorClient {
    fn event(
        s: &mut Self,
        _: &cm_feedback::WpColorManagementSurfaceFeedbackV1,
        event: cm_feedback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            cm_feedback::Event::PreferredChanged { identity } => s.preferred_ids.push(identity as u64),
            cm_feedback::Event::PreferredChanged2 { identity_hi, identity_lo } => {
                s.preferred_ids.push(((identity_hi as u64) << 32) | identity_lo as u64);
            }
            _ => {}
        }
    }
}

impl Dispatch<img_desc::WpImageDescriptionV1, ()> for ColorClient {
    fn event(
        s: &mut Self,
        _: &img_desc::WpImageDescriptionV1,
        event: img_desc::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            img_desc::Event::Ready { identity } => s.ready_ids.push(identity as u64),
            img_desc::Event::Ready2 { identity_hi, identity_lo } => {
                s.ready_ids.push(((identity_hi as u64) << 32) | identity_lo as u64);
            }
            img_desc::Event::Failed { cause: WEnum::Value(c), .. } => s.failed_causes.push(c),
            _ => {}
        }
    }
}

impl Dispatch<desc_info::WpImageDescriptionInfoV1, ()> for ColorClient {
    fn event(
        s: &mut Self,
        _: &desc_info::WpImageDescriptionInfoV1,
        event: desc_info::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            desc_info::Event::PrimariesNamed { primaries: WEnum::Value(p) } => s.last_primaries_named = Some(p),
            desc_info::Event::TfNamed { tf: WEnum::Value(t) } => s.last_tf_named = Some(t),
            desc_info::Event::Luminances { min_lum, max_lum, reference_lum } => {
                s.last_luminances = Some((min_lum, max_lum, reference_lum));
            }
            desc_info::Event::TargetPrimaries { .. } => s.has_target_primaries = true,
            desc_info::Event::TargetLuminance { .. } => s.has_target_luminance = true,
            desc_info::Event::Done => s.info_done_count += 1,
            _ => {}
        }
    }
}

impl Dispatch<cr_manager::WpColorRepresentationManagerV1, ()> for ColorClient {
    fn event(
        s: &mut Self,
        _: &cr_manager::WpColorRepresentationManagerV1,
        event: cr_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            cr_manager::Event::SupportedAlphaMode { alpha_mode: WEnum::Value(m) } => s.alpha_modes.push(m),
            cr_manager::Event::SupportedCoefficientsAndRanges {
                coefficients: WEnum::Value(c),
                range: WEnum::Value(r),
            } => s.coeff_ranges.push((c, r)),
            cr_manager::Event::Done => s.cr_done = true,
            _ => {}
        }
    }
}

fn fetch_info(
    desc: &img_desc::WpImageDescriptionV1,
    queue: &mut wayland_client::EventQueue<ColorClient>,
    st: &mut ColorClient,
    qh: &QueueHandle<ColorClient>,
) {
    let target = st.info_done_count + 1;
    st.has_target_primaries = false;
    st.has_target_luminance = false;
    let _info = desc.get_information(qh, ());
    let deadline = Instant::now() + Duration::from_secs(5);
    while st.info_done_count < target {
        assert!(Instant::now() < deadline, "timed out waiting for wp_image_description_info_v1.done");
        queue.roundtrip(st).unwrap();
    }
    assert!(st.has_target_primaries, "parametric info must emit target_primaries");
    assert!(st.has_target_luminance, "parametric info must emit target_luminance");
}

fn shm_buffer(shm: &wl_shm::WlShm, qh: &QueueHandle<ColorClient>, w: i32, h: i32, bytes: &[u8]) -> wl_buffer::WlBuffer {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("aizome-hdr-shm-{}-{n}", std::process::id()));
    let mut file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    file.write_all(bytes).unwrap();
    file.flush().unwrap();
    let pool = shm.create_pool(file.as_fd(), w * h * 4, qh, ());
    let buf = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, qh, ());
    pool.destroy();
    buf
}

#[test]
fn color_management_v3_v1_and_color_representation_conformance() {
    let c = Compositor::start(Options { renderer: Some("gles"), ..Default::default() });
    if !renderer_is_gles(&c) {
        eprintln!("skipping GLES protocol test: no render node available");
        return;
    }

    // --- Version 3 client ---
    let conn = Connection::from_socket(UnixStream::connect(c.dir.join(&c.socket)).unwrap()).unwrap();
    let (globals, mut queue) = registry_queue_init::<ColorClient>(&conn).unwrap();
    let qh = queue.handle();
    let mut st = ColorClient::default();

    let comp: wl_compositor::WlCompositor = globals.bind(&qh, 6..=6, ()).unwrap();
    let out: wl_output::WlOutput = globals.bind(&qh, 4..=4, ()).unwrap();
    let cm: cm_manager::WpColorManagerV1 = globals.bind(&qh, 3..=3, ()).expect("wp_color_manager_v1 v3");
    let cr: cr_manager::WpColorRepresentationManagerV1 =
        globals.bind(&qh, 1..=1, ()).expect("wp_color_representation_manager_v1 v1");
    queue.roundtrip(&mut st).unwrap();

    assert!(st.cm_done, "wp_color_manager_v1 must emit done");
    assert!(st.intents.contains(&cm_manager::RenderIntent::Perceptual));
    assert!(st.intents.contains(&cm_manager::RenderIntent::AbsoluteNoAdaptation));
    assert!(st.features.contains(&cm_manager::Feature::Parametric));
    assert!(st.features.contains(&cm_manager::Feature::WindowsScrgb));
    assert!(st.features.contains(&cm_manager::Feature::WindowsBt2100));
    assert!(!st.features.contains(&cm_manager::Feature::IccV2V4), "ICC must not be advertised");
    assert!(st.tfs.contains(&cm_manager::TransferFunction::CompoundPower24));
    assert!(st.tfs.contains(&cm_manager::TransferFunction::St2084Pq));
    assert!(st.tfs.contains(&cm_manager::TransferFunction::Hlg));
    assert!(st.tfs.contains(&cm_manager::TransferFunction::ExtLinear));
    assert!(st.primaries.contains(&cm_manager::Primaries::Bt2020));
    assert!(st.primaries.contains(&cm_manager::Primaries::DisplayP3));

    assert!(st.cr_done, "wp_color_representation_manager_v1 must emit done");
    assert!(st.alpha_modes.contains(&cr_surface::AlphaMode::PremultipliedElectrical));
    assert!(st.alpha_modes.contains(&cr_surface::AlphaMode::PremultipliedOptical));
    assert!(st.alpha_modes.contains(&cr_surface::AlphaMode::Straight));
    assert!(st.coeff_ranges.contains(&(cr_surface::Coefficients::Bt2020, cr_surface::Range::Full)));

    // Output description starts as sRGB, then switches to BT.2020 PQ when HDR turns on.
    let cm_out = cm.get_output(&out, &qh, ());
    let desc_sdr = cm_out.get_image_description(&qh, ());
    queue.roundtrip(&mut st).unwrap();
    fetch_info(&desc_sdr, &mut queue, &mut st, &qh);
    assert_eq!(st.last_primaries_named, Some(cm_manager::Primaries::Srgb));
    assert_eq!(st.last_tf_named, Some(cm_manager::TransferFunction::CompoundPower24));

    c.ok(hdr_req("HEADLESS-1", Some(true), Some(240)));
    queue.roundtrip(&mut st).unwrap();
    assert!(st.output_desc_changes >= 1, "expected image_description_changed on HDR enable");

    let desc_hdr = cm_out.get_image_description(&qh, ());
    queue.roundtrip(&mut st).unwrap();
    fetch_info(&desc_hdr, &mut queue, &mut st, &qh);
    assert_eq!(st.last_primaries_named, Some(cm_manager::Primaries::Bt2020));
    assert_eq!(st.last_tf_named, Some(cm_manager::TransferFunction::St2084Pq));
    let (_, max_lum, ref_lum) = st.last_luminances.expect("luminances");
    assert_eq!(max_lum, 1000);
    assert_eq!(ref_lum, 240);

    // Parametric creator + windows_scrgb + windows_bt2100 + color representation on a surface.
    let surf = comp.create_surface(&qh, ());
    let cms = cm.get_surface(&surf, &qh, ());
    let crs = cr.get_surface(&surf, &qh, ());
    let scrgb = cm.create_windows_scrgb(&qh, ());
    let bt2100 = cm.create_windows_bt2100(&qh, ());
    let creator = cm.create_parametric_creator(&qh, ());
    creator.set_primaries_named(cm_manager::Primaries::DisplayP3);
    creator.set_tf_power(22_000); // gamma 2.2
    let p3_desc = creator.create(&qh, ());
    queue.roundtrip(&mut st).unwrap();
    assert!(st.ready_ids.len() >= 5, "all created image descriptions must be ready");

    cms.set_image_description(&scrgb, cm_manager::RenderIntent::Perceptual);
    crs.set_alpha_mode(cr_surface::AlphaMode::Straight);
    crs.set_coefficients_and_range(cr_surface::Coefficients::Identity, cr_surface::Range::Full);
    surf.commit();
    queue.roundtrip(&mut st).unwrap();

    cms.set_image_description(&bt2100, cm_manager::RenderIntent::Relative);
    cms.set_image_description(&p3_desc, cm_manager::RenderIntent::Perceptual);
    cms.unset_image_description();
    surf.commit();
    queue.roundtrip(&mut st).unwrap();

    // --- Version 1 backwards-compatibility client ---
    let conn_v1 = Connection::from_socket(UnixStream::connect(c.dir.join(&c.socket)).unwrap()).unwrap();
    let (globals_v1, mut queue_v1) = registry_queue_init::<ColorClient>(&conn_v1).unwrap();
    let qh_v1 = queue_v1.handle();
    let mut st_v1 = ColorClient::default();
    let cm_v1: cm_manager::WpColorManagerV1 = globals_v1.bind(&qh_v1, 1..=1, ()).expect("v1 bind");
    queue_v1.roundtrip(&mut st_v1).unwrap();
    assert!(st_v1.cm_done);
    assert!(st_v1.tfs.contains(&cm_manager::TransferFunction::Srgb));
    assert!(st_v1.tfs.contains(&cm_manager::TransferFunction::ExtSrgb));
    assert!(!st_v1.features.contains(&cm_manager::Feature::WindowsBt2100));
    let scrgb_v1 = cm_v1.create_windows_scrgb(&qh_v1, ());
    queue_v1.roundtrip(&mut st_v1).unwrap();
    assert_eq!(st_v1.ready_ids.len(), 1);
    drop(scrgb_v1);

    // --- Protocol error enforcement: create_icc_creator must trigger UnsupportedFeature ---
    let conn_err = Connection::from_socket(UnixStream::connect(c.dir.join(&c.socket)).unwrap()).unwrap();
    let (globals_err, mut queue_err) = registry_queue_init::<ColorClient>(&conn_err).unwrap();
    let qh_err = queue_err.handle();
    let mut st_err = ColorClient::default();
    let cm_err: cm_manager::WpColorManagerV1 = globals_err.bind(&qh_err, 3..=3, ()).unwrap();
    let _icc = cm_err.create_icc_creator(&qh_err, ());
    assert!(queue_err.roundtrip(&mut st_err).is_err(), "create_icc_creator must raise a protocol error");

    // --- Protocol error enforcement: get_information on client-created description ---
    let conn_err2 = Connection::from_socket(UnixStream::connect(c.dir.join(&c.socket)).unwrap()).unwrap();
    let (globals_err2, mut queue_err2) = registry_queue_init::<ColorClient>(&conn_err2).unwrap();
    let qh_err2 = queue_err2.handle();
    let mut st_err2 = ColorClient::default();
    let cm_err2: cm_manager::WpColorManagerV1 = globals_err2.bind(&qh_err2, 3..=3, ()).unwrap();
    let d_client = cm_err2.create_windows_scrgb(&qh_err2, ());
    queue_err2.roundtrip(&mut st_err2).unwrap();
    let _bad_info = d_client.get_information(&qh_err2, ());
    assert!(queue_err2.roundtrip(&mut st_err2).is_err(), "get_information on client description must error");
}

#[test]
fn surface_feedback_tracks_moving_between_sdr_and_hdr_outputs() {
    let c = Compositor::start(Options {
        outputs: &["1280x800@1", "1280x800@1+hdr"],
        renderer: Some("gles"),
        ..Default::default()
    });
    if !renderer_is_gles(&c) {
        eprintln!("skipping GLES feedback test: no render node available");
        return;
    }

    let conn = Connection::from_socket(UnixStream::connect(c.dir.join(&c.socket)).unwrap()).unwrap();
    let (globals, mut queue) = registry_queue_init::<ColorClient>(&conn).unwrap();
    let qh = queue.handle();
    let mut st = ColorClient::default();

    let comp: wl_compositor::WlCompositor = globals.bind(&qh, 6..=6, ()).unwrap();
    let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).unwrap();
    let wm: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=6, ()).unwrap();
    let cm: cm_manager::WpColorManagerV1 = globals.bind(&qh, 3..=3, ()).unwrap();

    let surf = comp.create_surface(&qh, ());
    let fb = cm.get_surface_feedback(&surf, &qh, ());
    let xdg = wm.get_xdg_surface(&surf, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    top.set_app_id("test.hdr.feedback".into());
    surf.commit();
    while !st.configured {
        queue.blocking_dispatch(&mut st).unwrap();
    }
    let buf = shm_buffer(&shm, &qh, 200, 200, &[0x80, 0x80, 0x80, 0xff].repeat(200 * 200));
    surf.attach(Some(&buf), 0, 0);
    surf.commit();
    queue.roundtrip(&mut st).unwrap();

    let win = c.wait_window("test.hdr.feedback");
    assert_eq!(win.output.as_deref(), Some("HEADLESS-1"));

    // Initial preferred description on HEADLESS-1 (SDR) must be sRGB.
    let p0 = fb.get_preferred(&qh, ());
    queue.roundtrip(&mut st).unwrap();
    fetch_info(&p0, &mut queue, &mut st, &qh);
    assert_eq!(st.last_tf_named, Some(cm_manager::TransferFunction::CompoundPower24));

    // Move the window to HEADLESS-2 (HDR): preferred_changed2 must fire and report BT2020 PQ!
    st.preferred_ids.clear();
    c.ok(Request::Move { id: Some(win.id), x: 1400, y: 120 });
    let deadline = Instant::now() + Duration::from_secs(5);
    while st.preferred_ids.is_empty() && Instant::now() < deadline {
        queue.roundtrip(&mut st).unwrap();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!st.preferred_ids.is_empty(), "moving window onto HDR output must emit preferred_changed2");

    let p1 = fb.get_preferred(&qh, ());
    queue.roundtrip(&mut st).unwrap();
    fetch_info(&p1, &mut queue, &mut st, &qh);
    assert_eq!(st.last_primaries_named, Some(cm_manager::Primaries::Bt2020));
    assert_eq!(st.last_tf_named, Some(cm_manager::TransferFunction::St2084Pq));
    assert_eq!(st.last_luminances.map(|(_, _, r)| r), Some(203));

    // Adjusting SDR brightness on HEADLESS-2 updates preferred_changed2 with new reference_lum.
    st.preferred_ids.clear();
    c.ok(hdr_req("HEADLESS-2", None, Some(320)));
    queue.roundtrip(&mut st).unwrap();
    assert!(!st.preferred_ids.is_empty(), "changing sdr_brightness must emit preferred_changed2");
    let p2 = fb.get_preferred(&qh, ());
    queue.roundtrip(&mut st).unwrap();
    fetch_info(&p2, &mut queue, &mut st, &qh);
    assert_eq!(st.last_luminances.map(|(_, _, r)| r), Some(320));
}

#[test]
fn hdr_pq_window_renders_with_blur_and_night_light_and_screenshots_tone_map() {
    let c = Compositor::start(Options {
        outputs: &["1280x800@1+hdr"],
        renderer: Some("gles"),
        settings: "[appearance]\neffects = \"full\"\n",
        ..Default::default()
    });
    if !renderer_is_gles(&c) {
        eprintln!("skipping GLES HDR screenshot test: no render node available");
        return;
    }

    let conn = Connection::from_socket(UnixStream::connect(c.dir.join(&c.socket)).unwrap()).unwrap();
    let (globals, mut queue) = registry_queue_init::<ColorClient>(&conn).unwrap();
    let qh = queue.handle();
    let mut st = ColorClient::default();

    let comp: wl_compositor::WlCompositor = globals.bind(&qh, 6..=6, ()).unwrap();
    let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).unwrap();
    let wm: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=6, ()).unwrap();
    let cm: cm_manager::WpColorManagerV1 = globals.bind(&qh, 3..=3, ()).unwrap();

    let surf = comp.create_surface(&qh, ());
    let cms = cm.get_surface(&surf, &qh, ());
    let xdg = wm.get_xdg_surface(&surf, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    top.set_app_id("test.hdr.pq".into());

    // Attach BT.2020 PQ description with MaxCLL = 1000 cd/m².
    let creator = cm.create_parametric_creator(&qh, ());
    creator.set_primaries_named(cm_manager::Primaries::Bt2020);
    creator.set_tf_named(cm_manager::TransferFunction::St2084Pq);
    creator.set_luminances(50, 1000, 203);
    creator.set_max_cll(1000);
    let pq_desc = creator.create(&qh, ());
    surf.commit();
    while !st.configured {
        queue.blocking_dispatch(&mut st).unwrap();
    }
    queue.roundtrip(&mut st).unwrap();

    // Build a 400x300 PQ-encoded buffer:
    // Left half = PQ 203 cd/m² white (code ~148/255), Right half = PQ 1000 cd/m² highlight (code ~192/255).
    let (w, h) = (400i32, 300i32);
    let mut bytes = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let v: u8 = if x < w / 2 { 148 } else { 192 };
            let i = ((y * w + x) * 4) as usize;
            bytes[i] = v;
            bytes[i + 1] = v;
            bytes[i + 2] = v;
            bytes[i + 3] = 255;
        }
    }
    let buf = shm_buffer(&shm, &qh, w, h, &bytes);
    cms.set_image_description(&pq_desc, cm_manager::RenderIntent::Perceptual);
    surf.attach(Some(&buf), 0, 0);
    surf.damage_buffer(0, 0, w, h);
    surf.commit();
    queue.roundtrip(&mut st).unwrap();

    let win = c.wait_window("test.hdr.pq");
    c.ok(Request::NightLight { enabled: Some(true), temperature: Some(3400) });
    c.settle();

    // Verify HDR rendering produced frames without errors.
    let Response::Stats { stats } = c.request(Request::Stats { reset: false }) else { panic!() };
    assert!(stats.outputs[0].frames_rendered > 0, "expected rendered HDR frames: {stats:?}");

    // Screenshot must tone-map the PQ window cleanly into bright sRGB (NOT raw washed-out 148/192!).
    let shot = c.screenshot();
    let left = shot.px(win.geometry.x + 80, win.geometry.y + 150);
    let right = shot.px(win.geometry.x + 320, win.geometry.y + 150);
    assert!(
        left[0] > 210 && left[1] > 210 && left[2] > 210,
        "203 cd/m² PQ reference white should tone-map to bright sRGB white (>210), got {left:?}"
    );
    assert!(
        right[0] >= left[0] && right[0] >= 245,
        "1000 cd/m² PQ highlight should tone-map near sRGB peak (>=245), got {right:?}"
    );
}

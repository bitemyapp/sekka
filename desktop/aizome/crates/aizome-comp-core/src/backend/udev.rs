//! The displays themselves: DRM/KMS through libseat, libinput, hotplug,
//! VT switching and every connected output, rendered with GLES (on each
//! GPU, through smithay's multi-GPU renderer) or pixman into dumb buffers.
//!
//! Frames are drawn only when something is queued: a damaged frame is
//! queued for scan-out and the next one waits for its vblank; an
//! undamaged one is dropped and nothing is submitted.
//!
//! Device and connector handling follow anvil's udev backend (smithay,
//! MIT licence: Copyright (c) 2017 Victor Berger and Victor Brekenfeld).

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use smithay::backend::allocator::Fourcc;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::dumb::DumbAllocator;
use smithay::backend::allocator::format::FormatSet;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::allocator::{Format as DrmFormat, Modifier};
use smithay::backend::drm::compositor::{FrameFlags, PrimaryPlaneElement};
use smithay::backend::drm::exporter::gbm::GbmFramebufferExporter;
use smithay::backend::drm::output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements};
use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmEvent, DrmEventMetadata, DrmEventTime, DrmNode, NodeType};
use smithay::backend::egl::context::ContextPriority;
use smithay::backend::egl::{EGLDevice, EGLDisplay};
use smithay::backend::input::InputEvent;
use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::renderer::element::RenderElementStates;
use smithay::backend::renderer::gles::{GlesRenderbuffer, GlesRenderer};
use smithay::backend::renderer::multigpu::gbm::GbmGlesBackend;
use smithay::backend::renderer::multigpu::{GpuManager, MultiRenderer};
use smithay::backend::renderer::pixman::PixmanRenderer;
use smithay::backend::renderer::sync::{Interrupted, SyncPoint};
use smithay::backend::renderer::{ImportDma, ImportMemWl, Renderer};
use smithay::backend::session::libseat::LibSeatSession;
use smithay::backend::session::{Event as SessionEvent, Session};
use smithay::backend::udev::{UdevBackend, UdevEvent, all_gpus, primary_gpu};
use smithay::desktop::utils::OutputPresentationFeedback;
use smithay::input::keyboard::LedState;
use smithay::output::{Mode as WlMode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{EventLoop, LoopHandle, RegistrationToken};
use smithay::reexports::drm::control::{Device as _, ModeTypeFlags, connector, crtc};
use smithay::reexports::input::{self as libinput, DeviceCapability, Libinput};
use smithay::reexports::rustix::fs::OFlags;
use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::DeviceFd;
use smithay::wayland::dmabuf::DmabufFeedbackBuilder;
use smithay::wayland::presentation::Refresh;
use tracing::{error, info, warn};

use super::{Capture, Frame, capture_with, post_frame, render_hdr_pass, scene_for, scene_for_target, take_feedback};
use crate::cli::RendererKind;
use crate::color::drm_hdr::DrmHdrConnector;
use crate::color::math::TargetSpace;
use crate::color::pipeline::{HdrPassState, probe_gles_hdr_support};
use crate::color::{OutputColorData, OutputColorState};
use crate::outputs::{OutputChange, OutputSerial};
use crate::render::OutputElement;
use crate::state::{Aizome, State};

const GLES_FORMATS: &[Fourcc] = &[Fourcc::Abgr2101010, Fourcc::Argb2101010, Fourcc::Abgr8888, Fourcc::Argb8888];
const PIXMAN_FORMATS: &[Fourcc] = &[Fourcc::Xrgb8888, Fourcc::Argb8888];

type Gpus = GpuManager<GbmGlesBackend<GlesRenderer, DrmDeviceFd>>;
type UdevRenderer<'a> =
    MultiRenderer<'a, 'a, GbmGlesBackend<GlesRenderer, DrmDeviceFd>, GbmGlesBackend<GlesRenderer, DrmDeviceFd>>;
type Feedback = Option<OutputPresentationFeedback>;
type GlesManager =
    DrmOutputManager<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, Feedback, DrmDeviceFd>;
type GlesOutput = DrmOutput<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, Feedback, DrmDeviceFd>;
type Dumb = std::sync::Arc<std::sync::Mutex<DumbAllocator>>;
type PixmanManager = DrmOutputManager<Dumb, DrmDeviceFd, Feedback, DrmDeviceFd>;
type PixmanOutput = DrmOutput<Dumb, DrmDeviceFd, Feedback, DrmDeviceFd>;

enum Renderers {
    Gles(Box<Gpus>),
    Pixman(PixmanRenderer),
}

enum Manager {
    Gles(GlesManager),
    Pixman(PixmanManager),
}

enum SurfaceOutput {
    Gles(Box<GlesOutput>),
    Pixman(Box<PixmanOutput>),
}

/// Which device and CRTC drive an output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UdevOutputId {
    node: DrmNode,
    crtc: crtc::Handle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Redraw {
    Idle,
    /// A frame is queued; the next waits for its vblank.
    WaitingForVBlank,
    /// A failed synchronization submitted no frame, so a timer replaces
    /// its missing vblank. Other events must not retry it in a tight loop.
    RetryAt {
        at: Instant,
        holds: Holds,
    },
}

/// How many times in a row a failed wait has held an output's frame back.
/// Each time the frame is tried again a refresh later; after
/// [`Holds::MOST`] it goes ahead without the wait. That frame may show
/// another output's tiles or be shown unfinished, but a wait that never
/// works again must not leave the display frozen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Holds(u8);

impl Holds {
    const MOST: u8 = 2;

    fn may_hold(self) -> bool {
        self.0 < Self::MOST
    }

    fn another(self) -> Holds {
        Holds(self.0.saturating_add(1))
    }
}

impl Redraw {
    fn due(self, now: Instant) -> bool {
        match self {
            Self::Idle => true,
            Self::WaitingForVBlank => false,
            Self::RetryAt { at, .. } => now >= at,
        }
    }

    /// How often a failed wait has held this output's frame back so far.
    fn holds(self) -> Holds {
        match self {
            Self::RetryAt { holds, .. } => holds,
            Self::Idle | Self::WaitingForVBlank => Holds::default(),
        }
    }

    /// Holds the frame back once more: it is tried again after `delay`.
    fn retry<D: 'static>(
        &mut self,
        holds: Holds,
        queued: &mut bool,
        handle: &LoopHandle<'static, D>,
        delay: Duration,
    ) -> Result<(), String> {
        let at = Instant::now() + delay.max(Duration::from_millis(1));
        *self = Self::RetryAt { at, holds: holds.another() };
        *queued = true;
        // Only wake the loop. A stale timer must not change the state of
        // an output since powered off, removed, or successfully redrawn.
        handle.insert_source(Timer::from_deadline(at), |_, _, _| TimeoutAction::Drop).map_err(|e| e.to_string())?;
        Ok(())
    }
}

struct Surface {
    output: Output,
    connector: connector::Handle,
    drm: SurfaceOutput,
    /// What changed under blurs since the last frame ([`crate::blur`]).
    blur_probe: crate::blur::Probe,
    /// DRM connector HDR properties & active metadata blob.
    hdr_connector: DrmHdrConnector,
    /// Persistent `GL_RGBA16F` linear intermediate while HDR is active.
    hdr_pass: Option<HdrPassState>,
    redraw: Redraw,
    modes: Vec<smithay::reexports::drm::control::Mode>,
}

impl Surface {
    /// Disables the CRTC (DPMS off); the next frame queued turns it on.
    fn power_off(&mut self) {
        let res = match &mut self.drm {
            SurfaceOutput::Gles(o) => o.with_compositor(|c| c.clear()).map_err(|e| format!("{e:?}")),
            SurfaceOutput::Pixman(o) => o.with_compositor(|c| c.clear()).map_err(|e| format!("{e:?}")),
        };
        if let Err(e) = res {
            warn!("powering off {}: {e}", self.output.name());
        }
    }
}

struct Device {
    token: RegistrationToken,
    render_node: Option<DrmNode>,
    manager: Manager,
    /// Connected connectors and the CRTCs they drive.
    connectors: HashMap<connector::Handle, crtc::Handle>,
    surfaces: HashMap<crtc::Handle, Surface>,
    /// Coalesces output configuration changes until the whole batch ends.
    tiles_pending: bool,
    /// Off the primary GPU: when the last frame's copy onto this GPU is
    /// done. smithay reuses one intermediate for this pair of GPUs while
    /// size and format match, so the next frame mustn't draw into it
    /// before the copy has read it (#277).
    copied: Option<SyncPoint>,
}

pub struct Udev {
    session: LibSeatSession,
    seat: String,
    primary_gpu: DrmNode,
    renderers: Renderers,
    /// True if the primary GLES renderer supports `GL_RGBA16F` buffers and HDR shaders.
    gpu_supports_hdr: bool,
    /// Thumbnails drawn once and kept (pixman), in the dumb buffers'
    /// channel order.
    thumbs: crate::thumbs::ThumbCache,
    devices: HashMap<DrmNode, Device>,
    /// The context, for what it queued while not being watched
    /// ([`drain_libinput`]).
    libinput: Libinput,
    input_devices: Vec<libinput::Device>,
    /// Outputs turned off, by name: the device, connector and CRTC kept
    /// for turning them on.
    disabled: HashMap<String, (DrmNode, connector::Handle, crtc::Handle)>,
}

impl Udev {
    pub fn new(event_loop: &EventLoop<'static, State>, renderer: Option<RendererKind>) -> Result<Udev, String> {
        let (session, notifier) = LibSeatSession::new().map_err(|e| format!("no session: {e}"))?;
        let seat = session.seat();
        let primary_gpu = match std::env::var("AIZOME_DRM_DEVICE") {
            Ok(p) => DrmNode::from_path(p).map_err(|e| e.to_string())?,
            Err(_) => primary_gpu(&seat)
                .ok()
                .flatten()
                .and_then(|p| DrmNode::from_path(p).ok()?.node_with_type(NodeType::Render)?.ok())
                .or_else(|| all_gpus(&seat).ok()?.into_iter().find_map(|p| DrmNode::from_path(p).ok()))
                .ok_or("no GPU")?,
        };
        info!("primary GPU {primary_gpu}");
        let renderers = match renderer {
            Some(RendererKind::Pixman) => Renderers::Pixman(PixmanRenderer::new().map_err(|e| e.to_string())?),
            _ => match GpuManager::new(GbmGlesBackend::with_context_priority(ContextPriority::High)) {
                Ok(g) => Renderers::Gles(Box::new(g)),
                Err(e) => {
                    warn!("GLES unavailable ({e:?}); rendering with pixman");
                    Renderers::Pixman(PixmanRenderer::new().map_err(|e| e.to_string())?)
                }
            },
        };

        let mut libinput = Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
        libinput.udev_assign_seat(&seat).map_err(|_| "libinput couldn't take the seat".to_string())?;
        let backend = LibinputInputBackend::new(libinput.clone());
        event_loop
            .handle()
            .insert_source(backend, |event, _, state: &mut State| libinput_event(state, event))
            .map_err(|e| e.to_string())?;

        let li = libinput.clone();
        event_loop
            .handle()
            .insert_source(notifier, move |event, _, state: &mut State| {
                let mut li = li.clone();
                match event {
                    SessionEvent::PauseSession => {
                        info!("session paused");
                        li.suspend();
                        if let crate::backend::Backend::Udev(u) = &mut state.backend {
                            for d in u.devices.values_mut() {
                                match &mut d.manager {
                                    Manager::Gles(m) => m.pause(),
                                    Manager::Pixman(m) => m.pause(),
                                }
                            }
                        }
                    }
                    SessionEvent::ActivateSession => {
                        info!("session resumed");
                        if let Err(e) = li.resume() {
                            error!("libinput resume: {e:?}");
                        }
                        if let crate::backend::Backend::Udev(u) = &mut state.backend {
                            for d in u.devices.values_mut() {
                                let res = match &mut d.manager {
                                    Manager::Gles(m) => m.activate(false),
                                    Manager::Pixman(m) => m.activate(false),
                                };
                                if let Err(e) = res {
                                    error!("reactivating a DRM device: {e}");
                                }
                                let drm_dev = match &d.manager {
                                    Manager::Gles(m) => m.device(),
                                    Manager::Pixman(m) => m.device(),
                                };
                                for s in d.surfaces.values_mut() {
                                    s.redraw = Redraw::Idle;
                                    match &mut s.drm {
                                        SurfaceOutput::Gles(o) => o.reset_buffers(),
                                        SurfaceOutput::Pixman(o) => o.reset_buffers(),
                                    }
                                    // Another VT may have cleared HDR metadata or Colorspace.
                                    let color = state
                                        .az
                                        .out
                                        .get(&s.output)
                                        .map(|o| o.color.clone())
                                        .unwrap_or_else(|| OutputColorData::get(&s.output));
                                    if color.hdr {
                                        if let Err(e) = s.hdr_connector.apply(
                                            drm_dev,
                                            s.connector,
                                            &s.output.name(),
                                            &color.capabilities,
                                            true,
                                        ) {
                                            warn!("restoring HDR on {} after VT switch: {e}", s.output.name());
                                        }
                                        if let Some(pass) = s.hdr_pass.as_mut() {
                                            pass.valid = false;
                                        }
                                    }
                                    // The other VT may have lit a display
                                    // that's off here.
                                    if state.az.out.get(&s.output).is_some_and(|o| !o.powered) {
                                        s.power_off();
                                    }
                                }
                            }
                        }
                        state.az.queue_redraw_all();
                        // Another session may have left its own gamma.
                        state.update_night_light(true);
                        // The devices back, and the lid as it is now.
                        drain_libinput(state);
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        Ok(Udev {
            session,
            seat,
            primary_gpu,
            renderers,
            gpu_supports_hdr: false,
            thumbs: crate::thumbs::ThumbCache::new(Fourcc::Argb8888),
            devices: HashMap::new(),
            libinput,
            input_devices: Vec::new(),
            disabled: HashMap::new(),
        })
    }

    /// Opens every GPU, sets up the outputs connected now, the dmabuf
    /// global, and watches for hotplug.
    pub fn init(state: &mut State) {
        // The input devices and the lid first: a panel behind a closed lid
        // needn't be lit (`connector_connected_as`).
        drain_libinput(state);
        let crate::backend::Backend::Udev(u) = &mut state.backend else { return };
        let udev = match UdevBackend::new(&u.seat) {
            Ok(b) => b,
            Err(e) => {
                error!("udev: {e}");
                return;
            }
        };
        let primary_primary = u.primary_gpu.node_with_type(NodeType::Primary).and_then(|n| n.ok());
        let mut list: Vec<(u64, std::path::PathBuf)> = udev.device_list().map(|(d, p)| (d, p.to_path_buf())).collect();
        // The primary GPU first.
        list.sort_by_key(|(d, _)| !(primary_primary.is_some_and(|n| n.dev_id() == *d) || *d == u.primary_gpu.dev_id()));
        for (dev, path) in list {
            match DrmNode::from_dev_id(dev) {
                Ok(node) => {
                    if let Err(e) = device_added(state, node, &path) {
                        error!("skipping {}: {e}", path.display());
                    }
                }
                Err(e) => error!("{e}"),
            }
        }
        let crate::backend::Backend::Udev(u) = &mut state.backend else { return };
        let primary = u.primary_gpu;
        match &mut u.renderers {
            Renderers::Gles(gpus) => {
                if let Ok(r) = gpus.single_renderer(&primary) {
                    state.az.shm.update_formats(r.shm_formats());
                    let formats = r.dmabuf_formats();
                    match DmabufFeedbackBuilder::new(primary.dev_id(), formats).build() {
                        Ok(f) => {
                            let g = state.az.dmabuf.create_global_with_default_feedback::<State>(&state.az.dh, &f);
                            state.az.dmabuf_global = Some(g);
                        }
                        Err(e) => warn!("dmabuf feedback: {e}"),
                    }
                }
            }
            Renderers::Pixman(r) => {
                state.az.shm.update_formats(r.shm_formats());
            }
        }
        let _ = state.az.lh.insert_source(udev, |event, _, state: &mut State| match event {
            UdevEvent::Added { device_id, path } => {
                if let Ok(node) = DrmNode::from_dev_id(device_id)
                    && let Err(e) = device_added(state, node, &path)
                {
                    error!("skipping {}: {e}", path.display());
                }
            }
            UdevEvent::Changed { device_id } => {
                if let Ok(node) = DrmNode::from_dev_id(device_id) {
                    device_changed(state, node);
                }
            }
            UdevEvent::Removed { device_id } => {
                if let Ok(node) = DrmNode::from_dev_id(device_id) {
                    device_removed(state, node);
                }
            }
        });
    }

    pub fn seat_name(&self) -> String {
        self.seat.clone()
    }

    pub fn software(&self) -> bool {
        matches!(self.renderers, Renderers::Pixman(_))
    }

    pub fn renderer_name(&self) -> String {
        match self.renderers {
            Renderers::Gles(_) => "gles".into(),
            Renderers::Pixman(_) => "pixman".into(),
        }
    }

    pub fn early_import(&mut self, surface: &WlSurface) {
        if let Renderers::Gles(g) = &mut self.renderers
            && let Err(e) = g.early_import(self.primary_gpu, surface)
        {
            tracing::debug!("early import: {e:?}");
        }
    }

    /// With GLES on one GPU, imports a surface tree in the primary GPU's
    /// context, where every frame and capture is drawn, so that wl_shm
    /// pixels are copied into its textures now, and says whether `fresh`
    /// were. (smithay's early import does nothing for wl_shm: it leaves the
    /// copy to the draw, which may come after the client has the buffer
    /// back.)
    pub fn import_shm_copies(
        &mut self,
        surface: &WlSurface,
        fresh: &[smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer],
    ) -> bool {
        if self.devices.len() > 1 {
            return false;
        }
        match &mut self.renderers {
            Renderers::Gles(g) => {
                g.single_renderer(&self.primary_gpu).is_ok_and(|mut r| super::import_fresh(&mut r, surface, fresh))
            }
            Renderers::Pixman(_) => false,
        }
    }

    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        match &mut self.renderers {
            Renderers::Gles(g) => {
                let ok = g.single_renderer(&self.primary_gpu).and_then(|mut r| r.import_dmabuf(dmabuf, None)).is_ok();
                if ok {
                    dmabuf.set_node(self.primary_gpu);
                }
                ok
            }
            Renderers::Pixman(r) => r.import_dmabuf(dmabuf, None).is_ok(),
        }
    }

    pub fn update_leds(&mut self, leds: LedState) {
        for d in &mut self.input_devices {
            if d.has_capability(DeviceCapability::Keyboard) {
                d.led_update(leds.into());
            }
        }
    }

    pub fn apply_input_settings(&mut self, input: &aizome_config::Input) {
        for d in &mut self.input_devices {
            apply_device_settings(d, input);
        }
    }

    pub fn change_vt(&mut self, vt: i32) {
        if let Err(e) = self.session.change_vt(vt) {
            warn!("changing to VT {vt}: {e}");
        }
    }

    /// Whether an output can draw now: the session is active, the
    /// display is on, and it isn't waiting for a vblank (which brings the
    /// redraw back).
    pub fn frame_due(&mut self, az: &mut Aizome, output: &Output) -> bool {
        if !self.session.is_active() || !az.out.get(output).is_some_and(|o| o.powered) {
            if let Some(o) = az.out.get_mut(output) {
                o.redraw_queued = false;
            }
            return false;
        }
        let Some(id) = output.user_data().get::<UdevOutputId>().copied() else { return false };
        let Some(device) = self.devices.get(&id.node) else { return false };
        let Some(surface) = device.surfaces.get(&id.crtc) else { return false };
        surface.redraw.due(Instant::now())
    }

    /// Draws an output's scene and queues it for the next vblank.
    pub fn redraw(
        &mut self,
        az: &mut Aizome,
        output: &Output,
        mut scene: crate::scene::Scene,
        clear: [f32; 4],
        started: Instant,
    ) {
        let primary = self.primary_gpu;
        let Some(id) = output.user_data().get::<UdevOutputId>().copied() else { return };
        let Some(device) = self.devices.get_mut(&id.node) else { return };
        let render_node = device.render_node.unwrap_or(primary);
        let Some(surface) = device.surfaces.get_mut(&id.crtc) else { return };
        if !surface.redraw.due(Instant::now()) {
            return;
        }
        // A wait that fails holds this frame back, but only so many times.
        let holds = surface.redraw.holds();
        surface.redraw = Redraw::Idle;
        if let Some(o) = az.out.get_mut(output) {
            o.redraw_queued = false;
        }
        let result = match (&mut self.renderers, &mut surface.drm) {
            (Renderers::Gles(gpus), SurfaceOutput::Gles(drm)) => {
                let cross_gpu = render_node != primary;
                let renderer = if cross_gpu {
                    let format = drm.format();
                    gpus.renderer(&primary, &render_node, format)
                } else {
                    gpus.single_renderer(&render_node)
                };
                // Off the primary, what this renderer draws (the frame, and
                // before it a mirror's picture of its source) goes through
                // the buffer the last copy read: the primary GPU waits for
                // that copy first (this thread does, if it can't take the
                // fence).
                let renderer = renderer.map_err(|e| format!("renderer: {e:?}")).and_then(|mut r| {
                    match wait_for_copy(&mut device.copied, |copied| r.wait(copied)) {
                        Ok(()) => Ok(r),
                        Err(e) if holds.may_hold() => {
                            retry_sync(az, output, &mut surface.redraw, holds);
                            Err(format!("waiting for {render_node}'s last copy: {e:?}"))
                        }
                        Err(e) => {
                            warn!("drawing {} without waiting for {render_node}'s last copy: {e:?}", output.name());
                            device.copied = None;
                            Ok(r)
                        }
                    }
                });
                match renderer {
                    Ok(mut r) => {
                        let color =
                            az.out.get(output).map(|o| o.color.clone()).unwrap_or_else(|| OutputColorData::get(output));
                        type PreparedFrame<'r> =
                            (Vec<OutputElement<UdevRenderer<'r>>>, [f32; 4], FrameFlags, Option<RenderElementStates>);
                        let prepared: Result<PreparedFrame<'_>, String> = if color.hdr {
                            if crate::render::hdr_direct_scanout_eligible(az, output, &scene) {
                                // Exact matching BT.2020 PQ fullscreen client: pass straight through
                                // with primary-plane direct scanout (and NO cursor/overlay plane scanout).
                                let scale = output.current_scale().fractional_scale();
                                let elements: Vec<OutputElement<UdevRenderer<'_>>> = match scene.first() {
                                    Some(crate::scene::SceneItem::Surface { surface, loc, alpha, kind }) => {
                                        smithay::backend::renderer::element::surface::render_elements_from_surface_tree(
                                            &mut r, surface, *loc, scale, *alpha, *kind,
                                        )
                                        .into_iter()
                                        .map(OutputElement::Surface)
                                        .collect()
                                    }
                                    _ => Vec::new(),
                                };
                                Ok((elements, [0.0, 0.0, 0.0, 1.0], FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT, None))
                            } else if let Some(size) = az.output_pixels(output) {
                                let scale = output.current_scale().fractional_scale();
                                let sdr_brightness = color.effective_sdr_brightness();
                                let max_lum = color.capabilities.max_luminance;
                                let night_kelvin = if az.night.current == 0 {
                                    aizome_config::compositor::NEUTRAL_K
                                } else {
                                    az.night.current
                                };
                                let target_space = TargetSpace::HdrLinearBt2020 {
                                    sdr_brightness: sdr_brightness as f32,
                                    max_luminance: max_lum,
                                };
                                let (mut elements, clear_nits) = scene_for_target::<_, GlesRenderbuffer>(
                                    &mut r,
                                    az,
                                    output,
                                    &scene,
                                    clear,
                                    target_space,
                                );
                                crate::blur::prepare(&mut surface.blur_probe, output, &mut elements, Some(render_node));
                                let dither_bits = match drm.format() {
                                    Fourcc::Abgr2101010
                                    | Fourcc::Argb2101010
                                    | Fourcc::Xbgr2101010
                                    | Fourcc::Xrgb2101010 => 10,
                                    _ => 8,
                                };
                                HdrPassState::ensure(
                                    &mut surface.hdr_pass,
                                    &mut r,
                                    size,
                                    scale,
                                    sdr_brightness,
                                    night_kelvin,
                                )
                                .and_then(|pass| {
                                    render_hdr_pass(
                                        &mut r,
                                        pass,
                                        &elements,
                                        clear_nits,
                                        night_kelvin,
                                        max_lum,
                                        dither_bits,
                                    )
                                })
                                .map(|(present, _changed, pass1_states)| {
                                    (
                                        vec![OutputElement::HdrPresent(present)],
                                        [0.0, 0.0, 0.0, 1.0],
                                        FrameFlags::empty(),
                                        Some(pass1_states),
                                    )
                                })
                            } else {
                                Err("output has no mode".into())
                            }
                        } else {
                            surface.hdr_pass = None;
                            let (mut elements, clear) =
                                scene_for::<_, GlesRenderbuffer>(&mut r, az, output, &scene, clear);
                            crate::blur::prepare(&mut surface.blur_probe, output, &mut elements, Some(render_node));
                            let flags = frame_flags_for(az, crate::render::has_color_converted_elements(&elements));
                            Ok((elements, clear, flags, None))
                        };
                        match prepared {
                            Ok((elements, clear, flags, override_states)) => {
                                match drm.render_frame(&mut r, &elements, clear, flags) {
                                    Ok(res) => {
                                        let damaged = !res.is_empty;
                                        let needs_sync = damaged && res.needs_sync();
                                        // An empty frame drew nothing: its plane still
                                        // names the previous frame's fence.
                                        let sync = match &res.primary_element {
                                            PrimaryPlaneElement::Swapchain(e) if damaged => Some(&e.sync),
                                            _ => None,
                                        };
                                        let states = override_states.unwrap_or(res.states);
                                        match wait_before_scanout(&mut device.copied, cross_gpu, sync, needs_sync) {
                                            Err(e) if holds.may_hold() => {
                                                // Leave the prepared frame unsubmitted. smithay
                                                // drops it at the next render; every buffer
                                                // repaints in full.
                                                drm.with_compositor(|c| c.reset_buffer_ages());
                                                retry_sync(az, output, &mut surface.redraw, holds);
                                                Err(format!("waiting before scan-out: {e}"))
                                            }
                                            waited => {
                                                if let Err(e) = waited {
                                                    warn!(
                                                        "showing {} without waiting for its frame: {e}",
                                                        output.name()
                                                    );
                                                }
                                                queue(az, output, damaged, &states, |fb| {
                                                    drm.queue_frame(fb).map_err(|e| format!("{e:?}"))
                                                })
                                                .map(|q| (q, states))
                                            }
                                        }
                                    }
                                    Err(e) => Err(format!("{e:?}")),
                                }
                            }
                            Err(e) => Err(e),
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            (Renderers::Pixman(r), SurfaceOutput::Pixman(drm)) => {
                self.thumbs.bake(r, &mut scene, output.current_scale().fractional_scale());
                let (elements, clear) =
                    scene_for::<_, smithay::reexports::pixman::Image<'static, 'static>>(r, az, output, &scene, clear);
                match drm.render_frame(r, &elements, clear, frame_flags(az)) {
                    Ok(res) => {
                        let damaged = !res.is_empty;
                        let states = res.states;
                        queue(az, output, damaged, &states, |fb| drm.queue_frame(fb).map_err(|e| format!("{e:?}")))
                            .map(|q| (q, states))
                    }
                    Err(e) => Err(format!("{e:?}")),
                }
            }
            _ => Err("renderer and output disagree".into()),
        };
        match result {
            Ok((queued, states)) => {
                if queued {
                    surface.redraw = Redraw::WaitingForVBlank;
                }
                let frame = Frame { damaged: queued, states, cpu: started.elapsed(), gpu: None };
                post_frame(az, output, &frame, false);
            }
            Err(e) => warn!("rendering {}: {e}", output.name()),
        }
    }

    pub fn render_to_memory(
        &mut self,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        size: smithay::utils::Size<i32, smithay::utils::Physical>,
        scale: f64,
    ) -> Result<Capture, String> {
        let primary = self.primary_gpu;
        match &mut self.renderers {
            Renderers::Gles(gpus) => {
                let mut r = gpus.single_renderer(&primary).map_err(|e| format!("{e:?}"))?;
                super::memory_with::<UdevRenderer<'_>, GlesRenderbuffer>(&mut r, surface, size, scale)
            }
            Renderers::Pixman(r) => super::memory_with::<
                PixmanRenderer,
                smithay::reexports::pixman::Image<'static, 'static>,
            >(r, surface, size, scale),
        }
    }

    pub fn capture(
        &mut self,
        az: &Aizome,
        output: &Output,
        scene: &crate::scene::Scene,
        clear: [f32; 4],
    ) -> Result<Capture, String> {
        let primary = self.primary_gpu;
        match &mut self.renderers {
            Renderers::Gles(gpus) => {
                let mut r = gpus.single_renderer(&primary).map_err(|e| format!("{e:?}"))?;
                capture_with::<UdevRenderer<'_>, GlesRenderbuffer>(&mut r, az, output, scene, clear)
            }
            Renderers::Pixman(r) => {
                // As the screen shows it.
                let mut scene = scene.clone();
                self.thumbs.bake(r, &mut scene, output.current_scale().fractional_scale());
                capture_with::<PixmanRenderer, smithay::reexports::pixman::Image<'static, 'static>>(
                    r, az, output, &scene, clear,
                )
            }
        }
    }

    /// Screencopy renders on the primary GPU, as captures do.
    pub fn screencopy(
        &mut self,
        az: &mut Aizome,
        job: &mut crate::protocols::capture::Job,
    ) -> Result<crate::protocols::capture::Outcome, String> {
        use crate::protocols::capture::{copy_gpu, copy_pixman};
        let primary = self.primary_gpu;
        match &mut self.renderers {
            Renderers::Gles(gpus) => {
                let mut r = gpus.single_renderer(&primary).map_err(|e| format!("{e:?}"))?;
                copy_gpu::<UdevRenderer<'_>, GlesRenderbuffer>(&mut r, az, job)
            }
            Renderers::Pixman(r) => copy_pixman(r, az, job),
        }
    }

    pub fn screencopy_dmabuf(&mut self) -> Option<crate::protocols::capture::DmabufTarget> {
        let primary = self.primary_gpu;
        match &mut self.renderers {
            Renderers::Gles(gpus) => {
                let r = gpus.single_renderer(&primary).ok()?;
                crate::protocols::capture::dmabuf_target(primary.dev_id(), &r)
            }
            Renderers::Pixman(_) => None,
        }
    }

    fn crtc_of(&self, output: &Output) -> Option<(&DrmDevice, crtc::Handle)> {
        let id = output.user_data().get::<UdevOutputId>()?;
        let d = self.devices.get(&id.node)?;
        d.surfaces.contains_key(&id.crtc).then_some(())?;
        let drm = match &d.manager {
            Manager::Gles(m) => m.device(),
            Manager::Pixman(m) => m.device(),
        };
        Some((drm, id.crtc))
    }

    pub fn gamma_size(&self, output: &Output) -> usize {
        self.crtc_of(output)
            .and_then(|(drm, crtc)| drm.get_crtc(crtc).ok())
            .map(|c| c.gamma_length() as usize)
            .unwrap_or(0)
    }

    pub fn set_gamma(&mut self, output: &Output, r: &[u16], g: &[u16], b: &[u16]) -> Result<(), String> {
        let (drm, crtc) = self.crtc_of(output).ok_or("not a driven output")?;
        drm.set_gamma(crtc, r, g, b).map_err(|e| e.to_string())
    }

    /// Night Light: a temperature through every CRTC's gamma ramp on SDR
    /// outputs (except those a wlr-gamma-control client holds), and via the
    /// linear BT.2020 Pass 2 shader on HDR outputs (resetting legacy CRTC gamma
    /// to identity so it never distorts the PQ curve).
    pub fn set_temperature(&mut self, az: &mut Aizome, kelvin: u32) {
        for d in self.devices.values() {
            let drm = match &d.manager {
                Manager::Gles(m) => m.device(),
                Manager::Pixman(m) => m.device(),
            };
            for (crtc, s) in &d.surfaces {
                if az.out.get(&s.output).is_some_and(|o| o.color.hdr) {
                    // Reset CRTC gamma LUT to neutral identity on HDR outputs.
                    let size = drm.get_crtc(*crtc).map(|c| c.gamma_length() as usize).unwrap_or(0);
                    if size > 1 {
                        let (r, g, b) = crate::night::ramps(aizome_config::compositor::NEUTRAL_K, size);
                        let _ = drm.set_gamma(*crtc, &r, &g, &b);
                    }
                    if let Some(o) = az.out.get_mut(&s.output) {
                        o.gamma = true;
                    }
                    az.queue_redraw(&s.output);
                    continue;
                }
                if az.out.get(&s.output).is_some_and(|o| o.gamma_client) {
                    continue;
                }
                let size = drm.get_crtc(*crtc).map(|c| c.gamma_length() as usize).unwrap_or(0);
                let ok = size > 1 && {
                    let (r, g, b) = crate::night::ramps(kelvin, size);
                    match drm.set_gamma(*crtc, &r, &g, &b) {
                        Ok(()) => true,
                        Err(e) => {
                            tracing::debug!("gamma on {}: {e}", s.output.name());
                            false
                        }
                    }
                };
                if let Some(o) = az.out.get_mut(&s.output) {
                    o.gamma = ok;
                }
            }
        }
    }

    /// Turns one display off, or lets it draw again (its next frame turns
    /// it on).
    pub fn set_power(&mut self, output: &Output, on: bool) {
        let Some(id) = output.user_data().get::<UdevOutputId>().copied() else { return };
        let Some(s) = self.devices.get_mut(&id.node).and_then(|d| d.surfaces.get_mut(&id.crtc)) else { return };
        if !on {
            s.power_off();
        }
        s.redraw = Redraw::Idle;
    }

    /// Mode, scale, position and transform; turning an output off (its
    /// CRTC disabled, out of the layout). Turning one on goes through
    /// `enable_output`, which sets it up afresh.
    pub fn configure_output(&mut self, az: &mut Aizome, change: &OutputChange) -> Result<(), String> {
        let output = az.known_output(&change.name).ok_or_else(|| format!("no output {}", change.name))?;
        if az.disabled_outputs.contains(&output) {
            return if change.enabled == Some(true) { Err("turn it on with enable_output".into()) } else { Ok(()) };
        }
        if change.enabled == Some(false) {
            let id = *output.user_data().get::<UdevOutputId>().ok_or("not a DRM output")?;
            let device = self.devices.get_mut(&id.node).ok_or("no device")?;
            if let Some(mut s) = device.surfaces.remove(&id.crtc) {
                let drm_dev = match &device.manager {
                    Manager::Gles(m) => m.device(),
                    Manager::Pixman(m) => m.device(),
                };
                s.hdr_connector.cleanup(drm_dev, s.connector);
                s.hdr_pass = None;
                let res = match &mut s.drm {
                    SurfaceOutput::Gles(o) => o.with_compositor(|c| c.clear()).map_err(|e| format!("{e:?}")),
                    SurfaceOutput::Pixman(o) => o.with_compositor(|c| c.clear()).map_err(|e| format!("{e:?}")),
                };
                if let Err(e) = res {
                    warn!("turning {} off: {e}", change.name);
                }
                self.disabled.insert(change.name.clone(), (id.node, s.connector, id.crtc));
            }
            info!("output {} turned off", change.name);
            crate::outputs::disable(az, &output);
            return Ok(());
        }
        if let Some((w, h, refresh)) = change.mode {
            let primary = self.primary_gpu;
            let id = *output.user_data().get::<UdevOutputId>().ok_or("not a DRM output")?;
            let device = self.devices.get_mut(&id.node).ok_or("no device")?;
            let render_node = device.render_node.unwrap_or(primary);
            let s = device.surfaces.get_mut(&id.crtc).ok_or("no surface")?;
            let mode = s
                .modes
                .iter()
                .filter(|m| m.size() == (w as u16, h as u16))
                .min_by_key(|m| refresh.map(|r| (WlMode::from(**m).refresh - r).abs()).unwrap_or(0))
                .copied()
                .ok_or_else(|| format!("{} has no mode {w}x{h}", change.name))?;
            let res = match (&mut self.renderers, &mut s.drm) {
                (Renderers::Gles(gpus), SurfaceOutput::Gles(o)) => {
                    let mut r = gpus.single_renderer(&render_node).map_err(|e| format!("{e:?}"))?;
                    o.use_mode::<_, OutputElement<UdevRenderer<'_>>>(mode, &mut r, &DrmOutputRenderElements::default())
                        .map_err(|e| format!("{e:?}"))
                }
                (Renderers::Pixman(r), SurfaceOutput::Pixman(o)) => o
                    .use_mode::<_, OutputElement<PixmanRenderer>>(mode, r, &DrmOutputRenderElements::default())
                    .map_err(|e| format!("{e:?}")),
                _ => Err("renderer and output disagree".into()),
            };
            res?;
            s.hdr_pass = None;
            let color = az.out.get(&output).map(|o| o.color.clone()).unwrap_or_else(|| OutputColorData::get(&output));
            if color.hdr {
                let drm_dev = match &device.manager {
                    Manager::Gles(m) => m.device(),
                    Manager::Pixman(m) => m.device(),
                };
                if let Err(e) = s.hdr_connector.apply(drm_dev, s.connector, &change.name, &color.capabilities, true) {
                    warn!("re-applying HDR after mode change on {}: {e}", change.name);
                }
            }
            let wl = WlMode::from(mode);
            output.change_current_state(Some(wl), None, None, None);
            if let Some(o) = az.out.get_mut(&output) {
                o.refresh = Duration::from_nanos(1_000_000_000_000 / wl.refresh.max(1) as u64);
            }
        }
        if change.hdr.is_some() || change.sdr_brightness.is_some() {
            if let Some(nits) = change.sdr_brightness {
                use aizome_config::compositor::{MAX_SDR_BRIGHTNESS, MIN_SDR_BRIGHTNESS};
                if !(MIN_SDR_BRIGHTNESS..=MAX_SDR_BRIGHTNESS).contains(&nits) {
                    return Err(format!(
                        "sdr_brightness {nits} is out of range ({MIN_SDR_BRIGHTNESS}–{MAX_SDR_BRIGHTNESS} cd/m²)"
                    ));
                }
            }
            let color = az.out.get(&output).map(|o| o.color.clone()).unwrap_or_else(|| OutputColorData::get(&output));
            if let Some(want_hdr) = change.hdr
                && want_hdr != color.hdr
            {
                if want_hdr && !color.capabilities.hdr_supported {
                    return Err(format!("{} does not support HDR", change.name));
                }
                let id = *output.user_data().get::<UdevOutputId>().ok_or("not a DRM output")?;
                let device = self.devices.get_mut(&id.node).ok_or("no device")?;
                let drm_dev = match &device.manager {
                    Manager::Gles(m) => m.device(),
                    Manager::Pixman(m) => m.device(),
                };
                let s = device.surfaces.get_mut(&id.crtc).ok_or("no surface")?;
                s.hdr_connector.apply(drm_dev, s.connector, &change.name, &color.capabilities, want_hdr)?;
                if !want_hdr {
                    s.hdr_pass = None;
                }
                match &mut s.drm {
                    SurfaceOutput::Gles(o) => o.with_compositor(|c| c.reset_buffer_ages()),
                    SurfaceOutput::Pixman(o) => o.with_compositor(|c| c.reset_buffer_ages()),
                }
            }
            crate::outputs::apply_color_settings(az, &output, change.hdr, change.sdr_brightness)?;
        }
        crate::outputs::apply_logical(az, change)
    }
}

/// Before anything draws into the shared intermediate: order its last copy
/// before the renderer's work, unless that copy is already done. Keep the
/// fence on error for the next attempt.
fn wait_for_copy<E>(copied: &mut Option<SyncPoint>, wait: impl FnOnce(&SyncPoint) -> Result<(), E>) -> Result<(), E> {
    if let Some(sync) = copied.as_ref()
        && !sync.is_reached()
    {
        wait(sync)?;
    }
    *copied = None;
    Ok(())
}

/// Remember the new copy's fence, then make the CPU wait scan-out needs
/// where KMS takes no fence. The fence is kept even if that wait fails.
fn wait_before_scanout(
    copied: &mut Option<SyncPoint>,
    cross_gpu: bool,
    sync: Option<&SyncPoint>,
    needs_sync: bool,
) -> Result<(), Interrupted> {
    let Some(sync) = sync else { return Ok(()) };
    if cross_gpu {
        *copied = Some(sync.clone());
    }
    if needs_sync {
        sync.wait()?;
    }
    Ok(())
}

fn retry_sync(az: &mut Aizome, output: &Output, redraw: &mut Redraw, holds: Holds) {
    if let Some(o) = az.out.get_mut(output)
        && let Err(e) = redraw.retry(holds, &mut o.redraw_queued, &az.lh, o.refresh)
    {
        warn!("arming redraw after synchronization failed on {}: {e}", output.name());
    }
}

/// Queues a damaged frame for scan-out with its presentation feedback.
fn queue(
    az: &mut Aizome,
    output: &Output,
    damaged: bool,
    states: &RenderElementStates,
    q: impl FnOnce(Feedback) -> Result<(), String>,
) -> Result<bool, String> {
    if !damaged {
        return Ok(false);
    }
    let feedback = take_feedback(az, output, states);
    q(Some(feedback))?;
    Ok(true)
}

fn device_added(state: &mut State, node: DrmNode, path: &Path) -> Result<(), String> {
    let crate::backend::Backend::Udev(u) = &mut state.backend else { return Err("not udev".into()) };
    let fd = u
        .session
        .open(path, OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK)
        .map_err(|e| format!("open: {e}"))?;
    let fd = DrmDeviceFd::new(DeviceFd::from(fd));
    let (drm, notifier) = DrmDevice::new(fd.clone(), true).map_err(|e| format!("DRM: {e}"))?;
    let token = state
        .az
        .lh
        .insert_source(notifier, move |event, metadata, state: &mut State| match event {
            DrmEvent::VBlank(crtc) => vblank(state, node, crtc, metadata),
            DrmEvent::Error(e) => error!("DRM: {e:?}"),
        })
        .map_err(|e| e.to_string())?;
    let crate::backend::Backend::Udev(u) = &mut state.backend else { unreachable!() };
    // GLES needs a hardware GPU. Without one on the first device (a virtual
    // GPU without 3D, or software EGL) the session renders with pixman.
    let mut gles_node: Option<(GbmDevice<DrmDeviceFd>, Option<DrmNode>)> = None;
    if let Renderers::Gles(gpus) = &mut u.renderers {
        let gbm = GbmDevice::new(fd.clone()).map_err(|e| format!("GBM: {e}"))?;
        // Safety: the GBM device outlives the display.
        let render_node = unsafe { EGLDisplay::new(gbm.clone()) }
            .ok()
            .and_then(|d| EGLDevice::device_for_display(&d).ok())
            .filter(|d| !d.is_software())
            .map(|d| d.try_get_render_node().ok().flatten().unwrap_or(node))
            .filter(|rn| {
                AsMut::<GbmGlesBackend<GlesRenderer, DrmDeviceFd>>::as_mut(&mut **gpus)
                    .add_node(*rn, gbm.clone())
                    .is_ok()
            });
        gles_node = Some((gbm, render_node));
    }
    if matches!(gles_node, Some((_, None))) && u.devices.is_empty() {
        warn!("no hardware rendering on {}; rendering with pixman", path.display());
        u.renderers = Renderers::Pixman(PixmanRenderer::new().map_err(|e| e.to_string())?);
        gles_node = None;
    }
    let (manager, render_node) = match &mut u.renderers {
        Renderers::Gles(gpus) => {
            let (gbm, render_node) = gles_node.ok_or("no GBM device")?;
            let allocator = GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
            let exporter = GbmFramebufferExporter::new(gbm.clone(), render_node);
            let target = render_node.unwrap_or(u.primary_gpu);
            let mut r = gpus.single_renderer(&target).map_err(|e| format!("renderer: {e:?}"))?;
            let formats: FormatSet = r
                .as_mut()
                .egl_context()
                .dmabuf_render_formats()
                .iter()
                .filter(|f| render_node.is_some() || f.modifier == Modifier::Linear)
                .copied()
                .collect();
            if target == u.primary_gpu || !u.gpu_supports_hdr {
                u.gpu_supports_hdr |= probe_gles_hdr_support(r.as_mut());
            }
            (
                Manager::Gles(DrmOutputManager::new(
                    drm,
                    allocator,
                    exporter,
                    Some(gbm),
                    GLES_FORMATS.iter().copied(),
                    formats,
                )),
                render_node,
            )
        }
        Renderers::Pixman(_) => {
            let allocator: Dumb = std::sync::Arc::new(std::sync::Mutex::new(DumbAllocator::new(fd.clone())));
            let formats: Vec<DrmFormat> =
                PIXMAN_FORMATS.iter().map(|code| DrmFormat { code: *code, modifier: Modifier::Linear }).collect();
            (
                Manager::Pixman(DrmOutputManager::new(
                    drm,
                    allocator,
                    fd.clone(),
                    None::<GbmDevice<DrmDeviceFd>>,
                    PIXMAN_FORMATS.iter().copied(),
                    formats,
                )),
                None,
            )
        }
    };
    u.devices.insert(
        node,
        Device {
            token,
            render_node,
            manager,
            connectors: HashMap::new(),
            surfaces: HashMap::new(),
            tiles_pending: false,
            copied: None,
        },
    );
    device_changed(state, node);
    Ok(())
}

/// Connectors plugged or unplugged on a device.
fn device_changed(state: &mut State, node: DrmNode) {
    let crate::backend::Backend::Udev(u) = &mut state.backend else { return };
    let Some(device) = u.devices.get_mut(&node) else { return };
    device.tiles_pending = false;
    let drm = match &device.manager {
        Manager::Gles(m) => m.device(),
        Manager::Pixman(m) => m.device(),
    };
    let Ok(res) = drm.resource_handles() else { return };
    let mut infos: Vec<_> = res
        .connectors()
        .iter()
        .filter_map(|&h| drm.get_connector(h, true).ok())
        .map(|i| {
            let tile = if i.state() == connector::State::Connected { tile_of(drm, i.handle()) } else { None };
            (i, tile)
        })
        .collect();
    let gone: Vec<_> = device
        .connectors
        .iter()
        .filter(|(h, _)| {
            !res.connectors().contains(h)
                || infos.iter().any(|(i, _)| i.handle() == **h && i.state() != connector::State::Connected)
        })
        .map(|(_, c)| *c)
        .collect();
    infos.retain(|(i, _)| i.state() == connector::State::Connected);
    // Other displays before a laptop's panel, so a panel behind a closed lid
    // can be left dark when one of them is lit. Try a panel's first tile
    // before its siblings, but never evict a working sibling merely to
    // attempt a full-panel modeset.
    infos.sort_by_key(|(i, t)| {
        (crate::power::is_laptop_panel(&connector_name(i)), t.is_some_and(|t| t.single_monitor && !t.first()))
    });
    // Finish cleanup before assigning any freed CRTC: disconnect also
    // removes its connector mapping, including for disabled outputs.
    for crtc in gone {
        connector_disconnected(state, node, crtc);
    }
    for (info, tile) in &infos {
        let crate::backend::Backend::Udev(u) = &mut state.backend else { return };
        let Some(device) = u.devices.get_mut(&node) else { return };
        let by = covered_by(
            *tile,
            infos.iter().map(|(other, tile)| {
                let mode = device
                    .connectors
                    .get(&other.handle())
                    .and_then(|c| device.surfaces.get(c))
                    .and_then(|s| s.output.current_mode())
                    .map(|m| (m.size.w, m.size.h));
                (other.handle(), *tile, mode)
            }),
        );
        if let Some(by) = by {
            info!("{} is covered by connector {:?}", connector_name(info), by);
            // An explicitly disabled sibling already has no layout or
            // scanout. Keep its disabled intent when coverage changes.
            if let Some(crtc) = device.connectors.get(&info.handle()).copied()
                && device.surfaces.contains_key(&crtc)
            {
                connector_disconnected(state, node, crtc);
            }
            continue;
        }
        if device.connectors.contains_key(&info.handle()) {
            continue;
        }
        let drm = match &device.manager {
            Manager::Gles(m) => m.device(),
            Manager::Pixman(m) => m.device(),
        };
        let crtc = info
            .encoders()
            .iter()
            .filter_map(|e| drm.get_encoder(*e).ok())
            .flat_map(|e| res.filter_crtcs(e.possible_crtcs()))
            .find(|c| !device.connectors.values().any(|used| used == c));
        if let Some(crtc) = crtc {
            // Only successful initialization (or a deliberately disabled
            // output) reserves the CRTC. A failed first tile covers nothing.
            connector_connected_as(state, node, info.clone(), crtc, false, None);
        } else {
            warn!("no free CRTC for {:?}", info.interface());
        }
    }
}

/// Reevaluate tiles after the complete configuration batch. Doing this
/// between individual heads would invalidate later changes in the batch.
pub(crate) fn refresh_tiles(state: &mut State, name: &str) {
    let Some(id) = state.az.known_output(name).and_then(|o| o.user_data().get::<UdevOutputId>().copied()) else {
        return;
    };
    let crate::backend::Backend::Udev(u) = &mut state.backend else { return };
    let Some(device) = u.devices.get_mut(&id.node) else { return };
    if device.tiles_pending {
        return;
    }
    device.tiles_pending = true;
    state.az.lh.insert_idle(move |state| {
        let crate::backend::Backend::Udev(u) = &state.backend else { return };
        if u.devices.get(&id.node).is_some_and(|d| d.tiles_pending) {
            device_changed(state, id.node);
        }
    });
}

fn device_removed(state: &mut State, node: DrmNode) {
    let crtcs: Vec<crtc::Handle> = match &state.backend {
        crate::backend::Backend::Udev(u) => {
            u.devices.get(&node).map(|d| d.surfaces.keys().copied().collect()).unwrap_or_default()
        }
        _ => return,
    };
    for crtc in crtcs {
        connector_disconnected(state, node, crtc);
    }
    let crate::backend::Backend::Udev(u) = &mut state.backend else { return };
    if let Some(d) = u.devices.remove(&node) {
        if let (Some(rn), Renderers::Gles(g)) = (d.render_node, &mut u.renderers) {
            AsMut::<GbmGlesBackend<GlesRenderer, DrmDeviceFd>>::as_mut(&mut **g).remove_node(&rn);
        }
        state.az.lh.remove(d.token);
    }
}

/// The name outputs go by: `DP-1`, `eDP-1`.
fn connector_name(info: &connector::Info) -> String {
    format!("{}-{}", info.interface().as_str(), info.interface_id())
}

/// A connector's blob property (`EDID`, `TILE`), if it has one set.
fn connector_blob(drm: &DrmDevice, conn: connector::Handle, name: &str) -> Option<Vec<u8>> {
    let props = drm.get_properties(conn).ok()?;
    let blob = props.into_iter().find_map(|(h, v)| {
        let info = drm.get_property(h).ok()?;
        (info.name().to_str() == Ok(name)).then_some(v)
    })?;
    if blob == 0 {
        return None;
    }
    drm.get_property_blob(blob).ok()
}

/// Make, model, serial, primaries and HDR capabilities from a connector's EDID.
fn edid_full_info(drm: &DrmDevice, conn: connector::Handle) -> crate::color::edid::EdidInfo {
    connector_blob(drm, conn, "EDID").and_then(|e| crate::color::edid::parse_edid_full(&e)).unwrap_or_default()
}

/// Where a connector's picture goes in a monitor made of tiles (the
/// kernel's `TILE`, from the EDID's tiled display topology): a 5K panel
/// such as Apple's Studio Display has two connectors, its left and right
/// halves, and the left one can also take the whole panel in one mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Tile {
    /// The same for every tile of a monitor (on one device).
    group: u32,
    /// The tiles are one panel, not a wall of monitors.
    single_monitor: bool,
    columns: u32,
    rows: u32,
    column: u32,
    row: u32,
    /// The tile's size in pixels.
    width: u32,
    height: u32,
}

impl Tile {
    /// `group:single_monitor:columns:rows:column:row:width:height`, the
    /// blob's text (NUL-terminated).
    fn parse(blob: &[u8]) -> Option<Tile> {
        let text = std::str::from_utf8(blob).ok()?.trim_end_matches('\0');
        let fields: Vec<u32> = text.split(':').map(|f| f.parse().ok()).collect::<Option<_>>()?;
        let &[group, single, columns, rows, column, row, width, height] = fields.as_slice() else { return None };
        Some(Tile { group, single_monitor: single != 0, columns, rows, column, row, width, height })
    }

    fn first(&self) -> bool {
        (self.column, self.row) == (0, 0)
    }

    /// The whole monitor in pixels.
    fn whole(&self) -> (u16, u16) {
        let size = |n: u32, each: u32| u16::try_from(n.saturating_mul(each)).unwrap_or(u16::MAX);
        (size(self.columns, self.width), size(self.rows, self.height))
    }
}

/// A connector's tile, if it's one of a monitor's.
fn tile_of(drm: &DrmDevice, conn: connector::Handle) -> Option<Tile> {
    Tile::parse(&connector_blob(drm, conn, "TILE")?)
}

/// A connected connector, its tile and its successfully initialized mode.
/// Disabled outputs and failed modesets have no active mode.
type Tiling<K> = (K, Option<Tile>, Option<(i32, i32)>);

/// A sibling is hidden only while its first tile actually drives the whole
/// panel. Advertised modes alone say nothing about the selected mode or
/// whether initialization succeeded.
fn covered_by<K>(tile: Option<Tile>, connected: impl IntoIterator<Item = Tiling<K>>) -> Option<K> {
    let tile = tile.filter(|t| t.single_monitor && !t.first())?;
    let (w, h) = tile.whole();
    connected.into_iter().find_map(|(key, other, mode)| {
        (other.is_some_and(|o| o.single_monitor && o.group == tile.group && o.first())
            && mode == Some((i32::from(w), i32::from(h))))
        .then_some(key)
    })
}

/// The manufacturer's PNP id, the monitor name and serial descriptors.
pub fn parse_edid(e: &[u8]) -> Option<(String, String, String)> {
    if e.len() < 128 || e[0..8] != [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0] {
        return None;
    }
    let id = u16::from_be_bytes([e[8], e[9]]);
    let letter = |v: u16| (b'A' + ((v & 0x1f) as u8).saturating_sub(1)) as char;
    let make: String = [letter(id >> 10), letter(id >> 5), letter(id)].iter().collect();
    let product = u16::from_le_bytes([e[10], e[11]]);
    let serial_num = u32::from_le_bytes([e[12], e[13], e[14], e[15]]);
    let mut model = format!("0x{product:04X}");
    let mut serial = if serial_num != 0 { serial_num.to_string() } else { String::new() };
    for d in 0..4 {
        let b = &e[54 + d * 18..72 + d * 18];
        if b[0] == 0 && b[1] == 0 {
            let text: String =
                b[5..18].iter().take_while(|c| **c != b'\n').map(|c| *c as char).collect::<String>().trim().to_string();
            match b[3] {
                0xfc if !text.is_empty() => model = text,
                0xff if !text.is_empty() => serial = text,
                _ => {}
            }
        }
    }
    Some((make, model, serial))
}

/// 2 for HiDPI panels (over ~180 dots per inch), else 1.
pub fn auto_scale(width_px: i32, width_mm: i32) -> f64 {
    if width_mm <= 0 {
        return 1.0;
    }
    let dpi = width_px as f64 / (width_mm as f64 / 25.4);
    if dpi > 180.0 { 2.0 } else { 1.0 }
}

/// An output's entries in the two lists of outputs turned off (the
/// backend's, with what turning it on needs, and the session's), taken out
/// while it is turned on: setting it up afresh must not find them, and an
/// attempt that fails must not lose them.
struct TurningOn<T> {
    name: String,
    at: T,
    /// The session's entry and where it stood in its list.
    listed: Option<(usize, Output)>,
}

impl<T> TurningOn<T> {
    fn take(off: &mut HashMap<String, T>, listed: &mut Vec<Output>, name: &str) -> Option<Self> {
        let at = off.remove(name)?;
        let place = listed.iter().position(|o| o.name() == name);
        let kept = place.map(|i| (i, listed[i].clone()));
        listed.retain(|o| o.name() != name);
        Some(TurningOn { name: name.to_owned(), at, listed: kept })
    }

    /// The attempt is over. An output that didn't come on is still off: it
    /// goes back on both lists as it was, for a later attempt to find.
    fn settle(self, off: &mut HashMap<String, T>, listed: &mut Vec<Output>, came_on: bool) {
        if came_on {
            return;
        }
        off.insert(self.name, self.at);
        if let Some((i, output)) = self.listed {
            listed.insert(i.min(listed.len()), output);
        }
    }
}

/// Turns an output that was turned off back on: set up afresh, at the
/// place asked for or right of the others. One that doesn't come on stays
/// off and listed, to be tried again.
pub fn enable_output(state: &mut State, name: &str, position: Option<(i32, i32)>) -> Result<(), String> {
    let crate::backend::Backend::Udev(u) = &mut state.backend else { return Err("not on udev".into()) };
    // Looked up, not taken yet: one that can't be tried at all stays listed.
    let (node, conn, crtc) = *u.disabled.get(name).ok_or_else(|| format!("{name} isn't off"))?;
    let device = u.devices.get(&node).ok_or("its device is gone")?;
    let drm = match &device.manager {
        Manager::Gles(m) => m.device(),
        Manager::Pixman(m) => m.device(),
    };
    let info = drm.get_connector(conn, true).map_err(|e| e.to_string())?;
    let Some(turning_on) = TurningOn::take(&mut u.disabled, &mut state.az.disabled_outputs, name) else {
        return Err(format!("{name} isn't off"));
    };
    connector_connected_as(state, node, info, crtc, true, position);
    let came_on = state.az.output_by_name(name).is_some();
    if let crate::backend::Backend::Udev(u) = &mut state.backend {
        turning_on.settle(&mut u.disabled, &mut state.az.disabled_outputs, came_on);
    }
    if !came_on {
        return Err(format!("{name} didn't come on"));
    }
    info!("output {name} turned on");
    Ok(())
}

fn connector_connected_as(
    state: &mut State,
    node: DrmNode,
    info: connector::Info,
    crtc: crtc::Handle,
    force_on: bool,
    position: Option<(i32, i32)>,
) {
    let name = connector_name(&info);
    let crate::backend::Backend::Udev(u) = &mut state.backend else { return };
    let primary = u.primary_gpu;
    let gpu_supports_hdr = u.gpu_supports_hdr && matches!(u.renderers, Renderers::Gles(_));
    let Some(device) = u.devices.get_mut(&node) else { return };
    let drm = match &device.manager {
        Manager::Gles(m) => m.device(),
        Manager::Pixman(m) => m.device(),
    };
    let edid = edid_full_info(drm, info.handle());
    let (make, model, serial) = (edid.make.clone(), edid.model.clone(), edid.serial.clone());
    let (color_caps, mut hdr_connector) = DrmHdrConnector::probe(drm, info.handle(), &name, &edid, gpu_supports_hdr);
    let modes: Vec<_> = info.modes().to_vec();
    if modes.is_empty() {
        return;
    }
    let cfg = state.az.settings.output(&name, &make, &model, &serial).cloned();
    let off = !force_on && cfg.as_ref().and_then(|c| c.enabled) == Some(false);
    let preferred =
        modes.iter().find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED)).copied().unwrap_or(modes[0]);
    let drm_mode = cfg
        .as_ref()
        .and_then(|c| c.parsed_mode())
        .and_then(|(w, h, r)| {
            modes
                .iter()
                .filter(|m| m.size() == (w as u16, h as u16))
                .min_by_key(|m| r.map(|r| (WlMode::from(**m).refresh - r).abs()).unwrap_or(0))
                .copied()
        })
        .unwrap_or(preferred);
    let (mm_w, mm_h) = info.size().unwrap_or((0, 0));
    let output = Output::new(
        name.clone(),
        PhysicalProperties {
            size: (mm_w as i32, mm_h as i32).into(),
            subpixel: Subpixel::Unknown,
            make: make.clone(),
            model: model.clone(),
        },
    );
    for m in &modes {
        output.add_mode(WlMode::from(*m));
    }
    output.set_preferred(WlMode::from(preferred));
    output.user_data().insert_if_missing(|| UdevOutputId { node, crtc });
    output.user_data().insert_if_missing(|| OutputSerial(serial.clone()));
    OutputColorData::set(&output, OutputColorState::new(color_caps.clone()));
    let wl_mode = WlMode::from(drm_mode);
    output.change_current_state(Some(wl_mode), None, None, None);
    // A laptop's panel behind its closed lid, with another display lit:
    // left dark from the start, as the lid's layout would turn it off a
    // moment later (`power.rs`), without the second or two of its modeset.
    // Opening the lid lights it.
    let behind_lid = !force_on
        && !off
        && state.az.power.lid_closed
        && crate::power::is_laptop_panel(&name)
        && state.az.outputs.iter().any(|o| !crate::power::is_laptop_panel(&o.name()));
    if off || behind_lid {
        // Known, so Settings can turn it on, but not driven.
        if behind_lid {
            info!("{name} stays dark behind the closed lid");
            state.az.power.lid_disabled.retain(|saved| saved.name != name);
            state.az.power.lid_disabled.push(OutputChange {
                name: name.clone(),
                enabled: Some(true),
                ..Default::default()
            });
        } else {
            info!("{name} is off in the settings");
        }
        device.connectors.insert(info.handle(), crtc);
        u.disabled.insert(name.clone(), (node, info.handle(), crtc));
        state.az.disabled_outputs.retain(|o| o.name() != name);
        state.az.disabled_outputs.push(output);
        crate::outputs::outputs_changed(&mut state.az);
        return;
    }
    let render_node = device.render_node.unwrap_or(primary);
    let drm_output = match (&mut u.renderers, &mut device.manager) {
        (Renderers::Gles(gpus), Manager::Gles(m)) => {
            let Ok(mut r) = gpus.single_renderer(&render_node) else { return };
            m.initialize_output::<_, OutputElement<UdevRenderer<'_>>>(
                crtc,
                drm_mode,
                &[info.handle()],
                &output,
                None,
                &mut r,
                &DrmOutputRenderElements::default(),
            )
            .map(|o| SurfaceOutput::Gles(Box::new(o)))
            .map_err(|e| format!("{e:?}"))
        }
        (Renderers::Pixman(r), Manager::Pixman(m)) => m
            .initialize_output::<_, OutputElement<PixmanRenderer>>(
                crtc,
                drm_mode,
                &[info.handle()],
                &output,
                None,
                r,
                &DrmOutputRenderElements::default(),
            )
            .map(|o| SurfaceOutput::Pixman(Box::new(o)))
            .map_err(|e| format!("{e:?}")),
        _ => Err("renderer and device disagree".into()),
    };
    let drm_output = match drm_output {
        Ok(o) => o,
        Err(e) => {
            warn!("setting up {name}: {e}");
            return;
        }
    };
    let want_hdr = cfg.as_ref().and_then(|c| c.hdr()) == Some(true) && color_caps.hdr_supported;
    let want_sdr_brightness = cfg.as_ref().and_then(|c| c.sdr_brightness());
    let hdr_applied = if want_hdr {
        let drm_dev = match &device.manager {
            Manager::Gles(m) => m.device(),
            Manager::Pixman(m) => m.device(),
        };
        match hdr_connector.apply(drm_dev, info.handle(), &name, &color_caps, true) {
            Ok(_) => true,
            Err(e) => {
                warn!("enabling configured HDR on {name}: {e}");
                false
            }
        }
    } else {
        false
    };
    device.connectors.insert(info.handle(), crtc);
    device.surfaces.insert(
        crtc,
        Surface {
            output: output.clone(),
            connector: info.handle(),
            drm: drm_output,
            blur_probe: Default::default(),
            hdr_connector,
            hdr_pass: None,
            redraw: Redraw::Idle,
            modes,
        },
    );
    let scale = cfg.as_ref().and_then(|c| c.scale).unwrap_or_else(|| auto_scale(wl_mode.size.w, mm_w as i32));
    let x = state.az.outputs.iter().map(|o| state.az.output_rect(o).right()).max().unwrap_or(0);
    let pos = position.or(cfg.as_ref().and_then(|c| c.position).map(|p| (p[0], p[1]))).unwrap_or((x, 0));
    info!(
        name,
        make,
        model,
        ?pos,
        scale,
        hdr = hdr_applied,
        hdr_supported = color_caps.hdr_supported,
        "output connected"
    );
    crate::outputs::add_output(&mut state.az, &output, wl_mode, scale, pos, &serial);
    if hdr_applied || want_sdr_brightness.is_some() {
        let _ = crate::outputs::apply_color_settings(
            &mut state.az,
            &output,
            hdr_applied.then_some(true),
            want_sdr_brightness,
        );
    }
    if let Some(t) = cfg.and_then(|c| c.transform) {
        output.change_current_state(None, Some(crate::outputs::transform_from_config(t)), None, None);
    }
    state.az.outputs_dirty = true;
    state.update_night_light(true);
}

fn connector_disconnected(state: &mut State, node: DrmNode, crtc: crtc::Handle) {
    let crate::backend::Backend::Udev(u) = &mut state.backend else { return };
    // One that was turned off goes for good.
    let gone: Vec<String> =
        u.disabled.iter().filter(|(_, (n, _, c))| *n == node && *c == crtc).map(|(k, _)| k.clone()).collect();
    for name in gone {
        u.disabled.remove(&name);
        state.az.disabled_outputs.retain(|o| o.name() != name);
        crate::outputs::outputs_changed(&mut state.az);
    }
    let Some(device) = u.devices.get_mut(&node) else { return };
    device.connectors.retain(|_, c| *c != crtc);
    let Some(mut surface) = device.surfaces.remove(&crtc) else { return };
    let drm_dev = match &device.manager {
        Manager::Gles(m) => m.device(),
        Manager::Pixman(m) => m.device(),
    };
    surface.hdr_connector.cleanup(drm_dev, surface.connector);
    info!("output {} disconnected", surface.output.name());
    crate::outputs::remove_output(&mut state.az, &surface.output);
}

/// A frame reached the screen: presentation feedback, then the next frame
/// may draw.
fn vblank(state: &mut State, node: DrmNode, crtc: crtc::Handle, metadata: &mut Option<DrmEventMetadata>) {
    let crate::backend::Backend::Udev(u) = &mut state.backend else { return };
    let Some(device) = u.devices.get_mut(&node) else { return };
    let Some(surface) = device.surfaces.get_mut(&crtc) else { return };
    surface.redraw = Redraw::Idle;
    let submitted = match &mut surface.drm {
        SurfaceOutput::Gles(o) => o.frame_submitted().map_err(|e| format!("{e:?}")),
        SurfaceOutput::Pixman(o) => o.frame_submitted().map_err(|e| format!("{e:?}")),
    };
    let output = surface.output.clone();
    if surface.hdr_connector.pending_commit {
        let drm_dev = match &device.manager {
            Manager::Gles(m) => m.device(),
            Manager::Pixman(m) => m.device(),
        };
        let color = state.az.out.get(&output).map(|o| o.color.clone()).unwrap_or_else(|| OutputColorData::get(&output));
        if let Err(e) =
            surface.hdr_connector.apply(drm_dev, surface.connector, &output.name(), &color.capabilities, color.hdr)
        {
            warn!("deferred HDR commit on {}: {e}", output.name());
        }
    }
    let refresh = output
        .current_mode()
        .map(|m| Duration::from_nanos(1_000_000_000_000 / m.refresh.max(1) as u64))
        .unwrap_or(Duration::from_millis(16));
    let (time, flags) = match metadata.as_ref().map(|m| m.time) {
        Some(DrmEventTime::Monotonic(t)) if !t.is_zero() => (
            t.into(),
            wp_presentation_feedback::Kind::Vsync
                | wp_presentation_feedback::Kind::HwClock
                | wp_presentation_feedback::Kind::HwCompletion,
        ),
        _ => (state.az.clock.now(), wp_presentation_feedback::Kind::Vsync),
    };
    let seq = metadata.as_ref().map(|m| m.sequence as u64).unwrap_or(0);
    if let Some(o) = state.az.out.get_mut(&output) {
        o.presented = Some(Duration::from(time));
    }
    match submitted {
        Ok(Some(Some(mut feedback))) => feedback.presented(time, Refresh::fixed(refresh), seq, flags),
        Ok(_) => {}
        Err(e) => warn!("frame submission on {}: {e}", output.name()),
    }
    // Animations and anything queued meanwhile draw now.
    if state.az.view.animating {
        state.az.queue_redraw(&output);
    }
}

/// What a device is told of the settings: its acceleration and speed, and
/// whether libinput turns its scrolling round.
#[derive(Clone, Copy, Debug, PartialEq)]
struct DeviceScroll {
    profile: aizome_config::AccelProfile,
    speed: f64,
    /// libinput's own natural scrolling: always off. The logic turns
    /// scrolling round where the settings ask (`logic_pointer_axis`), for
    /// every device the same way and for scrolls fed over IPC too; libinput
    /// turning it round as well, where a device offers it (touchpads, most
    /// wheels), would turn it back.
    natural: bool,
}

fn device_scroll(input: &aizome_config::Input, touchpad: bool) -> DeviceScroll {
    let (profile, speed) = if touchpad {
        (input.touchpad.accel_profile, input.touchpad.speed)
    } else {
        (input.pointer.accel_profile, input.pointer.speed)
    };
    DeviceScroll { profile, speed: speed.clamp(-1.0, 1.0), natural: false }
}

/// Pointer acceleration, scrolling, tapping and the rest, from the
/// settings.
/// One of libinput's events: a device's settings and keyboard noted as it
/// comes, then the event handled as any backend's.
fn libinput_event(state: &mut State, event: InputEvent<LibinputInputBackend>) {
    if let InputEvent::DeviceAdded { device } = &event {
        let mut d = device.clone();
        if let crate::backend::Backend::Udev(u) = &mut state.backend {
            apply_device_settings(&mut d, &state.az.settings.input);
            if d.has_capability(DeviceCapability::Keyboard)
                && let Some(kb) = state.az.seat.get_keyboard()
            {
                d.led_update(kb.led_state().into());
            }
            u.input_devices.push(d.clone());
        }
        // One that types (a space bar and letters), not a power button.
        if d.has_capability(DeviceCapability::Keyboard)
            && crate::keyboards::types(|k| d.keyboard_has_key(k) == Ok(true))
        {
            let bustype = smithay::backend::input::Device::syspath(&d)
                .and_then(|p| std::fs::read_to_string(p.join("device/id/bustype")).ok())
                .and_then(|s| u16::from_str_radix(s.trim(), 16).ok());
            let bus = crate::keyboards::bus(bustype, d.id_vendor());
            let k = crate::keyboards::Keyboard::new(d.name(), d.id_vendor(), d.id_product(), bus);
            state.keyboard_added(d.sysname().to_owned(), k);
        }
    } else if let InputEvent::DeviceRemoved { device } = &event {
        if let crate::backend::Backend::Udev(u) = &mut state.backend {
            u.input_devices.retain(|d| d != device);
        }
        state.keyboard_removed(device.sysname());
    }
    state.process_input(event);
}

/// What libinput queued as it took the seat or came back to it: the
/// devices, and the lid's state (it says a closed lid as the switch's
/// device comes). Its fd tells only of what the kernel sends after, so
/// these used to wait for the first key or movement: a session started
/// with the lid closed lit the panel behind it, and the TV account's
/// Chanoma, driven by a game controller that libinput doesn't hear, stayed
/// on that panel rather than the television. Without `dispatch`, the queue
/// holds nothing else (but a tablet's pen held near it).
fn drain_libinput(state: &mut State) {
    use smithay::reexports::input::event::{DeviceEvent, EventTrait, SwitchEvent, TabletToolEvent};
    let crate::backend::Backend::Udev(u) = &mut state.backend else { return };
    let mut li = u.libinput.clone();
    for event in &mut li {
        let event = match event {
            libinput::Event::Device(DeviceEvent::Added(e)) => InputEvent::DeviceAdded { device: e.device() },
            libinput::Event::Device(DeviceEvent::Removed(e)) => InputEvent::DeviceRemoved { device: e.device() },
            libinput::Event::Switch(SwitchEvent::Toggle(event)) => InputEvent::SwitchToggle { event },
            libinput::Event::Tablet(TabletToolEvent::Proximity(event)) => InputEvent::TabletToolProximity { event },
            _ => {
                warn!("libinput queued an unexpected event before its first dispatch; dropped");
                continue;
            }
        };
        libinput_event(state, event);
    }
}

fn apply_device_settings(d: &mut libinput::Device, input: &aizome_config::Input) {
    use aizome_config::{AccelProfile, ClickMethod};
    let touchpad = d.config_tap_finger_count() > 0;
    let DeviceScroll { profile, speed, natural } = device_scroll(input, touchpad);
    if d.config_accel_is_available() {
        let _ = d.config_accel_set_profile(match profile {
            AccelProfile::Flat => libinput::AccelProfile::Flat,
            AccelProfile::Adaptive => libinput::AccelProfile::Adaptive,
        });
        let _ = d.config_accel_set_speed(speed);
    }
    if d.config_scroll_has_natural_scroll() {
        let _ = d.config_scroll_set_natural_scroll_enabled(natural);
    }
    if d.config_left_handed_is_available() {
        let _ = d.config_left_handed_set(input.pointer.left_handed);
    }
    if touchpad {
        let _ = d.config_send_events_set_mode(if input.touchpad.enabled() {
            libinput::SendEventsMode::ENABLED
        } else {
            libinput::SendEventsMode::DISABLED
        });
        let _ = d.config_tap_set_enabled(input.touchpad.tap);
        if d.config_dwt_is_available() {
            let _ = d.config_dwt_set_enabled(input.touchpad.disable_while_typing);
        }
        let _ = d.config_click_set_method(match input.touchpad.click_method {
            ClickMethod::Clickfinger => libinput::ClickMethod::Clickfinger,
            ClickMethod::ButtonAreas => libinput::ClickMethod::ButtonAreas,
        });
    }
}

/// Direct scanout (a full-screen client's buffer straight to a plane) is
/// off while the recovery overlay shows, so it shows above everything.
fn frame_flags(az: &Aizome) -> FrameFlags {
    if az.recovery.is_open() { FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT } else { FrameFlags::DEFAULT }
}

/// On SDR outputs, suppress primary/overlay plane scanout whenever any surface
/// requires colour-conversion shaders (e.g., an HDR PQ or wide-gamut window on
/// an SDR display).
fn frame_flags_for(az: &Aizome, has_color_converted: bool) -> FrameFlags {
    if has_color_converted { FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT } else { frame_flags(az) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::backend::renderer::sync::Fence;
    use std::collections::VecDeque;
    use std::os::fd::OwnedFd;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    /// The fences waited on, by id, in order.
    type Waited = Arc<Mutex<Vec<u8>>>;

    /// A real Smithay SyncPoint whose underlying fence can be interrupted,
    /// without EGL, DRM or a physical GPU. Unscripted waits fail the test.
    #[derive(Debug)]
    struct ScriptedFence {
        id: u8,
        waits: Mutex<VecDeque<bool>>,
        reached: AtomicBool,
        waited: Waited,
    }

    impl Fence for ScriptedFence {
        fn is_signaled(&self) -> bool {
            self.reached.load(Ordering::SeqCst)
        }

        fn wait(&self) -> Result<(), Interrupted> {
            self.waited.lock().unwrap().push(self.id);
            if self.waits.lock().unwrap().pop_front().expect("unexpected fence wait") {
                self.reached.store(true, Ordering::SeqCst);
                Ok(())
            } else {
                Err(Interrupted)
            }
        }

        fn is_exportable(&self) -> bool {
            false
        }

        fn export(&self) -> Option<OwnedFd> {
            None
        }
    }

    fn scripted_fence(id: u8, waits: &[bool], waited: &Waited) -> SyncPoint {
        ScriptedFence {
            id,
            waits: Mutex::new(waits.iter().copied().collect()),
            reached: AtomicBool::new(false),
            waited: waited.clone(),
        }
        .into()
    }

    fn assert_same_fence(pending: &Option<SyncPoint>, expected: &SyncPoint) {
        assert!(std::ptr::eq(
            pending.as_ref().expect("copy fence was lost").get::<ScriptedFence>().unwrap(),
            expected.get::<ScriptedFence>().unwrap(),
        ));
    }

    #[test]
    fn failed_copy_wait_keeps_fence_until_a_retry_succeeds() {
        let waited = Waited::default();
        let fence = scripted_fence(1, &[false, true], &waited);
        let mut copied = Some(fence.clone());
        // The caller draws nothing after an error.
        assert!(wait_for_copy(&mut copied, |sync| sync.wait()).is_err());
        assert_same_fence(&copied, &fence);
        assert_eq!(*waited.lock().unwrap(), [1]);
        wait_for_copy(&mut copied, |sync| sync.wait()).unwrap();
        assert!(copied.is_none());
        assert_eq!(*waited.lock().unwrap(), [1, 1]);

        // Once the copy is ordered, a frame with no new copy needs no wait.
        wait_for_copy(&mut copied, |_| -> Result<(), Interrupted> { panic!("waited without a pending copy") }).unwrap();
    }

    #[test]
    fn finished_copy_is_not_waited_for_again() {
        let waited = Waited::default();
        let fence = scripted_fence(5, &[true], &waited);
        let mut copied = None;
        // The scan-out wait sees the copy through,
        wait_before_scanout(&mut copied, true, Some(&fence), true).unwrap();
        assert_same_fence(&copied, &fence);
        // so the next frame has nothing left to wait for: the fence has no
        // second wait scripted, and one would fail the test.
        wait_for_copy(&mut copied, |sync| sync.wait()).unwrap();
        assert!(copied.is_none());
        assert_eq!(*waited.lock().unwrap(), [5]);
    }

    #[test]
    fn interrupted_scanout_keeps_new_copy_and_blocks_the_next_output() {
        let waited = Waited::default();
        let fence = scripted_fence(2, &[false, false, true], &waited);
        let mut copied = None;
        // The caller submits nothing after an error (until it gives up).
        assert!(wait_before_scanout(&mut copied, true, Some(&fence), true).is_err());
        assert_same_fence(&copied, &fence);
        assert_eq!(*waited.lock().unwrap(), [2]);

        // Another output on this GPU must still wait for the unpresented
        // frame's copy; an interrupted wait cannot let it overwrite it.
        assert!(wait_for_copy(&mut copied, |sync| sync.wait()).is_err());
        assert_same_fence(&copied, &fence);
        assert_eq!(*waited.lock().unwrap(), [2, 2]);

        wait_for_copy(&mut copied, |sync| sync.wait()).unwrap();
        assert!(copied.is_none());
        wait_before_scanout(&mut copied, true, Some(&SyncPoint::signaled()), true).unwrap();
        assert_eq!(*waited.lock().unwrap(), [2, 2, 2]);
    }

    #[test]
    fn single_gpu_scanout_waits_without_recording_a_cross_gpu_copy() {
        let waited = Waited::default();
        let fence = scripted_fence(3, &[false, true], &waited);
        let mut copied = None;
        assert!(wait_before_scanout(&mut copied, false, Some(&fence), true).is_err());
        assert!(copied.is_none());
        assert_eq!(*waited.lock().unwrap(), [3]);
        wait_before_scanout(&mut copied, false, Some(&fence), true).unwrap();
        assert!(copied.is_none());
        assert_eq!(*waited.lock().unwrap(), [3, 3]);
    }

    #[test]
    fn empty_direct_scanout_and_kms_fenced_frames_need_no_cpu_wait() {
        let waited = Waited::default();
        let fence = scripted_fence(4, &[], &waited);
        // No script: any CPU wait here fails. An empty frame and direct
        // scan-out bring no fence; a frame KMS takes with its fence has it
        // remembered, not waited for.
        for sync in [None, Some(&fence)] {
            let mut copied = None;
            wait_before_scanout(&mut copied, true, sync, false).unwrap();
            if sync.is_some() {
                assert_same_fence(&copied, &fence);
            } else {
                assert!(copied.is_none());
            }
        }
        assert!(waited.lock().unwrap().is_empty());
    }

    #[test]
    fn failing_wait_holds_a_frame_back_only_so_often() {
        let event_loop = EventLoop::<()>::try_new().unwrap();
        let mut redraw = Redraw::Idle;
        let mut queued = false;
        let mut held = 0;
        // Each failed try starts as `Udev::redraw` does: it reads how often
        // the frame has been held back, and may hold it once more.
        while redraw.holds().may_hold() {
            let holds = redraw.holds();
            redraw = Redraw::Idle;
            redraw.retry(holds, &mut queued, &event_loop.handle(), Duration::from_millis(1)).unwrap();
            held += 1;
            assert!(held <= Holds::MOST, "a wait that keeps failing would hold the output back for good");
        }
        assert_eq!(held, Holds::MOST);
        assert!(matches!(redraw, Redraw::RetryAt { .. }), "the try that goes ahead is still timed");

        // A frame that got through starts the count afresh.
        redraw = Redraw::WaitingForVBlank;
        assert!(redraw.holds().may_hold());
    }

    #[test]
    fn synchronization_retry_wakes_without_input_and_does_not_spin() {
        let mut event_loop = EventLoop::<bool>::try_new().unwrap();
        let mut timed_out = false;
        event_loop
            .handle()
            .insert_source(Timer::from_duration(Duration::from_secs(1)), |_, _, timed_out| {
                *timed_out = true;
                TimeoutAction::Drop
            })
            .unwrap();
        let mut redraw = Redraw::Idle;
        let mut queued = false;
        redraw.retry(Holds::default(), &mut queued, &event_loop.handle(), Duration::from_millis(20)).unwrap();
        let Redraw::RetryAt { at, .. } = redraw else { panic!("no retry deadline") };
        assert!(queued, "no vblank will requeue an unsubmitted frame");
        assert!(!redraw.due(at - Duration::from_nanos(1)), "unrelated events must not retry early");
        assert!(redraw.due(at));
        event_loop.dispatch(None, &mut timed_out).unwrap();
        assert!(!timed_out, "the retry did not wake the loop before the safety timer");
        assert!(redraw.due(Instant::now()), "the timer must wake the loop without input or vblank");
        assert!(queued);

        // A reset or successful redraw can supersede a retry before its
        // timer fires. The old timer must not make another frame eligible.
        redraw.retry(Holds::default(), &mut queued, &event_loop.handle(), Duration::from_millis(1)).unwrap();
        redraw = Redraw::WaitingForVBlank;
        event_loop.dispatch(None, &mut timed_out).unwrap();
        assert!(!timed_out);
        assert!(!redraw.due(Instant::now()));
        assert_eq!(redraw, Redraw::WaitingForVBlank);
    }

    #[test]
    fn libinput_never_turns_scrolling_round_itself() {
        let mut input = aizome_config::Input::default();
        input.pointer.natural_scroll = true;
        input.touchpad.natural_scroll = true;
        input.pointer.speed = 3.0;
        for touchpad in [false, true] {
            assert!(!device_scroll(&input, touchpad).natural, "turned round twice (touchpad {touchpad})");
        }
        assert_eq!(device_scroll(&input, false).speed, 1.0);
    }

    #[test]
    fn edid_names() {
        let mut e = vec![0u8; 128];
        e[0..8].copy_from_slice(&[0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0]);
        // "BOE": B=2, O=15, E=5.
        let id: u16 = (2 << 10) | (15 << 5) | 5;
        e[8..10].copy_from_slice(&id.to_be_bytes());
        e[54..59].copy_from_slice(&[0, 0, 0, 0xfc, 0]);
        e[59..67].copy_from_slice(b"NE135A1\n");
        let (make, model, _) = parse_edid(&e).unwrap();
        assert_eq!(make, "BOE");
        assert_eq!(model, "NE135A1");
        assert!(parse_edid(&[0; 10]).is_none());
    }

    /// A Studio Display's halves on DP-1 and DP-2, as the kernel has them.
    fn studio_display() -> (Tile, Tile) {
        let left = Tile::parse(b"1:1:2:1:0:0:2560:2880\0").unwrap();
        let right = Tile::parse(b"1:1:2:1:1:0:2560:2880\0").unwrap();
        (left, right)
    }

    #[test]
    fn tiles_parse_from_the_kernels_text() {
        let (left, right) = studio_display();
        assert_eq!(
            right,
            Tile { group: 1, single_monitor: true, columns: 2, rows: 1, column: 1, row: 0, width: 2560, height: 2880 }
        );
        assert!(left.first() && !right.first());
        assert_eq!(left.whole(), (5120, 2880));
        assert_eq!(Tile::parse(b"1:1:2:1:0:0:2560\0"), None);
        assert_eq!(Tile::parse(b"1:1:2:1:0:0:2560:x\0"), None);
        assert_eq!(Tile::parse(b""), None);
    }

    #[test]
    fn only_an_active_full_panel_mode_covers_a_sibling() {
        let (left, right) = studio_display();
        let cover = |mode| covered_by(Some(right), [("DP-1", Some(left), mode)]);
        assert_eq!(cover(Some((5120, 2880))), Some("DP-1"));
        // Disabled, failed initialization, and not-yet-allocated first tiles
        // all lack a surface, even if they advertise the full-panel mode.
        assert_eq!(cover(None), None);
        assert_eq!(cover(Some((2560, 2880))), None);
        assert_eq!(cover(Some((3840, 2160))), None);
        assert_eq!(covered_by(Some(left), [("DP-2", Some(right), Some((5120, 2880)))]), None);
        assert_eq!(covered_by(Some(right), [("DP-3", Some(Tile { group: 2, ..left }), Some((5120, 2880)))]), None);
        assert_eq!(covered_by(None, [("DP-1", Some(left), Some((5120, 2880)))]), None);
        let wall = Some(Tile { single_monitor: false, ..right });
        assert_eq!(covered_by(wall, [("DP-1", Some(left), Some((5120, 2880)))]), None);
    }

    fn output(name: &str) -> Output {
        let physical = PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Unknown".into(),
            model: "Unknown".into(),
        };
        Output::new(name.into(), physical)
    }

    #[test]
    fn an_output_that_fails_to_turn_on_stays_off_to_be_tried_again() {
        let (panel, monitor) = (output("eDP-1"), output("DP-2"));
        let mut off = HashMap::from([("eDP-1".to_string(), 1), ("DP-2".to_string(), 2)]);
        let mut listed = vec![panel.clone(), monitor.clone()];

        // Out of both lists while it is set up afresh.
        let turning_on = TurningOn::take(&mut off, &mut listed, "eDP-1").expect("eDP-1 is off");
        assert!(!off.contains_key("eDP-1"));
        assert_eq!(listed, std::slice::from_ref(&monitor));
        // The modeset failed: nothing came on.
        turning_on.settle(&mut off, &mut listed, false);
        assert_eq!(off.get("eDP-1"), Some(&1), "the backend forgot an output that didn't come on");
        assert_eq!(listed, [panel, monitor.clone()], "an output that didn't come on is no longer listed as off");

        // So a later attempt finds it, and one that works takes it off for good.
        let again = TurningOn::take(&mut off, &mut listed, "eDP-1").expect("still off, to be tried again");
        again.settle(&mut off, &mut listed, true);
        assert_eq!(off, HashMap::from([("DP-2".to_string(), 2)]));
        assert_eq!(listed, [monitor]);
        assert!(TurningOn::take(&mut off, &mut listed, "eDP-1").is_none(), "an output that is on isn't off");
    }

    #[test]
    fn hidpi_panels_get_scale_2() {
        assert_eq!(auto_scale(2880, 290), 2.0);
        assert_eq!(auto_scale(1920, 527), 1.0);
        assert_eq!(auto_scale(1920, 0), 1.0);
    }
}

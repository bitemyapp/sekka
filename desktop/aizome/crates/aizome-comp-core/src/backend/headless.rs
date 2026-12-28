//! Outputs that exist only in memory: frames render offscreen with GLES
//! (EGL on a DRM render node through GBM) or pixman, paced by a 60 Hz
//! timer that runs only while something is damaged.

use std::collections::HashMap;
use std::time::Instant;

use smithay::backend::allocator::Fourcc;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::gbm::GbmDevice;
use smithay::backend::drm::{DrmDeviceFd, DrmNode, NodeType};
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::gles::{GlesRenderbuffer, GlesRenderer};
use smithay::backend::renderer::pixman::PixmanRenderer;
use smithay::backend::renderer::{Bind, ImportDma, ImportMemWl, Offscreen};
use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::{DeviceFd, Size};
use smithay::wayland::dmabuf::DmabufFeedbackBuilder;
use tracing::{info, warn};

use super::{Capture, capture_with, post_frame, render_frame, render_hdr_pass, scene_for, scene_for_target};
use crate::cli::{HeadlessOutput, RendererKind};
use crate::color::math::TargetSpace;
use crate::color::pipeline::{HdrPassState, probe_gles_hdr_support};
use crate::color::{OutputColorCapabilities, OutputColorData, OutputColorState};
use crate::render::OutputElement;
use crate::state::{Aizome, State};

pub enum HeadlessRenderer {
    Gles(Box<GlesRenderer>),
    Pixman(PixmanRenderer),
}

enum Target {
    Gles(GlesRenderbuffer),
    Pixman(smithay::reexports::pixman::Image<'static, 'static>),
}

struct HeadlessOutputState {
    target: Target,
    tracker: OutputDamageTracker,
    /// What changed under blurs since the last frame ([`crate::blur`]).
    blur_probe: crate::blur::Probe,
    /// Persistent `GL_RGBA16F` linear intermediate while HDR is active.
    hdr_pass: Option<HdrPassState>,
    /// Dither precision matching `target` (10 for 10-bit renderbuffer, 8 for 8-bit).
    dither_bits: u8,
    rendered_once: bool,
    timer: Option<RegistrationToken>,
}

pub struct Headless {
    pub renderer: HeadlessRenderer,
    /// True if GLES supports FP16 offscreen buffers and HDR shaders.
    gles_hdr: bool,
    /// Thumbnails drawn once and kept (pixman).
    thumbs: crate::thumbs::ThumbCache,
    outputs: HashMap<Output, HeadlessOutputState>,
    render_node: Option<DrmNode>,
    configs: Vec<HeadlessOutput>,
}

impl Headless {
    /// Sets up the renderer: GLES on the first usable render node unless
    /// pixman is asked for, and pixman when GLES fails.
    pub fn new(renderer: Option<RendererKind>, outputs: Vec<HeadlessOutput>) -> Headless {
        let (mut renderer, render_node) = match renderer {
            Some(RendererKind::Pixman) => (HeadlessRenderer::Pixman(PixmanRenderer::new().expect("pixman")), None),
            _ => match gles_on_render_node() {
                Ok((r, node)) => (HeadlessRenderer::Gles(Box::new(r)), Some(node)),
                Err(e) => {
                    warn!("GLES unavailable ({e}); rendering with pixman");
                    (HeadlessRenderer::Pixman(PixmanRenderer::new().expect("pixman")), None)
                }
            },
        };
        let gles_hdr = match &mut renderer {
            HeadlessRenderer::Gles(r) => probe_gles_hdr_support(r.as_mut()),
            HeadlessRenderer::Pixman(_) => false,
        };
        Headless {
            renderer,
            gles_hdr,
            thumbs: crate::thumbs::ThumbCache::new(Fourcc::Abgr8888),
            outputs: HashMap::new(),
            render_node,
            configs: outputs,
        }
    }

    pub fn renderer_name(&self) -> &'static str {
        match self.renderer {
            HeadlessRenderer::Gles(_) => "gles",
            HeadlessRenderer::Pixman(_) => "pixman",
        }
    }

    /// Creates the outputs and the dmabuf global (GLES only).
    pub fn init(state: &mut State) {
        let crate::backend::Backend::Headless(h) = &mut state.backend else { return };
        let configs = h.configs.clone();
        // Every wl_shm format the renderer reads (ABGR and XBGR besides the
        // two every compositor has).
        let formats: Vec<_> = match &h.renderer {
            HeadlessRenderer::Gles(r) => r.shm_formats().collect(),
            HeadlessRenderer::Pixman(r) => r.shm_formats().collect(),
        };
        state.az.shm.update_formats(formats);
        if let (HeadlessRenderer::Gles(r), Some(node)) = (&mut h.renderer, h.render_node) {
            let formats = r.dmabuf_formats();
            match DmabufFeedbackBuilder::new(node.dev_id(), formats).build() {
                Ok(feedback) => {
                    let global = state.az.dmabuf.create_global_with_default_feedback::<State>(&state.az.dh, &feedback);
                    state.az.dmabuf_global = Some(global);
                }
                Err(e) => warn!("no dmabuf feedback: {e}"),
            }
        }
        let gles_hdr = h.gles_hdr;
        let mut x = 0;
        for (i, c) in configs.iter().enumerate() {
            let name = c.name.clone().unwrap_or_else(|| format!("HEADLESS-{}", i + 1));
            let output = Output::new(
                name,
                PhysicalProperties {
                    size: ((c.width as f64 / 5.0) as i32, (c.height as f64 / 5.0) as i32).into(),
                    subpixel: Subpixel::Unknown,
                    make: "Aizome".into(),
                    model: "Headless".into(),
                },
            );
            let mode = Mode { size: (c.width, c.height).into(), refresh: 60_000 };
            output.add_mode(mode);
            output.set_preferred(mode);
            let caps =
                if gles_hdr { OutputColorCapabilities::headless_hdr() } else { OutputColorCapabilities::default() };
            OutputColorData::set(&output, OutputColorState::new(caps));
            let pos = (x, 0);
            crate::outputs::add_output(&mut state.az, &output, mode, c.scale, pos, "");
            let mut hdr_on = false;
            if c.hdr {
                if gles_hdr {
                    if let Err(e) = crate::outputs::apply_color_settings(&mut state.az, &output, Some(true), None) {
                        warn!("headless HDR on {}: {e}", output.name());
                    } else {
                        hdr_on = true;
                    }
                } else {
                    warn!("ignoring +hdr on {}: HDR requires GLES with FP16 support", output.name());
                }
            }
            x += (c.width as f64 / c.scale).round() as i32;
            let h = state.backend.headless_mut().unwrap();
            h.add_target(&output, hdr_on);
        }
    }

    fn add_target(&mut self, output: &Output, hdr: bool) {
        let Some(mode) = output.current_mode() else { return };
        let size = Size::from((mode.size.w, mode.size.h));
        let (target, dither_bits) = match &mut self.renderer {
            HeadlessRenderer::Gles(r) => {
                if hdr {
                    match Offscreen::<GlesRenderbuffer>::create_buffer(r.as_mut(), Fourcc::Abgr2101010, size) {
                        Ok(rb) => (Target::Gles(rb), 10),
                        Err(_) => (
                            Target::Gles(
                                Offscreen::<GlesRenderbuffer>::create_buffer(r.as_mut(), Fourcc::Abgr8888, size)
                                    .expect("an offscreen renderbuffer"),
                            ),
                            8,
                        ),
                    }
                } else {
                    (
                        Target::Gles(
                            Offscreen::<GlesRenderbuffer>::create_buffer(r.as_mut(), Fourcc::Abgr8888, size)
                                .expect("an offscreen renderbuffer"),
                        ),
                        8,
                    )
                }
            }
            HeadlessRenderer::Pixman(r) => {
                (Target::Pixman(r.create_buffer(Fourcc::Abgr8888, size).expect("an offscreen image")), 8)
            }
        };
        self.outputs.insert(
            output.clone(),
            HeadlessOutputState {
                target,
                tracker: OutputDamageTracker::from_output(output),
                blur_probe: Default::default(),
                hdr_pass: None,
                dither_bits,
                rendered_once: false,
                timer: None,
            },
        );
    }

    /// Night Light changed: HDR outputs apply it in Pass 2, so queue a redraw.
    pub fn set_temperature(&mut self, az: &mut Aizome) {
        let hdr_outputs: Vec<Output> =
            az.outputs.iter().filter(|o| az.out.get(*o).is_some_and(|s| s.color.hdr)).cloned().collect();
        for o in hdr_outputs {
            az.queue_redraw(&o);
        }
    }

    /// Mode, scale, position, transform, HDR, and turning outputs off and on
    /// (an output off has no buffer and no place in the layout).
    pub fn configure_output(&mut self, az: &mut Aizome, change: &crate::outputs::OutputChange) -> Result<(), String> {
        let output = az.known_output(&change.name).ok_or_else(|| format!("no output {}", change.name))?;
        let off = az.disabled_outputs.contains(&output);
        if change.enabled == Some(false) {
            if !off {
                crate::outputs::disable(az, &output);
                self.outputs.remove(&output);
            }
            return Ok(());
        }
        // Validate HDR / sdr_brightness before mutating output layout.
        if change.hdr == Some(true) && !OutputColorData::get(&output).capabilities.hdr_supported {
            return Err(format!("{} does not support HDR", output.name()));
        }
        if let Some(nits) = change.sdr_brightness {
            use aizome_config::compositor::{MAX_SDR_BRIGHTNESS, MIN_SDR_BRIGHTNESS};
            if !(MIN_SDR_BRIGHTNESS..=MAX_SDR_BRIGHTNESS).contains(&nits) {
                return Err(format!(
                    "sdr_brightness {nits} is out of range ({MIN_SDR_BRIGHTNESS}–{MAX_SDR_BRIGHTNESS} cd/m²)"
                ));
            }
        }
        if let Some((w, h, _)) = change.mode {
            let mode = Mode { size: (w, h).into(), refresh: 60_000 };
            output.add_mode(mode);
            output.change_current_state(Some(mode), None, None, None);
        }
        if off {
            if change.enabled != Some(true) {
                return Ok(());
            }
            let refresh = output.current_mode().map(|m| m.refresh).unwrap_or(60_000);
            let mut os = crate::state::OutputState::new(refresh);
            os.color = OutputColorData::get(&output);
            az.out.insert(output.clone(), os);
            let pos = crate::outputs::free_position(az, change.position);
            output.change_current_state(None, None, None, Some(pos.into()));
            crate::outputs::attach(az, &output);
        }
        let color_changed = crate::outputs::apply_color_settings(az, &output, change.hdr, change.sdr_brightness)?;
        crate::outputs::apply_logical(az, change)?;
        let hdr_on = OutputColorData::get(&output).hdr;
        let rebuild = change.mode.is_some()
            || change.transform.is_some()
            || change.scale.is_some()
            || change.enabled == Some(true)
            || change.hdr.is_some()
            || !self.outputs.contains_key(&output);
        if rebuild {
            self.outputs.remove(&output);
            self.add_target(&output, hdr_on);
        } else if color_changed
            && let Some(hs) = self.outputs.get_mut(&output)
            && let Some(pass) = hs.hdr_pass.as_mut()
        {
            pass.valid = false;
        }
        az.queue_redraw(&output);
        Ok(())
    }

    /// Imports a surface tree when the renderer copies wl_shm pixels (GLES),
    /// and says whether `fresh` were copied.
    pub fn import_shm_copies(
        &mut self,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        fresh: &[smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer],
    ) -> bool {
        match &mut self.renderer {
            HeadlessRenderer::Gles(r) => super::import_fresh(r.as_mut(), surface, fresh),
            HeadlessRenderer::Pixman(_) => false,
        }
    }

    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        match &mut self.renderer {
            HeadlessRenderer::Gles(r) => r.import_dmabuf(dmabuf, None).is_ok(),
            HeadlessRenderer::Pixman(r) => r.import_dmabuf(dmabuf, None).is_ok(),
        }
    }

    /// Whether an output's next frame is due: paced to the refresh rate
    /// (a timer brings the loop back when it is).
    pub fn frame_due(&mut self, az: &mut Aizome, output: &Output) -> bool {
        let Some(hs) = self.outputs.get_mut(output) else { return false };
        let Some(os) = az.out.get(output) else { return false };
        if !os.powered {
            if let Some(o) = az.out.get_mut(output) {
                o.redraw_queued = false;
            }
            return false;
        }
        if let Some(last) = os.last_frame {
            let due = last + os.refresh;
            if Instant::now() < due {
                if hs.timer.is_none() {
                    let o = output.clone();
                    let token = az
                        .lh
                        .insert_source(Timer::from_deadline(due), move |_, _, state: &mut State| {
                            if let Some(h) = state.backend.headless_mut()
                                && let Some(hs) = h.outputs.get_mut(&o)
                            {
                                hs.timer = None;
                            }
                            TimeoutAction::Drop
                        })
                        .ok();
                    hs.timer = token;
                }
                return false;
            }
        }
        true
    }

    pub fn redraw(
        &mut self,
        az: &mut Aizome,
        output: &Output,
        mut scene: crate::scene::Scene,
        clear: [f32; 4],
        started: Instant,
    ) {
        let Some(hs) = self.outputs.get_mut(output) else { return };
        if let Some(o) = az.out.get_mut(output) {
            o.redraw_queued = false;
        }
        let age = if hs.rendered_once { 1 } else { 0 };
        let color = az.out.get(output).map(|o| o.color.clone()).unwrap_or_else(|| OutputColorData::get(output));
        let result = match (&mut self.renderer, &mut hs.target) {
            (HeadlessRenderer::Gles(r), Target::Gles(rb)) if color.hdr => {
                let r = r.as_mut();
                let Some(size) = az.output_pixels(output) else { return };
                let scale = output.current_scale().fractional_scale();
                let sdr_brightness = color.effective_sdr_brightness();
                let max_lum = color.capabilities.max_luminance;
                let night_kelvin =
                    if az.night.current == 0 { aizome_config::compositor::NEUTRAL_K } else { az.night.current };
                let target_space =
                    TargetSpace::HdrLinearBt2020 { sdr_brightness: sdr_brightness as f32, max_luminance: max_lum };
                let (mut elements, clear_nits) =
                    scene_for_target::<_, GlesRenderbuffer>(r, az, output, &scene, clear, target_space);
                crate::blur::prepare(&mut hs.blur_probe, output, &mut elements, None);
                match HdrPassState::ensure(&mut hs.hdr_pass, r, size, scale, sdr_brightness, night_kelvin) {
                    Ok(pass) => {
                        match render_hdr_pass(r, pass, &elements, clear_nits, night_kelvin, max_lum, hs.dither_bits) {
                            Ok((present, _changed, states)) => {
                                let present_elems = [OutputElement::HdrPresent(present)];
                                match r.bind(rb) {
                                    Ok(mut fb) => render_frame(
                                        r,
                                        &mut fb,
                                        &mut hs.tracker,
                                        age,
                                        &present_elems,
                                        [0.0, 0.0, 0.0, 1.0],
                                        started,
                                        true,
                                    )
                                    .map(|mut f| {
                                        f.states = states;
                                        f
                                    }),
                                    Err(e) => Err(format!("bind: {e:?}")),
                                }
                            }
                            Err(e) => Err(e),
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            (HeadlessRenderer::Gles(r), Target::Gles(rb)) => {
                hs.hdr_pass = None;
                let r = r.as_mut();
                let (mut elements, clear) = scene_for::<_, GlesRenderbuffer>(r, az, output, &scene, clear);
                crate::blur::prepare(&mut hs.blur_probe, output, &mut elements, None);
                match r.bind(rb) {
                    Ok(mut fb) => render_frame(r, &mut fb, &mut hs.tracker, age, &elements, clear, started, true),
                    Err(e) => Err(format!("bind: {e:?}")),
                }
            }
            (HeadlessRenderer::Pixman(r), Target::Pixman(img)) => {
                self.thumbs.bake(r, &mut scene, output.current_scale().fractional_scale());
                let (elements, clear) =
                    scene_for::<_, smithay::reexports::pixman::Image<'static, 'static>>(r, az, output, &scene, clear);
                match r.bind(img) {
                    Ok(mut fb) => render_frame(r, &mut fb, &mut hs.tracker, age, &elements, clear, started, false),
                    Err(e) => Err(format!("bind: {e:?}")),
                }
            }
            _ => Err("renderer and target disagree".into()),
        };
        match result {
            Ok(frame) => {
                hs.rendered_once = true;
                post_frame(az, output, &frame, true);
            }
            Err(e) => warn!("rendering {} failed: {e}", output.name()),
        }
    }

    pub fn screencopy(
        &mut self,
        az: &mut Aizome,
        job: &mut crate::protocols::capture::Job,
    ) -> Result<crate::protocols::capture::Outcome, String> {
        use crate::protocols::capture::{copy_gpu, copy_pixman};
        match &mut self.renderer {
            HeadlessRenderer::Gles(r) => copy_gpu::<GlesRenderer, GlesRenderbuffer>(r.as_mut(), az, job),
            HeadlessRenderer::Pixman(r) => copy_pixman(r, az, job),
        }
    }

    pub fn screencopy_dmabuf(&mut self) -> Option<crate::protocols::capture::DmabufTarget> {
        match (&self.renderer, self.render_node) {
            // Only with a render node clients can allocate on.
            (HeadlessRenderer::Gles(r), Some(node)) => {
                crate::protocols::capture::dmabuf_target(node.dev_id(), r.as_ref())
            }
            _ => None,
        }
    }

    pub fn render_to_memory(
        &mut self,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        size: smithay::utils::Size<i32, smithay::utils::Physical>,
        scale: f64,
    ) -> Result<Capture, String> {
        match &mut self.renderer {
            HeadlessRenderer::Gles(r) => {
                super::memory_with::<GlesRenderer, GlesRenderbuffer>(r.as_mut(), surface, size, scale)
            }
            HeadlessRenderer::Pixman(r) => super::memory_with::<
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
        match &mut self.renderer {
            HeadlessRenderer::Gles(r) => {
                capture_with::<GlesRenderer, GlesRenderbuffer>(r.as_mut(), az, output, scene, clear)
            }
            HeadlessRenderer::Pixman(r) => {
                // As the screen shows it.
                let mut scene = scene.clone();
                self.thumbs.bake(r, &mut scene, output.current_scale().fractional_scale());
                capture_with::<PixmanRenderer, smithay::reexports::pixman::Image<'static, 'static>>(
                    r, az, output, &scene, clear,
                )
            }
        }
    }
}

/// GLES on the first render node that takes an EGL context.
fn gles_on_render_node() -> Result<(GlesRenderer, DrmNode), String> {
    let mut nodes: Vec<std::path::PathBuf> = std::fs::read_dir("/dev/dri")
        .map_err(|e| format!("/dev/dri: {e}"))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("renderD")))
        .collect();
    nodes.sort();
    if let Ok(p) = std::env::var("AIZOME_RENDER_NODE") {
        nodes.insert(0, p.into());
    }
    let mut last = String::from("no render nodes");
    for path in nodes {
        match open_gles(&path) {
            Ok(r) => {
                info!("rendering with GLES on {}", path.display());
                return Ok(r);
            }
            Err(e) => last = format!("{}: {e}", path.display()),
        }
    }
    Err(last)
}

fn open_gles(path: &std::path::Path) -> Result<(GlesRenderer, DrmNode), String> {
    use std::os::fd::OwnedFd;
    let file = std::fs::OpenOptions::new().read(true).write(true).open(path).map_err(|e| e.to_string())?;
    let node = DrmNode::from_path(path).map_err(|e| e.to_string())?;
    let node = match node.ty() {
        NodeType::Render => node,
        _ => node.node_with_type(NodeType::Render).and_then(|n| n.ok()).unwrap_or(node),
    };
    let fd = DrmDeviceFd::new(DeviceFd::from(OwnedFd::from(file)));
    let gbm = GbmDevice::new(fd).map_err(|e| e.to_string())?;
    // Safety: the GBM device outlives the display (it's moved into it).
    let display = unsafe { EGLDisplay::new(gbm) }.map_err(|e| e.to_string())?;
    let context = EGLContext::new(&display).map_err(|e| e.to_string())?;
    // Safety: the context is current on this thread only.
    let renderer = unsafe { GlesRenderer::new(context) }.map_err(|e| e.to_string())?;
    Ok((renderer, node))
}

//! `wp-color-management-v1` (versions 1, 2, and 3).
//!
//! Allows Wayland clients (games, Vulkan/OpenGL WSI, video players like mpv,
//! browsers, GTK4, Qt6) to:
//! - inspect each output's active colour space and luminance bounds
//!   (`wp_color_management_output_v1`),
//! - receive per-surface preferred image description updates as windows move
//!   between SDR and HDR displays or display settings change
//!   (`wp_color_management_surface_feedback_v1`), and
//! - attach parametric, `windows_scrgb`, or `windows_bt2100` image descriptions
//!   to surfaces (double-buffered on `wl_surface.commit`).

use std::sync::Mutex;

use smithay::output::Output;
use smithay::reexports::wayland_protocols::wp::color_management::v1::server::{
    wp_color_management_output_v1 as cm_output, wp_color_management_surface_feedback_v1 as cm_feedback,
    wp_color_management_surface_v1 as cm_surface, wp_color_manager_v1 as cm_manager,
    wp_image_description_creator_icc_v1 as icc_creator, wp_image_description_creator_params_v1 as params_creator,
    wp_image_description_info_v1 as desc_info, wp_image_description_reference_v1 as desc_ref,
    wp_image_description_v1 as img_desc,
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum, Weak,
};
use smithay::wayland::compositor::{get_parent, with_states};

use crate::color::{
    ColorPrimaries, ImageDescription, Luminances, NamedPrimaries, OutputColorData, RenderingIntent, SurfaceColorCached,
    TargetVolume, TransferFunction, next_image_desc_id,
};
use crate::state::{Aizome, State};

use cm_feedback::WpColorManagementSurfaceFeedbackV1 as SurfaceFeedback;
use cm_manager::WpColorManagerV1 as Manager;
use cm_output::WpColorManagementOutputV1 as CmOutput;
use cm_surface::WpColorManagementSurfaceV1 as CmSurface;
use desc_info::WpImageDescriptionInfoV1 as DescInfo;
use desc_ref::WpImageDescriptionReferenceV1 as DescRef;
use icc_creator::WpImageDescriptionCreatorIccV1 as IccCreator;
use img_desc::WpImageDescriptionV1 as ImgDesc;
use params_creator::WpImageDescriptionCreatorParamsV1 as ParamsCreator;

/// Compositor-wide registry of live `wp_color_management_output_v1` and
/// `wp_color_management_surface_feedback_v1` bindings for change notifications.
pub struct ColorManagementState {
    outputs: Vec<(CmOutput, Output)>,
    feedbacks: Vec<FeedbackBinding>,
}

struct FeedbackBinding {
    resource: SurfaceFeedback,
    surface: Weak<WlSurface>,
    last_id: u64,
}

impl ColorManagementState {
    pub fn new(dh: &DisplayHandle) -> Self {
        dh.create_global::<State, Manager, ()>(3, ());
        Self { outputs: Vec::new(), feedbacks: Vec::new() }
    }
}

/// Marker stored on a `WlSurface` to enforce at most one active
/// `wp_color_management_surface_v1` per surface (`error::surface_exists`).
#[derive(Default)]
struct SurfaceCmMarker(Mutex<bool>);

pub struct CmOutputData {
    output: Option<Output>,
}

pub struct CmSurfaceData {
    surface: Weak<WlSurface>,
}

pub struct FeedbackData {
    surface: Weak<WlSurface>,
}

#[derive(Clone, Debug)]
pub enum ImgDescState {
    Ready { desc: ImageDescription, info_allowed: bool },
    Failed,
}

pub struct ImgDescData {
    pub state: ImgDescState,
}

pub struct DescRefData {
    pub state: ImgDescState,
}

#[derive(Default)]
struct ParamsBuilder {
    tf: Option<TransferFunction>,
    primaries: Option<ColorPrimaries>,
    primaries_named: Option<NamedPrimaries>,
    luminances: Option<Luminances>,
    mastering_primaries: Option<ColorPrimaries>,
    mastering_luminance: Option<(f32, f32)>,
    max_cll: Option<f32>,
    max_fall: Option<f32>,
}

pub struct ParamsCreatorData {
    builder: Mutex<ParamsBuilder>,
}

/// Emits `ready2` on v2+ or `ready` on v1.
fn emit_ready(desc_res: &ImgDesc, id: u64) {
    if desc_res.version() >= 2 {
        desc_res.ready2((id >> 32) as u32, id as u32);
    } else {
        desc_res.ready(id as u32);
    }
}

/// Emits `preferred_changed2` on v2+ or `preferred_changed` on v1.
fn emit_preferred_changed(fb: &SurfaceFeedback, id: u64) {
    if fb.version() >= 2 {
        fb.preferred_changed2((id >> 32) as u32, id as u32);
    } else {
        fb.preferred_changed(id as u32);
    }
}

/// Resolves the output whose colour description is preferred for `surface`.
pub fn preferred_output_for_surface(az: &Aizome, surface: &WlSurface) -> Option<Output> {
    let mut root = surface.clone();
    while let Some(parent) = get_parent(&root) {
        root = parent;
    }
    if let Some(id) = az.window_for_surface(&root)
        && let Some(rect) = az.window_rect(id)
        && let Some(o) = az.output_for_rect(rect)
    {
        return Some(o);
    }
    for o in &az.outputs {
        let map = smithay::desktop::layer_map_for_output(o);
        if map.layer_for_surface(&root, smithay::desktop::WindowSurfaceType::ALL).is_some() {
            return Some(o.clone());
        }
    }
    az.primary_output().or_else(|| az.outputs.first().cloned())
}

/// Computes the preferred [`ImageDescription`] for `surface`.
fn preferred_description_for_surface(az: &Aizome, surface: &WlSurface) -> ImageDescription {
    if let Some(output) = preferred_output_for_surface(az, surface) {
        OutputColorData::get(&output).image_description()
    } else {
        ImageDescription::srgb()
    }
}

/// Notifies all `wp_color_management_output_v1` clients watching `output` and
/// updates any `wp_color_management_surface_feedback_v1` whose preferred output
/// changed.
pub fn notify_output_changed(az: &mut Aizome, output: &Output) {
    az.color_management.outputs.retain(|(res, _)| res.is_alive());
    for (res, o) in &az.color_management.outputs {
        if o == output {
            res.image_description_changed();
        }
    }
    refresh_surface_feedbacks(az);
}

/// Checks every live `wp_color_management_surface_feedback_v1` and emits
/// `preferred_changed` / `preferred_changed2` if its preferred image description
/// identity changed (e.g., window moved from an SDR display to an HDR display,
/// or HDR / SDR brightness was toggled).
pub fn refresh_surface_feedbacks(az: &mut Aizome) {
    let mut bindings = std::mem::take(&mut az.color_management.feedbacks);
    bindings.retain(|b| b.resource.is_alive());
    for b in &mut bindings {
        let Ok(surface) = b.surface.upgrade() else { continue };
        let desc = preferred_description_for_surface(az, &surface);
        if desc.id != b.last_id {
            b.last_id = desc.id;
            emit_preferred_changed(&b.resource, desc.id);
        }
    }
    az.color_management.feedbacks = bindings;
}

impl GlobalDispatch<Manager, ()> for State {
    fn bind(
        _state: &mut State,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<Manager>,
        _data: &(),
        init: &mut DataInit<'_, State>,
    ) {
        let m = init.init(resource, ());
        let v = m.version();

        // Supported rendering intents.
        m.supported_intent(cm_manager::RenderIntent::Perceptual);
        m.supported_intent(cm_manager::RenderIntent::Relative);
        m.supported_intent(cm_manager::RenderIntent::Saturation);
        m.supported_intent(cm_manager::RenderIntent::Absolute);
        m.supported_intent(cm_manager::RenderIntent::RelativeBpc);
        if v >= 2 {
            m.supported_intent(cm_manager::RenderIntent::AbsoluteNoAdaptation);
        }

        // Supported features (note: icc_v2_v4 intentionally not advertised).
        m.supported_feature(cm_manager::Feature::Parametric);
        m.supported_feature(cm_manager::Feature::SetPrimaries);
        m.supported_feature(cm_manager::Feature::SetTfPower);
        m.supported_feature(cm_manager::Feature::SetLuminances);
        m.supported_feature(cm_manager::Feature::SetMasteringDisplayPrimaries);
        m.supported_feature(cm_manager::Feature::ExtendedTargetVolume);
        m.supported_feature(cm_manager::Feature::WindowsScrgb);
        if v >= 3 {
            m.supported_feature(cm_manager::Feature::WindowsBt2100);
        }

        // Supported named transfer functions.
        m.supported_tf_named(cm_manager::TransferFunction::Bt1886);
        m.supported_tf_named(cm_manager::TransferFunction::Gamma22);
        m.supported_tf_named(cm_manager::TransferFunction::Gamma28);
        m.supported_tf_named(cm_manager::TransferFunction::ExtLinear);
        if v == 1 {
            m.supported_tf_named(cm_manager::TransferFunction::Srgb);
            m.supported_tf_named(cm_manager::TransferFunction::ExtSrgb);
        } else {
            m.supported_tf_named(cm_manager::TransferFunction::CompoundPower24);
        }
        m.supported_tf_named(cm_manager::TransferFunction::St2084Pq);
        m.supported_tf_named(cm_manager::TransferFunction::Hlg);

        // Supported named primaries.
        for p in [
            cm_manager::Primaries::Srgb,
            cm_manager::Primaries::PalM,
            cm_manager::Primaries::Pal,
            cm_manager::Primaries::Ntsc,
            cm_manager::Primaries::GenericFilm,
            cm_manager::Primaries::Bt2020,
            cm_manager::Primaries::Cie1931Xyz,
            cm_manager::Primaries::DciP3,
            cm_manager::Primaries::DisplayP3,
            cm_manager::Primaries::AdobeRgb,
        ] {
            m.supported_primaries_named(p);
        }

        m.done();
    }
}

impl Dispatch<Manager, ()> for State {
    fn request(
        state: &mut State,
        _client: &Client,
        manager: &Manager,
        request: cm_manager::Request,
        _data: &(),
        _dh: &DisplayHandle,
        init: &mut DataInit<'_, State>,
    ) {
        match request {
            cm_manager::Request::Destroy => {}
            cm_manager::Request::GetOutput { id, output } => {
                let out = Output::from_resource(&output);
                let res = init.init(id, CmOutputData { output: out.clone() });
                if let Some(o) = out {
                    state.az.color_management.outputs.push((res, o));
                }
            }
            cm_manager::Request::GetSurface { id, surface } => {
                let already = with_states(&surface, |s| {
                    let m = s.data_map.get_or_insert_threadsafe(SurfaceCmMarker::default);
                    let mut taken = m.0.lock().unwrap();
                    if *taken {
                        true
                    } else {
                        *taken = true;
                        false
                    }
                });
                if already {
                    manager.post_error(
                        cm_manager::Error::SurfaceExists,
                        "wp_color_management_surface_v1 already exists for this surface",
                    );
                    init.init(id, CmSurfaceData { surface: surface.downgrade() });
                    return;
                }
                init.init(id, CmSurfaceData { surface: surface.downgrade() });
            }
            cm_manager::Request::GetSurfaceFeedback { id, surface } => {
                let initial_id = preferred_description_for_surface(&state.az, &surface).id;
                let res = init.init(id, FeedbackData { surface: surface.downgrade() });
                state.az.color_management.feedbacks.push(FeedbackBinding {
                    resource: res,
                    surface: surface.downgrade(),
                    last_id: initial_id,
                });
            }
            cm_manager::Request::CreateIccCreator { obj } => {
                manager.post_error(cm_manager::Error::UnsupportedFeature, "icc_v2_v4 feature is not supported");
                init.init(obj, ());
            }
            cm_manager::Request::CreateParametricCreator { obj } => {
                init.init(obj, ParamsCreatorData { builder: Mutex::new(ParamsBuilder::default()) });
            }
            cm_manager::Request::CreateWindowsScrgb { image_description } => {
                let desc = ImageDescription::windows_scrgb();
                let id = desc.id;
                let res = init
                    .init(image_description, ImgDescData { state: ImgDescState::Ready { desc, info_allowed: false } });
                emit_ready(&res, id);
            }
            cm_manager::Request::CreateWindowsBt2100 { image_description } => {
                let desc = ImageDescription::windows_bt2100();
                let id = desc.id;
                let res = init
                    .init(image_description, ImgDescData { state: ImgDescState::Ready { desc, info_allowed: false } });
                emit_ready(&res, id);
            }
            cm_manager::Request::GetImageDescription { image_description, reference } => {
                let st = reference.data::<DescRefData>().map(|d| d.state.clone()).unwrap_or(ImgDescState::Failed);
                let res = init.init(image_description, ImgDescData { state: st.clone() });
                match st {
                    ImgDescState::Ready { desc, .. } => emit_ready(&res, desc.id),
                    ImgDescState::Failed => {
                        res.failed(img_desc::Cause::NoOutput, "referenced image description unavailable".to_string())
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<IccCreator, ()> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        _resource: &IccCreator,
        _request: icc_creator::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _init: &mut DataInit<'_, State>,
    ) {
    }
}

impl Dispatch<CmOutput, CmOutputData> for State {
    fn request(
        state: &mut State,
        _client: &Client,
        resource: &CmOutput,
        request: cm_output::Request,
        data: &CmOutputData,
        _dh: &DisplayHandle,
        init: &mut DataInit<'_, State>,
    ) {
        match request {
            cm_output::Request::Destroy => {
                state.az.color_management.outputs.retain(|(r, _)| r != resource);
            }
            cm_output::Request::GetImageDescription { image_description } => {
                let alive_output = data.output.as_ref().filter(|o| state.az.outputs.contains(o));
                match alive_output {
                    Some(o) => {
                        let desc = OutputColorData::get(o).image_description();
                        let id = desc.id;
                        let res = init.init(
                            image_description,
                            ImgDescData { state: ImgDescState::Ready { desc, info_allowed: true } },
                        );
                        emit_ready(&res, id);
                    }
                    None => {
                        let res = init.init(image_description, ImgDescData { state: ImgDescState::Failed });
                        res.failed(img_desc::Cause::NoOutput, "output no longer exists".to_string());
                    }
                }
            }
            _ => {}
        }
    }

    fn destroyed(
        state: &mut State,
        _client: smithay::reexports::wayland_server::backend::ClientId,
        resource: &CmOutput,
        _data: &CmOutputData,
    ) {
        state.az.color_management.outputs.retain(|(r, _)| r != resource);
    }
}

impl Dispatch<CmSurface, CmSurfaceData> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        resource: &CmSurface,
        request: cm_surface::Request,
        data: &CmSurfaceData,
        _dh: &DisplayHandle,
        _init: &mut DataInit<'_, State>,
    ) {
        match request {
            cm_surface::Request::Destroy => {
                clear_surface_cm(&data.surface);
            }
            cm_surface::Request::SetImageDescription { image_description, render_intent } => {
                let Ok(surface) = data.surface.upgrade() else {
                    resource.post_error(cm_surface::Error::Inert, "wl_surface has been destroyed");
                    return;
                };
                let intent = match render_intent {
                    WEnum::Value(cm_manager::RenderIntent::Perceptual) => RenderingIntent::Perceptual,
                    WEnum::Value(cm_manager::RenderIntent::Relative) => RenderingIntent::Relative,
                    WEnum::Value(cm_manager::RenderIntent::Saturation) => RenderingIntent::Saturation,
                    WEnum::Value(cm_manager::RenderIntent::Absolute) => RenderingIntent::Absolute,
                    WEnum::Value(cm_manager::RenderIntent::RelativeBpc) => RenderingIntent::RelativeBpc,
                    WEnum::Value(cm_manager::RenderIntent::AbsoluteNoAdaptation) if resource.version() >= 2 => {
                        RenderingIntent::AbsoluteNoAdaptation
                    }
                    _ => {
                        resource.post_error(cm_surface::Error::RenderIntent, "unsupported render intent");
                        return;
                    }
                };
                let desc = match image_description.data::<ImgDescData>() {
                    Some(ImgDescData { state: ImgDescState::Ready { desc, .. } }) => desc.clone(),
                    _ => {
                        resource.post_error(cm_surface::Error::ImageDescription, "image description is not ready");
                        return;
                    }
                };
                with_states(&surface, |states| {
                    let mut cached = states.cached_state.get::<SurfaceColorCached>();
                    let pending = cached.pending();
                    pending.description = Some(desc);
                    pending.intent = intent;
                });
            }
            cm_surface::Request::UnsetImageDescription => {
                let Ok(surface) = data.surface.upgrade() else {
                    resource.post_error(cm_surface::Error::Inert, "wl_surface has been destroyed");
                    return;
                };
                with_states(&surface, |states| {
                    let mut cached = states.cached_state.get::<SurfaceColorCached>();
                    let pending = cached.pending();
                    pending.description = None;
                    pending.intent = RenderingIntent::Perceptual;
                });
            }
            _ => {}
        }
    }

    fn destroyed(
        _state: &mut State,
        _client: smithay::reexports::wayland_server::backend::ClientId,
        _resource: &CmSurface,
        data: &CmSurfaceData,
    ) {
        clear_surface_cm(&data.surface);
    }
}

fn clear_surface_cm(surface: &Weak<WlSurface>) {
    if let Ok(wl) = surface.upgrade() {
        with_states(&wl, |states| {
            if let Some(m) = states.data_map.get::<SurfaceCmMarker>() {
                *m.0.lock().unwrap() = false;
            }
            let mut cached = states.cached_state.get::<SurfaceColorCached>();
            let pending = cached.pending();
            pending.description = None;
            pending.intent = RenderingIntent::Perceptual;
        });
    }
}

impl Dispatch<SurfaceFeedback, FeedbackData> for State {
    fn request(
        state: &mut State,
        _client: &Client,
        resource: &SurfaceFeedback,
        request: cm_feedback::Request,
        data: &FeedbackData,
        _dh: &DisplayHandle,
        init: &mut DataInit<'_, State>,
    ) {
        match request {
            cm_feedback::Request::Destroy => {
                state.az.color_management.feedbacks.retain(|b| &b.resource != resource);
            }
            cm_feedback::Request::GetPreferred { image_description }
            | cm_feedback::Request::GetPreferredParametric { image_description } => {
                let Ok(surface) = data.surface.upgrade() else {
                    resource.post_error(cm_feedback::Error::Inert, "wl_surface has been destroyed");
                    init.init(image_description, ImgDescData { state: ImgDescState::Failed });
                    return;
                };
                let desc = preferred_description_for_surface(&state.az, &surface);
                let id = desc.id;
                let res = init
                    .init(image_description, ImgDescData { state: ImgDescState::Ready { desc, info_allowed: true } });
                emit_ready(&res, id);
            }
            _ => {}
        }
    }

    fn destroyed(
        state: &mut State,
        _client: smithay::reexports::wayland_server::backend::ClientId,
        resource: &SurfaceFeedback,
        _data: &FeedbackData,
    ) {
        state.az.color_management.feedbacks.retain(|b| &b.resource != resource);
    }
}

impl Dispatch<ParamsCreator, ParamsCreatorData> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        resource: &ParamsCreator,
        request: params_creator::Request,
        data: &ParamsCreatorData,
        _dh: &DisplayHandle,
        init: &mut DataInit<'_, State>,
    ) {
        let mut b = data.builder.lock().unwrap();
        match request {
            params_creator::Request::SetTfNamed { tf } => {
                if b.tf.is_some() {
                    resource.post_error(params_creator::Error::AlreadySet, "transfer function already set");
                    return;
                }
                let parsed = match tf {
                    WEnum::Value(cm_manager::TransferFunction::Bt1886) => TransferFunction::Bt1886,
                    WEnum::Value(cm_manager::TransferFunction::Gamma22) => TransferFunction::Gamma22,
                    WEnum::Value(cm_manager::TransferFunction::Gamma28) => TransferFunction::Gamma28,
                    WEnum::Value(cm_manager::TransferFunction::ExtLinear) => TransferFunction::ExtLinear,
                    WEnum::Value(cm_manager::TransferFunction::Srgb)
                    | WEnum::Value(cm_manager::TransferFunction::CompoundPower24) => TransferFunction::CompoundPower24,
                    WEnum::Value(cm_manager::TransferFunction::ExtSrgb) => TransferFunction::ExtSrgb,
                    WEnum::Value(cm_manager::TransferFunction::St2084Pq) => TransferFunction::St2084Pq,
                    WEnum::Value(cm_manager::TransferFunction::Hlg) => TransferFunction::Hlg,
                    _ => {
                        resource.post_error(params_creator::Error::InvalidTf, "unsupported named transfer function");
                        return;
                    }
                };
                b.tf = Some(parsed);
            }
            params_creator::Request::SetTfPower { eexp } => {
                if b.tf.is_some() {
                    resource.post_error(params_creator::Error::AlreadySet, "transfer function already set");
                    return;
                }
                if !(10_000..=100_000).contains(&eexp) {
                    resource.post_error(params_creator::Error::InvalidTf, "tf power exponent must be in [1.0, 10.0]");
                    return;
                }
                b.tf = Some(TransferFunction::Power(eexp as f32 / 10_000.0));
            }
            params_creator::Request::SetPrimariesNamed { primaries } => {
                if b.primaries.is_some() {
                    resource.post_error(params_creator::Error::AlreadySet, "primaries already set");
                    return;
                }
                let named = match primaries {
                    WEnum::Value(cm_manager::Primaries::Srgb) => NamedPrimaries::Srgb,
                    WEnum::Value(cm_manager::Primaries::PalM) => NamedPrimaries::PalM,
                    WEnum::Value(cm_manager::Primaries::Pal) => NamedPrimaries::Pal,
                    WEnum::Value(cm_manager::Primaries::Ntsc) => NamedPrimaries::Ntsc,
                    WEnum::Value(cm_manager::Primaries::GenericFilm) => NamedPrimaries::GenericFilm,
                    WEnum::Value(cm_manager::Primaries::Bt2020) => NamedPrimaries::Bt2020,
                    WEnum::Value(cm_manager::Primaries::Cie1931Xyz) => NamedPrimaries::Cie1931Xyz,
                    WEnum::Value(cm_manager::Primaries::DciP3) => NamedPrimaries::DciP3,
                    WEnum::Value(cm_manager::Primaries::DisplayP3) => NamedPrimaries::DisplayP3,
                    WEnum::Value(cm_manager::Primaries::AdobeRgb) => NamedPrimaries::AdobeRgb,
                    _ => {
                        resource
                            .post_error(params_creator::Error::InvalidPrimariesNamed, "unsupported named primaries");
                        return;
                    }
                };
                b.primaries = Some(named.primaries());
                b.primaries_named = Some(named);
            }
            params_creator::Request::SetPrimaries { r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y } => {
                if b.primaries.is_some() {
                    resource.post_error(params_creator::Error::AlreadySet, "primaries already set");
                    return;
                }
                b.primaries = Some(ColorPrimaries::from_proto(r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y));
            }
            params_creator::Request::SetLuminances { min_lum, max_lum, reference_lum } => {
                if b.luminances.is_some() {
                    resource.post_error(params_creator::Error::AlreadySet, "luminances already set");
                    return;
                }
                let min_nits = min_lum as f64 / 10_000.0;
                let max_nits = max_lum as f64;
                let ref_nits = reference_lum as f64;
                if max_lum == 0 || reference_lum == 0 || min_nits >= max_nits || ref_nits > max_nits {
                    resource.post_error(params_creator::Error::InvalidLuminance, "invalid primary luminances");
                    return;
                }
                b.luminances = Some(Luminances {
                    min_lum: min_nits as f32,
                    max_lum: max_nits as f32,
                    reference_lum: ref_nits as f32,
                });
            }
            params_creator::Request::SetMasteringDisplayPrimaries { r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y } => {
                if b.mastering_primaries.is_some() {
                    resource.post_error(params_creator::Error::AlreadySet, "mastering primaries already set");
                    return;
                }
                b.mastering_primaries = Some(ColorPrimaries::from_proto(r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y));
            }
            params_creator::Request::SetMasteringLuminance { min_lum, max_lum } => {
                if b.mastering_luminance.is_some() {
                    resource.post_error(params_creator::Error::AlreadySet, "mastering luminance already set");
                    return;
                }
                if !(min_lum == 0 && max_lum == 0) {
                    let min_nits = min_lum as f64 / 10_000.0;
                    if max_lum == 0 || min_nits >= max_lum as f64 {
                        resource.post_error(params_creator::Error::InvalidLuminance, "invalid mastering luminance");
                        return;
                    }
                    b.mastering_luminance = Some((min_nits as f32, max_lum as f32));
                } else {
                    b.mastering_luminance = Some((0.0, 0.0));
                }
            }
            params_creator::Request::SetMaxCll { max_cll } => {
                if b.max_cll.is_some() {
                    resource.post_error(params_creator::Error::AlreadySet, "max_cll already set");
                    return;
                }
                b.max_cll = Some(max_cll as f32);
            }
            params_creator::Request::SetMaxFall { max_fall } => {
                if b.max_fall.is_some() {
                    resource.post_error(params_creator::Error::AlreadySet, "max_fall already set");
                    return;
                }
                b.max_fall = Some(max_fall as f32);
            }
            params_creator::Request::Create { image_description } => {
                let (Some(tf), Some(primaries)) = (b.tf, b.primaries) else {
                    resource.post_error(
                        params_creator::Error::IncompleteSet,
                        "transfer function and primaries must both be set before create",
                    );
                    init.init(image_description, ImgDescData { state: ImgDescState::Failed });
                    return;
                };
                if !primaries.is_valid() || b.mastering_primaries.is_some_and(|mp| !mp.is_valid()) {
                    let res = init.init(image_description, ImgDescData { state: ImgDescState::Failed });
                    res.failed(img_desc::Cause::Unsupported, "invalid or degenerate primaries".to_string());
                    return;
                }
                let luminances = b.luminances.unwrap_or_else(|| tf.default_luminances());
                let (t_min, t_max) = match b.mastering_luminance {
                    Some((mi, ma)) if ma > 0.0 => (Some(mi), Some(ma)),
                    _ => (None, None),
                };
                let max_cll = b.max_cll.filter(|v| *v > 0.0);
                let max_fall = b.max_fall.filter(|v| *v > 0.0);
                // Per protocol: max_fall > max_cll is invalid when both are non-zero.
                if let (Some(cll), Some(fall)) = (max_cll, max_fall)
                    && fall > cll
                {
                    let res = init.init(image_description, ImgDescData { state: ImgDescState::Failed });
                    res.failed(img_desc::Cause::Unsupported, "max_fall exceeds max_cll".to_string());
                    return;
                }
                let id = next_image_desc_id();
                let desc = ImageDescription {
                    id,
                    primaries,
                    primaries_named: b.primaries_named,
                    tf,
                    luminances,
                    target: TargetVolume {
                        primaries: b.mastering_primaries,
                        min_lum: t_min,
                        max_lum: t_max,
                        max_cll,
                        max_fall,
                    },
                };
                let res = init
                    .init(image_description, ImgDescData { state: ImgDescState::Ready { desc, info_allowed: false } });
                emit_ready(&res, id);
            }
            _ => {}
        }
    }
}

impl Dispatch<ImgDesc, ImgDescData> for State {
    fn request(
        state: &mut State,
        _client: &Client,
        resource: &ImgDesc,
        request: img_desc::Request,
        data: &ImgDescData,
        _dh: &DisplayHandle,
        init: &mut DataInit<'_, State>,
    ) {
        match request {
            img_desc::Request::Destroy => {}
            img_desc::Request::GetInformation { information } => {
                let info = init.init(information, ());
                let ImgDescState::Ready { desc, info_allowed } = &data.state else {
                    resource.post_error(img_desc::Error::NotReady, "image description is not ready");
                    return;
                };
                if !info_allowed {
                    resource.post_error(
                        img_desc::Error::NoInformation,
                        "get_information is only allowed on compositor-created image descriptions",
                    );
                    return;
                }
                send_description_info(&info, desc);
                // `wp_image_description_info_v1::done` is a destructor event.
                // wayland-backend's pure-Rust server removes the object from
                // the client map on destructor events, and only installs
                // `DataInit`'s user data after this request callback returns;
                // calling `done()` synchronously here panics in common_poll.
                // Defer `done()` to the idle phase of the same event loop turn
                // (before `on_loop_iteration` flushes client sockets).
                state.az.lh.insert_idle(move |_| {
                    if info.is_alive() {
                        info.done();
                    }
                });
            }
            _ => {}
        }
    }
}

impl Dispatch<DescInfo, ()> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        _resource: &DescInfo,
        _request: desc_info::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _init: &mut DataInit<'_, State>,
    ) {
    }
}

impl Dispatch<DescRef, DescRefData> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        _resource: &DescRef,
        _request: desc_ref::Request,
        _data: &DescRefData,
        _dh: &DisplayHandle,
        _init: &mut DataInit<'_, State>,
    ) {
    }
}

fn send_description_info(info: &DescInfo, desc: &ImageDescription) {
    let (rx, ry, gx, gy, bx, by, wx, wy) = desc.primaries.to_proto();
    info.primaries(rx, ry, gx, gy, bx, by, wx, wy);

    if let Some(named) = desc.primaries_named {
        let p = match named {
            NamedPrimaries::Srgb => cm_manager::Primaries::Srgb,
            NamedPrimaries::PalM => cm_manager::Primaries::PalM,
            NamedPrimaries::Pal => cm_manager::Primaries::Pal,
            NamedPrimaries::Ntsc => cm_manager::Primaries::Ntsc,
            NamedPrimaries::GenericFilm => cm_manager::Primaries::GenericFilm,
            NamedPrimaries::Bt2020 => cm_manager::Primaries::Bt2020,
            NamedPrimaries::Cie1931Xyz => cm_manager::Primaries::Cie1931Xyz,
            NamedPrimaries::DciP3 => cm_manager::Primaries::DciP3,
            NamedPrimaries::DisplayP3 => cm_manager::Primaries::DisplayP3,
            NamedPrimaries::AdobeRgb => cm_manager::Primaries::AdobeRgb,
        };
        info.primaries_named(p);
    }

    match desc.tf {
        TransferFunction::Power(e) => {
            info.tf_power((e as f64 * 10_000.0).round().clamp(10_000.0, 100_000.0) as u32);
        }
        tf => {
            let named = match tf {
                TransferFunction::Bt1886 => cm_manager::TransferFunction::Bt1886,
                TransferFunction::Gamma22 => cm_manager::TransferFunction::Gamma22,
                TransferFunction::Gamma28 => cm_manager::TransferFunction::Gamma28,
                TransferFunction::ExtLinear => cm_manager::TransferFunction::ExtLinear,
                TransferFunction::CompoundPower24 => {
                    if info.version() >= 2 {
                        cm_manager::TransferFunction::CompoundPower24
                    } else {
                        cm_manager::TransferFunction::Srgb
                    }
                }
                TransferFunction::ExtSrgb => cm_manager::TransferFunction::ExtSrgb,
                TransferFunction::St2084Pq => cm_manager::TransferFunction::St2084Pq,
                TransferFunction::Hlg => cm_manager::TransferFunction::Hlg,
                TransferFunction::Power(_) => unreachable!(),
            };
            info.tf_named(named);
        }
    }

    let min_u = (desc.luminances.min_lum.max(0.0) as f64 * 10_000.0).round() as u32;
    let max_u = desc.luminances.max_lum.max(1.0).round() as u32;
    let ref_u = desc.luminances.reference_lum.max(1.0).round() as u32;
    info.luminances(min_u, max_u, ref_u);

    let target_primaries = desc.target.primaries.unwrap_or(desc.primaries);
    let (rx, ry, gx, gy, bx, by, wx, wy) = target_primaries.to_proto();
    info.target_primaries(rx, ry, gx, gy, bx, by, wx, wy);

    let t_min = desc.target.min_lum.unwrap_or(desc.luminances.min_lum);
    let t_max = desc.target.max_lum.unwrap_or(desc.luminances.max_lum);
    info.target_luminance((t_min.max(0.0) as f64 * 10_000.0).round() as u32, t_max.max(1.0).round() as u32);

    if let Some(cll) = desc.target.max_cll {
        info.target_max_cll(cll.max(1.0).round() as u32);
    }
    if let Some(fall) = desc.target.max_fall {
        info.target_max_fall(fall.max(1.0).round() as u32);
    }
}

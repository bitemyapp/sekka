//! GLES colour-conversion and HDR PQ presentation pipeline.
//!
//! Architecture:
//! - [`COLOR_TRANSFORM_FRAG`]: custom smithay texture fragment shader supporting
//!   `NO_ALPHA`, `EXTERNAL` (`samplerExternalOES`), and `DEBUG_FLAGS`. Converts
//!   any Wayland surface (sRGB, Gamma22/28, BT.1886, Power, ExtSrgb, ExtLinear
//!   scRGB, ST.2084 PQ, HLG; straight / premultiplied electrical / optical alpha;
//!   arbitrary CIE xy primaries with Bradford adaptation; ITU-R BT.2390 tone
//!   mapping) into either:
//!   - Pass 1's `GL_RGBA16F` linear BT.2020 framebuffer in cd/m² nits, OR
//!   - an SDR sRGB `[0, 1]` framebuffer (for HDR/wide-gamut windows on SDR
//!     outputs, screenshots, and screencopy).
//! - [`HDR_PRESENT_FRAG`]: Pass 2 shader that samples Pass 1's `GL_RGBA16F`
//!   texture, applies the linear BT.2020 Night Light matrix, clamps to the
//!   display's gamut and peak luminance, encodes SMPTE ST 2084 PQ, and applies
//!   10-bit triangular-PDF dithering to eliminate near-black banding.
//! - [`ColorRenderer`]: trait implemented for `GlesRenderer`, `MultiRenderer`
//!   (udev), and `PixmanRenderer` (graceful no-op fallback).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::surface::{WaylandSurfaceRenderElement, WaylandSurfaceTexture};
use smithay::backend::renderer::element::utils::{CropRenderElement, RelocateRenderElement, RescaleRenderElement};
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture, Uniform, UniformName, UniformType, UniformValue,
};
use smithay::backend::renderer::pixman::PixmanRenderer;
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::backend::renderer::{Bind, Color32F, Frame, ImportAll, Offscreen, Renderer};
use smithay::utils::{Buffer as BufferCoords, Physical, Rectangle, Scale, Size, Transform};
use tracing::warn;

use crate::blur::GbmGles;

use super::math::{
    TargetSpace, convert_solid_color, hlg_system_gamma, luminance_params, mat3_to_col_major_f32,
    night_light_bt2020_matrix, primaries_matrix,
};
use super::{
    AlphaMode, ColorPrimaries, ColorRepresentation, ImageDescription, RenderingIntent, TransferFunction, YcbcrRange,
};

/// Transfer function enum codes passed to `u_src_tf` in `COLOR_TRANSFORM_FRAG`.
const TF_SRGB: i32 = 0;
const TF_GAMMA22: i32 = 1;
const TF_GAMMA28: i32 = 2;
const TF_BT1886: i32 = 3;
const TF_EXT_LINEAR: i32 = 4;
const TF_ST2084_PQ: i32 = 5;
const TF_HLG: i32 = 6;
const TF_POWER: i32 = 7;
const TF_EXT_SRGB: i32 = 8;

/// Alpha mode enum codes passed to `u_alpha_mode`.
const ALPHA_PREMULT_ELECTRICAL: i32 = 0;
const ALPHA_PREMULT_OPTICAL: i32 = 1;
const ALPHA_STRAIGHT: i32 = 2;

/// Input colour conversion fragment shader (GLSL ES 1.00, smithay custom texture shader).
const COLOR_TRANSFORM_FRAG: &str = r#"#version 100

//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif

#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

uniform float alpha;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

uniform int u_src_tf;
uniform float u_src_tf_exp;
uniform int u_alpha_mode;
uniform int u_limited_range;
uniform mat3 u_mat;
uniform float u_lum_scale;
// (src_peak_nits, dst_peak_nits, tone_map_enable, dst_is_sdr_srgb)
uniform vec4 u_tone_map;

const float PQ_M1 = 0.1593017578125;
const float PQ_M2 = 78.84375;
const float PQ_C1 = 0.8359375;
const float PQ_C2 = 18.8515625;
const float PQ_C3 = 18.6875;

const float HLG_A = 0.17883277;
const float HLG_B = 0.28466892;
const float HLG_C = 0.55991073;

float srgb_eotf_1(float x) {
    float v = max(x, 0.0);
    return (v <= 0.04045) ? (v / 12.92) : pow((v + 0.055) / 1.055, 2.4);
}

float ext_srgb_eotf_1(float x) {
    float a = abs(x);
    float lin = (a <= 0.04045) ? (a / 12.92) : pow((a + 0.055) / 1.055, 2.4);
    return (x < 0.0) ? -lin : lin;
}

float srgb_oetf_1(float x) {
    float v = clamp(x, 0.0, 1.0);
    return (v <= 0.0031308) ? (v * 12.92) : (1.055 * pow(v, 1.0 / 2.4) - 0.055);
}

float pq_eotf_1(float x) {
    float v = clamp(x, 0.0, 1.0);
    if (v <= 0.0) {
        return 0.0;
    }
    float p = pow(v, 1.0 / PQ_M2);
    float num = max(p - PQ_C1, 0.0);
    float den = max(PQ_C2 - PQ_C3 * p, 1e-6);
    return pow(num / den, 1.0 / PQ_M1);
}

float pq_oetf_1(float y) {
    float v = clamp(y, 0.0, 1.0);
    if (v <= 0.0) {
        return 0.0;
    }
    float ym = pow(v, PQ_M1);
    return pow((PQ_C1 + PQ_C2 * ym) / (1.0 + PQ_C3 * ym), PQ_M2);
}

float hlg_inv_oetf_1(float x) {
    float v = clamp(x, 0.0, 1.0);
    return (v <= 0.5) ? (v * v / 3.0) : ((exp((v - HLG_C) / HLG_A) + HLG_B) / 12.0);
}

vec3 eval_eotf(vec3 c) {
    if (u_src_tf == 0) {
        return vec3(srgb_eotf_1(c.r), srgb_eotf_1(c.g), srgb_eotf_1(c.b));
    } else if (u_src_tf == 1) {
        return pow(max(c, vec3(0.0)), vec3(2.2));
    } else if (u_src_tf == 2) {
        return pow(max(c, vec3(0.0)), vec3(2.8));
    } else if (u_src_tf == 3) {
        return pow(max(c, vec3(0.0)), vec3(2.4));
    } else if (u_src_tf == 4) {
        return c;
    } else if (u_src_tf == 5) {
        return vec3(pq_eotf_1(c.r), pq_eotf_1(c.g), pq_eotf_1(c.b));
    } else if (u_src_tf == 6) {
        vec3 s = vec3(hlg_inv_oetf_1(c.r), hlg_inv_oetf_1(c.g), hlg_inv_oetf_1(c.b));
        float y = max(dot(s, vec3(0.2627, 0.6780, 0.0593)), 0.0);
        float k = (y > 1e-6) ? pow(y, u_src_tf_exp - 1.0) : 0.0;
        return s * k;
    } else if (u_src_tf == 7) {
        return pow(max(c, vec3(0.0)), vec3(u_src_tf_exp));
    } else {
        return vec3(ext_srgb_eotf_1(c.r), ext_srgb_eotf_1(c.g), ext_srgb_eotf_1(c.b));
    }
}

vec3 bt2390_tonemap(vec3 rgb, float src_peak, float dst_peak, bool dst_sdr) {
    vec3 w = dst_sdr ? vec3(0.2126, 0.7152, 0.0722) : vec3(0.2627, 0.6780, 0.0593);
    float y = max(dot(rgb, w), 0.0);
    if (y <= 1e-6) {
        return vec3(0.0);
    }
    float src_pq = max(pq_oetf_1(src_peak / 10000.0), 1e-6);
    float dst_pq = pq_oetf_1(dst_peak / 10000.0);
    float e1 = pq_oetf_1(y / 10000.0) / src_pq;
    float max_lum = clamp(dst_pq / src_pq, 0.0, 1.0);
    float ks = clamp(1.5 * max_lum - 0.5, 0.0, max_lum);
    float e2 = e1;
    if (e1 > ks) {
        if (e1 >= 1.0 || (1.0 - ks) < 1e-5) {
            e2 = max_lum;
        } else {
            float t = (e1 - ks) / (1.0 - ks);
            float t2 = t * t;
            float t3 = t2 * t;
            float p = (2.0 * t3 - 3.0 * t2 + 1.0) * ks
                    + (t3 - 2.0 * t2 + t) * (1.0 - ks)
                    + (-2.0 * t3 + 3.0 * t2) * max_lum;
            e2 = min(p, max_lum);
        }
    }
    float y_mapped = pq_eotf_1(e2 * src_pq) * 10000.0;
    return clamp(rgb * (y_mapped / y), vec3(0.0), vec3(dst_peak));
}

void main() {
    vec4 raw = texture2D(tex, v_coords);
#if defined(NO_ALPHA)
    float src_a = 1.0;
#else
    float src_a = clamp(raw.a, 0.0, 1.0);
#endif
    vec3 rgb = raw.rgb;

    if (u_alpha_mode == 0) {
        if (src_a > 1e-5) {
            rgb = rgb / src_a;
        } else {
            rgb = vec3(0.0);
        }
    }

    if (u_limited_range != 0) {
        rgb = (rgb - vec3(16.0 / 255.0)) * (255.0 / 219.0);
    }

    vec3 lin = eval_eotf(rgb);

    if (u_alpha_mode == 1) {
        if (src_a > 1e-5) {
            lin = lin / src_a;
        } else {
            lin = vec3(0.0);
        }
    }

    vec3 nits = (u_mat * lin) * u_lum_scale;

    bool dst_sdr = u_tone_map.w > 0.5;
    if (u_tone_map.z > 0.5) {
        nits = bt2390_tonemap(nits, u_tone_map.x, u_tone_map.y, dst_sdr);
    }

    nits = max(nits, vec3(0.0));
    float out_a = src_a * alpha;

    vec4 out_color;
    if (dst_sdr) {
        vec3 norm = clamp(nits / max(u_tone_map.y, 1.0), vec3(0.0), vec3(1.0));
        vec3 enc = vec3(srgb_oetf_1(norm.r), srgb_oetf_1(norm.g), srgb_oetf_1(norm.b));
        out_color = vec4(enc * out_a, out_a);
    } else {
        out_color = vec4(nits * out_a, out_a);
    }

#if defined(DEBUG_FLAGS)
    if (tint == 1.0) {
        float scale = dst_sdr ? 1.0 : 203.0;
        out_color = vec4(0.0, 0.2 * scale, 0.0, 0.2) + out_color * 0.8;
    }
#endif

    gl_FragColor = out_color;
}
"#;

/// Pass 2 HDR PQ encode + linear Night Light + 10-bit triangular-PDF dithering fragment shader.
const HDR_PRESENT_FRAG: &str = r#"#version 100

//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif

#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

uniform float alpha;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

uniform mat3 u_night_mat;
uniform float u_max_lum;
uniform float u_dither_scale;

const float PQ_M1 = 0.1593017578125;
const float PQ_M2 = 78.84375;
const float PQ_C1 = 0.8359375;
const float PQ_C2 = 18.8515625;
const float PQ_C3 = 18.6875;

float pq_oetf_1(float y) {
    float v = clamp(y, 0.0, 1.0);
    if (v <= 0.0) {
        return 0.0;
    }
    float ym = pow(v, PQ_M1);
    return pow((PQ_C1 + PQ_C2 * ym) / (1.0 + PQ_C3 * ym), PQ_M2);
}

// Interleaved gradient noise (Jorge Jimenez, 2014), uniform in [0, 1).
float ign(vec2 p) {
    return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715))));
}

void main() {
    vec3 lin = max(texture2D(tex, v_coords).rgb, vec3(0.0));
    lin = u_night_mat * lin;
    lin = clamp(lin, vec3(0.0), vec3(u_max_lum));
    vec3 y = lin / 10000.0;
    vec3 pq = vec3(pq_oetf_1(y.r), pq_oetf_1(y.g), pq_oetf_1(y.b));

    if (u_dither_scale > 0.0) {
        // Triangular-PDF dither in [-u_dither_scale, +u_dither_scale]
        float n1 = ign(gl_FragCoord.xy);
        float n2 = ign(gl_FragCoord.xy + vec2(17.0, 31.0));
        pq = clamp(pq + vec3((n1 - n2) * u_dither_scale), vec3(0.0), vec3(1.0));
    }

    vec4 out_color = vec4(pq, 1.0) * alpha;
#if defined(DEBUG_FLAGS)
    if (tint == 1.0) {
        out_color = vec4(0.0, 0.2, 0.0, 0.2) + out_color * 0.8;
    }
#endif
    gl_FragColor = out_color;
}
"#;

/// Compiled custom texture shaders stored per EGL context.
#[derive(Clone)]
pub struct ColorShaders {
    pub transform: GlesTexProgram,
    pub hdr_present: GlesTexProgram,
}

struct ShaderCache(Mutex<Option<Result<ColorShaders, String>>>);

impl ColorShaders {
    fn compile(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        let transform = renderer.compile_custom_texture_shader(
            COLOR_TRANSFORM_FRAG,
            &[
                UniformName::new("u_src_tf", UniformType::_1i),
                UniformName::new("u_src_tf_exp", UniformType::_1f),
                UniformName::new("u_alpha_mode", UniformType::_1i),
                UniformName::new("u_limited_range", UniformType::_1i),
                UniformName::new("u_mat", UniformType::Matrix3x3),
                UniformName::new("u_lum_scale", UniformType::_1f),
                UniformName::new("u_tone_map", UniformType::_4f),
            ],
        )?;
        let hdr_present = renderer.compile_custom_texture_shader(
            HDR_PRESENT_FRAG,
            &[
                UniformName::new("u_night_mat", UniformType::Matrix3x3),
                UniformName::new("u_max_lum", UniformType::_1f),
                UniformName::new("u_dither_scale", UniformType::_1f),
            ],
        )?;
        Ok(Self { transform, hdr_present })
    }

    /// Ensures the shaders are compiled and cached on `renderer`'s EGL context.
    pub fn ensure(renderer: &mut GlesRenderer) -> Option<Self> {
        let holder = renderer
            .egl_context()
            .user_data()
            .get_or_insert_threadsafe(|| Arc::new(ShaderCache(Mutex::new(None))))
            .clone();
        let mut guard = holder.0.lock().unwrap();
        if let Some(res) = guard.as_ref() {
            return res.as_ref().ok().cloned();
        }
        let compiled = Self::compile(renderer).map_err(|e| format!("{e:?}"));
        if let Err(ref e) = compiled {
            warn!("compiling HDR colour shaders failed: {e}");
        }
        let out = compiled.as_ref().ok().cloned();
        *guard = Some(compiled);
        out
    }

    /// Fetches cached shaders from a `GlesFrame`'s EGL context (must have been
    /// prepared via [`ColorShaders::ensure`]).
    fn get_from_frame(frame: &GlesFrame<'_, '_>) -> Option<Self> {
        let holder = frame.egl_context().user_data().get::<Arc<ShaderCache>>()?;
        holder.0.lock().unwrap().as_ref()?.as_ref().ok().cloned()
    }
}

/// Probes whether `renderer` can allocate and bind an `RGBA16F` offscreen
/// framebuffer and compile the HDR shaders (checked once per GPU/renderer).
pub fn probe_gles_hdr_support(renderer: &mut GlesRenderer) -> bool {
    if ColorShaders::ensure(renderer).is_none() {
        return false;
    }
    let size = Size::<i32, BufferCoords>::from((16, 16));
    let Ok(mut tex) = Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr16161616f, size) else {
        return false;
    };
    renderer.bind(&mut tex).is_ok()
}

/// Precomputed uniforms for one colour-managed texture draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorTransformParams {
    pub src_tf: i32,
    pub src_tf_exp: f32,
    pub alpha_mode: i32,
    pub limited_range: i32,
    pub matrix_col_major: [f32; 9],
    pub lum_scale: f32,
    pub tone_map: [f32; 4],
    /// Monotonic signature hash mixed into `CommitCounter` via element identity/version
    /// when colour state or `sdr_brightness` changes.
    pub src_desc: ImageDescription,
    pub intent: RenderingIntent,
    pub repr: ColorRepresentation,
    pub target: TargetSpace,
}

impl ColorTransformParams {
    pub fn build(
        src: &ImageDescription,
        intent: RenderingIntent,
        repr: ColorRepresentation,
        target: TargetSpace,
    ) -> Self {
        let (lum_scale, src_peak, dst_peak, tone_map_en) = luminance_params(src, target);
        let (src_tf, src_tf_exp) = match src.tf {
            TransferFunction::CompoundPower24 => (TF_SRGB, 2.4),
            TransferFunction::Gamma22 => (TF_GAMMA22, 2.2),
            TransferFunction::Gamma28 => (TF_GAMMA28, 2.8),
            TransferFunction::Bt1886 => (TF_BT1886, 2.4),
            TransferFunction::ExtLinear => (TF_EXT_LINEAR, 1.0),
            TransferFunction::St2084Pq => (TF_ST2084_PQ, 1.0),
            TransferFunction::Hlg => (TF_HLG, hlg_system_gamma(src_peak as f64) as f32),
            TransferFunction::Power(e) => (TF_POWER, e.clamp(1.0, 10.0)),
            TransferFunction::ExtSrgb => (TF_EXT_SRGB, 2.4),
        };
        let alpha_mode = match repr.alpha_mode {
            AlphaMode::PremultipliedElectrical => ALPHA_PREMULT_ELECTRICAL,
            AlphaMode::PremultipliedOptical => ALPHA_PREMULT_OPTICAL,
            AlphaMode::Straight => ALPHA_STRAIGHT,
        };
        let limited_range = i32::from(repr.range == YcbcrRange::Limited);
        let dst_prim = match target {
            TargetSpace::HdrLinearBt2020 { .. } => ColorPrimaries::BT2020,
            TargetSpace::SdrSrgb => ColorPrimaries::SRGB,
        };
        let mat = primaries_matrix(&src.primaries, &dst_prim, intent);
        let dst_is_sdr = if matches!(target, TargetSpace::SdrSrgb) { 1.0 } else { 0.0 };
        Self {
            src_tf,
            src_tf_exp,
            alpha_mode,
            limited_range,
            matrix_col_major: mat3_to_col_major_f32(mat),
            lum_scale,
            tone_map: [src_peak, dst_peak, if tone_map_en { 1.0 } else { 0.0 }, dst_is_sdr],
            src_desc: src.clone(),
            intent,
            repr,
            target,
        }
    }

    pub fn uniforms(&self) -> Vec<Uniform<'static>> {
        vec![
            Uniform::new("u_src_tf", self.src_tf),
            Uniform::new("u_src_tf_exp", self.src_tf_exp),
            Uniform::new("u_alpha_mode", self.alpha_mode),
            Uniform::new("u_limited_range", self.limited_range),
            Uniform::new("u_mat", UniformValue::Matrix3x3 { matrices: vec![self.matrix_col_major], transpose: false }),
            Uniform::new("u_lum_scale", self.lum_scale),
            Uniform::new("u_tone_map", self.tone_map),
        ]
    }
}

/// Trait implemented by renderers that support colour-managed drawing and HDR presentation.
pub trait ColorRenderer: Renderer + Sized {
    fn prepare_color_shaders(&mut self);

    #[allow(clippy::too_many_arguments)]
    fn draw_with_color<'frame, 'buffer, E>(
        frame: &mut Self::Frame<'frame, 'buffer>,
        inner: &E,
        params: &ColorTransformParams,
        solid_override: Option<Color32F>,
        src: Rectangle<f64, BufferCoords>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), Self::Error>
    where
        'buffer: 'frame,
        Self: 'frame,
        E: RenderElement<Self>;

    fn draw_hdr_present<'frame, 'buffer>(
        frame: &mut Self::Frame<'frame, 'buffer>,
        present: &HdrPresentElement,
        src: Rectangle<f64, BufferCoords>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), Self::Error>
    where
        'buffer: 'frame,
        Self: 'frame;
}

#[allow(clippy::too_many_arguments)]
fn draw_gles_with_color<E>(
    frame: &mut GlesFrame<'_, '_>,
    inner: &E,
    params: &ColorTransformParams,
    solid_override: Option<Color32F>,
    src: Rectangle<f64, BufferCoords>,
    dst: Rectangle<i32, Physical>,
    damage: &[Rectangle<i32, Physical>],
    opaque_regions: &[Rectangle<i32, Physical>],
) -> Result<(), GlesError>
where
    E: RenderElement<GlesRenderer>,
{
    if let Some(color) = solid_override {
        return frame.draw_solid(dst, damage, color);
    }
    let shaders = ColorShaders::get_from_frame(frame);
    if let Some(shaders) = shaders {
        frame.override_default_tex_program(shaders.transform, params.uniforms());
        let res = inner.draw(frame, src, dst, damage, opaque_regions);
        frame.clear_tex_program_override();
        res
    } else {
        inner.draw(frame, src, dst, damage, opaque_regions)
    }
}

fn draw_gles_hdr_present(
    frame: &mut GlesFrame<'_, '_>,
    present: &HdrPresentElement,
    src: Rectangle<f64, BufferCoords>,
    dst: Rectangle<i32, Physical>,
    damage: &[Rectangle<i32, Physical>],
    opaque_regions: &[Rectangle<i32, Physical>],
) -> Result<(), GlesError> {
    let Some(shaders) = ColorShaders::get_from_frame(frame) else {
        return Ok(());
    };
    let night_mat = mat3_to_col_major_f32(night_light_bt2020_matrix(present.night_kelvin));
    let uniforms = [
        Uniform::new("u_night_mat", UniformValue::Matrix3x3 { matrices: vec![night_mat], transpose: false }),
        Uniform::new("u_max_lum", present.max_luminance),
        Uniform::new("u_dither_scale", present.dither_scale),
    ];
    // Pass 1 rendered into `present.texture` with `Transform::Normal` (upright).
    frame.render_texture_from_to(
        &present.texture,
        src,
        dst,
        damage,
        opaque_regions,
        Transform::Normal,
        1.0,
        Some(&shaders.hdr_present),
        &uniforms,
    )
}

impl ColorRenderer for GlesRenderer {
    fn prepare_color_shaders(&mut self) {
        let _ = ColorShaders::ensure(self);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_with_color<'frame, 'buffer, E>(
        frame: &mut GlesFrame<'frame, 'buffer>,
        inner: &E,
        params: &ColorTransformParams,
        solid_override: Option<Color32F>,
        src: Rectangle<f64, BufferCoords>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError>
    where
        'buffer: 'frame,
        Self: 'frame,
        E: RenderElement<Self>,
    {
        draw_gles_with_color(frame, inner, params, solid_override, src, dst, damage, opaque_regions)
    }

    fn draw_hdr_present<'frame, 'buffer>(
        frame: &mut GlesFrame<'frame, 'buffer>,
        present: &HdrPresentElement,
        src: Rectangle<f64, BufferCoords>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError>
    where
        'buffer: 'frame,
        Self: 'frame,
    {
        draw_gles_hdr_present(frame, present, src, dst, damage, opaque_regions)
    }
}

impl ColorRenderer for smithay::backend::renderer::multigpu::MultiRenderer<'_, '_, GbmGles, GbmGles> {
    fn prepare_color_shaders(&mut self) {
        let _ = ColorShaders::ensure(self.as_mut());
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_with_color<'frame, 'buffer, E>(
        frame: &mut Self::Frame<'frame, 'buffer>,
        inner: &E,
        params: &ColorTransformParams,
        solid_override: Option<Color32F>,
        src: Rectangle<f64, BufferCoords>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), Self::Error>
    where
        'buffer: 'frame,
        Self: 'frame,
        E: RenderElement<Self>,
    {
        if let Some(color) = solid_override {
            return frame.draw_solid(dst, damage, color);
        }
        let gles: &mut GlesFrame<'_, '_> = frame.as_mut();
        let shaders = ColorShaders::get_from_frame(gles);
        if let Some(shaders) = shaders {
            gles.override_default_tex_program(shaders.transform, params.uniforms());
            let res = inner.draw(frame, src, dst, damage, opaque_regions);
            frame.as_mut().clear_tex_program_override();
            res
        } else {
            inner.draw(frame, src, dst, damage, opaque_regions)
        }
    }

    fn draw_hdr_present<'frame, 'buffer>(
        frame: &mut Self::Frame<'frame, 'buffer>,
        present: &HdrPresentElement,
        src: Rectangle<f64, BufferCoords>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), Self::Error>
    where
        'buffer: 'frame,
        Self: 'frame,
    {
        let gles: &mut GlesFrame<'_, '_> = frame.as_mut();
        if let Err(e) = draw_gles_hdr_present(gles, present, src, dst, damage, opaque_regions) {
            warn!("HDR present draw failed: {e}");
        }
        Ok(())
    }
}

impl ColorRenderer for PixmanRenderer {
    fn prepare_color_shaders(&mut self) {}

    #[allow(clippy::too_many_arguments)]
    fn draw_with_color<'frame, 'buffer, E>(
        frame: &mut Self::Frame<'frame, 'buffer>,
        inner: &E,
        _params: &ColorTransformParams,
        solid_override: Option<Color32F>,
        src: Rectangle<f64, BufferCoords>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), Self::Error>
    where
        'buffer: 'frame,
        Self: 'frame,
        E: RenderElement<Self>,
    {
        if let Some(color) = solid_override {
            return frame.draw_solid(dst, damage, color);
        }
        inner.draw(frame, src, dst, damage, opaque_regions)
    }

    fn draw_hdr_present<'frame, 'buffer>(
        _frame: &mut Self::Frame<'frame, 'buffer>,
        _present: &HdrPresentElement,
        _src: Rectangle<f64, BufferCoords>,
        _dst: Rectangle<i32, Physical>,
        _damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), Self::Error>
    where
        'buffer: 'frame,
        Self: 'frame,
    {
        Ok(())
    }
}

/// Colour-managed wrapper around any texture-drawing render element.
///
/// Overrides the GLES texture shader for the wrapped element, or converts
/// single-pixel solid buffers on the CPU.
#[derive(Debug)]
pub struct ColorElement<E> {
    inner: E,
    params: ColorTransformParams,
    solid_override: Option<Color32F>,
    /// Optional replacement element ID refreshed whenever surface colour
    /// metadata changes, forcing `OutputDamageTracker` to redraw metadata-only
    /// commits while preserving exact inner `CommitCounter` partial damage.
    override_id: Option<Id>,
}

impl<R: Renderer + ImportAll> ColorElement<WaylandSurfaceRenderElement<R>>
where
    R::TextureId: 'static,
{
    pub fn from_surface(
        inner: WaylandSurfaceRenderElement<R>,
        params: ColorTransformParams,
        override_id: Option<Id>,
    ) -> Self {
        let solid_override = match inner.texture() {
            WaylandSurfaceTexture::SolidColor(color) => {
                let mut c = color.components();
                let alpha = inner.alpha();
                c = [c[0] * alpha, c[1] * alpha, c[2] * alpha, c[3] * alpha];
                let converted = convert_solid_color(c, &params.src_desc, params.intent, params.repr, params.target);
                Some(Color32F::new(converted[0], converted[1], converted[2], converted[3]))
            }
            WaylandSurfaceTexture::Texture(_) => None,
        };
        Self { inner, params, solid_override, override_id }
    }
}

impl<R: Renderer> ColorElement<MemoryRenderBufferRenderElement<R>> {
    pub fn from_memory(inner: MemoryRenderBufferRenderElement<R>, params: ColorTransformParams) -> Self {
        Self { inner, params, solid_override: None, override_id: None }
    }
}

pub type ThumbElement<R> =
    CropRenderElement<RelocateRenderElement<RescaleRenderElement<WaylandSurfaceRenderElement<R>>>>;

impl<R: Renderer> ColorElement<ThumbElement<R>> {
    pub fn from_thumb(inner: ThumbElement<R>, params: ColorTransformParams, override_id: Option<Id>) -> Self {
        Self { inner, params, solid_override: None, override_id }
    }
}

impl<E: Element> Element for ColorElement<E> {
    fn id(&self) -> &Id {
        self.override_id.as_ref().unwrap_or_else(|| self.inner.id())
    }

    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }

    fn src(&self) -> Rectangle<f64, BufferCoords> {
        self.inner.src()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
    }

    fn location(&self, scale: Scale<f64>) -> smithay::utils::Point<i32, Physical> {
        self.inner.location(scale)
    }

    fn transform(&self) -> Transform {
        self.inner.transform()
    }

    fn damage_since(&self, scale: Scale<f64>, commit: Option<CommitCounter>) -> DamageSet<i32, Physical> {
        self.inner.damage_since(scale, commit)
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        self.inner.opaque_regions(scale)
    }

    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }

    fn kind(&self) -> Kind {
        // Never allow cursor/overlay hardware plane scanout for colour-converted elements.
        Kind::Unspecified
    }
}

impl<R, E> RenderElement<R> for ColorElement<E>
where
    R: ColorRenderer,
    E: RenderElement<R>,
{
    fn draw(
        &self,
        frame: &mut R::Frame<'_, '_>,
        src: Rectangle<f64, BufferCoords>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), R::Error> {
        R::draw_with_color(frame, &self.inner, &self.params, self.solid_override, src, dst, damage, opaque_regions)
    }

    fn underlying_storage(&self, _renderer: &mut R) -> Option<UnderlyingStorage<'_>> {
        // Never directly scan out a colour-converted element.
        None
    }
}

/// Pass 2 render element presenting Pass 1's `GL_RGBA16F` linear BT.2020 texture
/// through Night Light + PQ OETF + 10-bit dithering.
#[derive(Debug, Clone)]
pub struct HdrPresentElement {
    id: Id,
    commit: CommitCounter,
    texture: GlesTexture,
    size: Size<i32, Physical>,
    night_kelvin: u32,
    max_luminance: f32,
    dither_scale: f32,
    /// Damage ring buffer: `(commit_after_update, damage_rects)` for the last 4 frames,
    /// allowing exact partial-damage Pass 2 updates across triple-buffered swapchains.
    damage_history: Vec<(CommitCounter, Vec<Rectangle<i32, Physical>>)>,
}

impl Element for HdrPresentElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, BufferCoords> {
        Rectangle::from_size((self.size.w as f64, self.size.h as f64).into())
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        Rectangle::from_size(self.size)
    }

    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::from_slice(&[Rectangle::from_size(self.size)])
    }

    fn damage_since(&self, _scale: Scale<f64>, commit: Option<CommitCounter>) -> DamageSet<i32, Physical> {
        let Some(since) = commit else {
            return DamageSet::from_slice(&[Rectangle::from_size(self.size)]);
        };
        if since == self.commit {
            return DamageSet::default();
        }
        // Check if `since` is in our recorded ring buffer (or immediately precedes the oldest entry).
        // `damage_history` is ordered oldest -> newest, where each entry records the damage that
        // moved from `prev_commit` to `entry.0`.
        let mut rects = Vec::new();
        let mut found = false;
        let mut prev = None;
        for (c, dmg) in &self.damage_history {
            if found {
                rects.extend_from_slice(dmg);
            } else if *c == since {
                found = true;
            } else if prev.is_none() && since.distance(Some(*c)) == Some(1) {
                // `since` was the commit right before the oldest entry in our ring.
                found = true;
                rects.extend_from_slice(dmg);
            }
            prev = Some(*c);
        }
        if found { DamageSet::from_slice(&rects) } else { DamageSet::from_slice(&[Rectangle::from_size(self.size)]) }
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl<R: ColorRenderer> RenderElement<R> for HdrPresentElement {
    fn draw(
        &self,
        frame: &mut R::Frame<'_, '_>,
        src: Rectangle<f64, BufferCoords>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), R::Error> {
        R::draw_hdr_present(frame, self, src, dst, damage, opaque_regions)
    }

    fn underlying_storage(&self, _renderer: &mut R) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

/// Persistent per-output Pass 1 FP16 linear BT.2020 state (allocated lazily only
/// while HDR is active on an output, and dropped as soon as HDR is disabled).
pub struct HdrPassState {
    pub texture: GlesTexture,
    pub size: Size<i32, Physical>,
    pub scale: f64,
    pub tracker: OutputDamageTracker,
    pub valid: bool,
    pub present_id: Id,
    pub present_commit: CommitCounter,
    pub last_sdr_brightness: u32,
    pub last_night_kelvin: u32,
    damage_ring: VecDeque<(CommitCounter, Vec<Rectangle<i32, Physical>>)>,
}

impl HdrPassState {
    /// Ensures the persistent `GL_RGBA16F` intermediate exists for `(size, scale)`
    /// on `renderer`. Recreates it if the output resized or changed scale.
    pub fn ensure<'a, R>(
        slot: &'a mut Option<Self>,
        renderer: &mut R,
        size: Size<i32, Physical>,
        scale: f64,
        sdr_brightness: u32,
        night_kelvin: u32,
    ) -> Result<&'a mut Self, String>
    where
        R: Renderer + Offscreen<GlesTexture> + Bind<GlesTexture>,
    {
        let reuse = slot.as_ref().is_some_and(|s| s.size == size && (s.scale - scale).abs() < 1e-6);
        if !reuse {
            let buf_size = Size::<i32, BufferCoords>::from((size.w, size.h));
            let mut texture = renderer
                .create_buffer(Fourcc::Abgr16161616f, buf_size)
                .map_err(|e| format!("create HDR FP16 buffer: {e:?}"))?;
            // Verify FBO completeness upfront.
            {
                let _fb = renderer.bind(&mut texture).map_err(|e| format!("bind HDR FP16 buffer: {e:?}"))?;
            }
            *slot = Some(Self {
                texture,
                size,
                scale,
                tracker: OutputDamageTracker::new(size, scale, Transform::Normal),
                valid: false,
                present_id: Id::new(),
                present_commit: CommitCounter::default(),
                last_sdr_brightness: sdr_brightness,
                last_night_kelvin: night_kelvin,
                damage_ring: VecDeque::with_capacity(6),
            });
        }
        let st = slot.as_mut().unwrap();
        if st.last_sdr_brightness != sdr_brightness {
            st.valid = false;
            st.last_sdr_brightness = sdr_brightness;
        }
        Ok(st)
    }

    /// Records Pass 1 damage (or a Night Light change) and returns the Pass 2
    /// [`HdrPresentElement`] to render into the scanout target.
    pub fn finish_pass1(
        &mut self,
        pass1_damage: Option<Vec<Rectangle<i32, Physical>>>,
        night_kelvin: u32,
        max_luminance: f32,
        dither_bits: u8,
    ) -> (HdrPresentElement, bool) {
        let night_changed = self.last_night_kelvin != night_kelvin;
        self.last_night_kelvin = night_kelvin;
        let was_invalid = !self.valid;
        self.valid = true;

        let full_damage = was_invalid || night_changed;
        let pass1_had_damage = pass1_damage.as_ref().is_some_and(|d| !d.is_empty());
        let any_change = full_damage || pass1_had_damage;

        if any_change {
            self.present_commit.increment();
            let rects =
                if full_damage { vec![Rectangle::from_size(self.size)] } else { pass1_damage.unwrap_or_default() };
            self.damage_ring.push_back((self.present_commit, rects));
            while self.damage_ring.len() > 5 {
                self.damage_ring.pop_front();
            }
        }

        let dither_scale = match dither_bits {
            0 => 0.0,
            8 => 1.0 / 255.0,
            _ => 1.0 / 1023.0,
        };
        let elem = HdrPresentElement {
            id: self.present_id.clone(),
            commit: self.present_commit,
            texture: self.texture.clone(),
            size: self.size,
            night_kelvin,
            max_luminance,
            dither_scale,
            damage_history: self.damage_ring.iter().cloned().collect(),
        };
        (elem, any_change)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::math::{pq_oetf, srgb_solid_to_hdr_nits};
    use crate::render::OutputElement;
    use smithay::backend::allocator::gbm::GbmDevice;
    use smithay::backend::drm::DrmDeviceFd;
    use smithay::backend::egl::{EGLContext, EGLDisplay};
    use smithay::backend::renderer::ExportMem;
    use smithay::backend::renderer::element::memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement};
    use smithay::backend::renderer::element::solid::SolidColorRenderElement;
    use smithay::backend::renderer::gles::GlesRenderbuffer;
    use smithay::utils::DeviceFd;

    fn try_open_gles() -> Option<GlesRenderer> {
        use std::os::fd::OwnedFd;
        let mut nodes: Vec<_> = std::fs::read_dir("/dev/dri")
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("renderD")))
            .collect();
        nodes.sort();
        for path in nodes {
            let Ok(file) = std::fs::OpenOptions::new().read(true).write(true).open(&path) else { continue };
            let fd = DrmDeviceFd::new(DeviceFd::from(OwnedFd::from(file)));
            let Ok(gbm) = GbmDevice::new(fd) else { continue };
            let Ok(display) = (unsafe { EGLDisplay::new(gbm) }) else { continue };
            let Ok(context) = EGLContext::new(&display) else { continue };
            if let Ok(renderer) = unsafe { GlesRenderer::new(context) } {
                return Some(renderer);
            }
        }
        None
    }

    fn read_rgba(r: &mut GlesRenderer, rb: &mut GlesRenderbuffer, size: Size<i32, Physical>) -> Vec<u8> {
        let buf_sz: Size<i32, BufferCoords> = (size.w, size.h).into();
        let fb = r.bind(rb).expect("bind");
        let mapping = r.copy_framebuffer(&fb, Rectangle::from_size(buf_sz), Fourcc::Abgr8888).expect("copy");
        r.map_texture(&mapping).expect("map").to_vec()
    }

    fn px(rgba: &[u8], w: i32, x: i32, y: i32) -> [u8; 4] {
        let i = ((y * w + x) * 4) as usize;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }

    #[test]
    fn gles_hdr_pipeline_orientation_luminance_tonemap_and_night_light() {
        let Some(mut r) = try_open_gles() else {
            eprintln!("skipping GLES pixel test: no accessible /dev/dri/renderD* node");
            return;
        };
        assert!(probe_gles_hdr_support(&mut r), "GLES HDR shaders and RGBA16F FBO must succeed");

        let size: Size<i32, Physical> = (64, 64).into();
        let buf_sz: Size<i32, BufferCoords> = (64, 64).into();
        let mut out_rb: GlesRenderbuffer =
            Offscreen::<GlesRenderbuffer>::create_buffer(&mut r, Fourcc::Abgr8888, buf_sz).expect("out rb");
        let mut out_tracker = OutputDamageTracker::new(size, 1.0, Transform::Normal);
        let mut pass_slot: Option<HdrPassState> = None;

        // 1. Orientation + SDR white luminance mapping (203 cd/m² -> PQ ~148/255)
        let red_hdr = srgb_solid_to_hdr_nits([1.0, 0.0, 0.0, 1.0], 203.0, 1000.0);
        let blue_hdr = srgb_solid_to_hdr_nits([0.0, 0.0, 1.0, 1.0], 203.0, 1000.0);
        let white_hdr = srgb_solid_to_hdr_nits([1.0, 1.0, 1.0, 1.0], 203.0, 1000.0);
        let elems: Vec<OutputElement<GlesRenderer>> = vec![
            OutputElement::Solid(SolidColorRenderElement::new(
                Id::new(),
                Rectangle::new((0, 0).into(), (32, 32).into()),
                CommitCounter::default(),
                red_hdr,
                Kind::Unspecified,
            )),
            OutputElement::Solid(SolidColorRenderElement::new(
                Id::new(),
                Rectangle::new((32, 0).into(), (32, 32).into()),
                CommitCounter::default(),
                white_hdr,
                Kind::Unspecified,
            )),
            OutputElement::Solid(SolidColorRenderElement::new(
                Id::new(),
                Rectangle::new((32, 32).into(), (32, 32).into()),
                CommitCounter::default(),
                blue_hdr,
                Kind::Unspecified,
            )),
        ];
        let pass = HdrPassState::ensure(&mut pass_slot, &mut r, size, 1.0, 203, 6500).expect("pass");
        let (present, changed, _) =
            crate::backend::render_hdr_pass(&mut r, pass, &elems, [0.0, 0.0, 0.0, 1.0], 6500, 1000.0, 0)
                .expect("pass1");
        assert!(changed);
        {
            let mut fb = r.bind(&mut out_rb).expect("bind out");
            out_tracker
                .render_output(&mut r, &mut fb, 0, &[OutputElement::HdrPresent(present)], [0.0, 0.0, 0.0, 1.0])
                .expect("pass2");
        }
        let img = read_rgba(&mut r, &mut out_rb, size);
        let tl = px(&img, 64, 8, 8);
        let tr = px(&img, 64, 48, 8);
        let br = px(&img, 64, 48, 48);
        assert!(tl[0] > tl[1] + 20 && tl[0] > tl[2] + 20, "top-left must be upright red, got {tl:?}");
        assert!(br[2] > br[0] + 20 && br[2] > br[1] + 20, "bottom-right must be upright blue, got {br:?}");
        let expected_pq_203 = (pq_oetf(203.0 / 10000.0) * 255.0).round() as i32; // ~148
        assert!(
            (tr[0] as i32 - expected_pq_203).abs() <= 2
                && (tr[1] as i32 - expected_pq_203).abs() <= 2
                && (tr[2] as i32 - expected_pq_203).abs() <= 2,
            "203 cd/m² white expected PQ ~{expected_pq_203}, got {tr:?}"
        );

        // 2. Night Light 3400K in Pass 2 warms the cached FP16 texture (R > G > B) without touching Pass 1!
        let pass = pass_slot.as_mut().unwrap();
        let (present_warm, changed_warm) = pass.finish_pass1(Some(Vec::new()), 3400, 1000.0, 0);
        assert!(changed_warm, "Night Light change must trigger Pass 2 redraw");
        {
            let mut fb = r.bind(&mut out_rb).expect("bind out");
            out_tracker
                .render_output(&mut r, &mut fb, 1, &[OutputElement::HdrPresent(present_warm)], [0.0, 0.0, 0.0, 1.0])
                .expect("pass2 warm");
        }
        let img_warm = read_rgba(&mut r, &mut out_rb, size);
        let tr_warm = px(&img_warm, 64, 48, 8);
        assert!(tr_warm[0] > tr_warm[1] && tr_warm[1] > tr_warm[2], "3400K Night Light must warm white: {tr_warm:?}");

        // 3. PQ 1000-nit texture -> HDR 1000-nit target (passthrough ~192) vs SDR screenshot target (BT.2390 tone map -> ~255)
        let pq_1000_byte = (pq_oetf(1000.0 / 10000.0) * 255.0).round() as u8; // 192
        let pq_pixels: Vec<u8> = [pq_1000_byte, pq_1000_byte, pq_1000_byte, 255].repeat(64 * 64);
        let mem = MemoryRenderBuffer::from_slice(&pq_pixels, Fourcc::Abgr8888, (64, 64), 1, Transform::Normal, None);
        let mem_elem =
            MemoryRenderBufferRenderElement::from_buffer(&mut r, (0.0, 0.0), &mem, None, None, None, Kind::Unspecified)
                .expect("mem elem");
        let mut pq_desc = ImageDescription::windows_bt2100();
        pq_desc.luminances.max_lum = 1000.0;
        pq_desc.target.max_lum = Some(1000.0);
        pq_desc.target.max_cll = Some(1000.0);

        // Into SDR sRGB target (as screenshots/screencopy use):
        let sdr_params = ColorTransformParams::build(
            &pq_desc,
            RenderingIntent::Perceptual,
            ColorRepresentation::default(),
            TargetSpace::SdrSrgb,
        );
        let sdr_elem = OutputElement::ColorMemory(ColorElement::from_memory(mem_elem, sdr_params));
        let mut sdr_tracker = OutputDamageTracker::new(size, 1.0, Transform::Normal);
        {
            let mut fb = r.bind(&mut out_rb).expect("bind sdr");
            sdr_tracker.render_output(&mut r, &mut fb, 0, &[sdr_elem], [0.0, 0.0, 0.0, 1.0]).expect("sdr render");
        }
        let img_sdr = read_rgba(&mut r, &mut out_rb, size);
        let c_sdr = px(&img_sdr, 64, 32, 32);
        assert!(
            c_sdr[0] >= 245 && c_sdr[1] >= 245 && c_sdr[2] >= 245,
            "1000-nit PQ white tone-mapped to SDR sRGB should be bright white (~255), got {c_sdr:?}"
        );
    }
}

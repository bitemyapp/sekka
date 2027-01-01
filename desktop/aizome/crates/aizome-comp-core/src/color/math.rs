//! Colour science primitives: chromaticity matrices, Bradford chromatic
//! adaptation, transfer functions (EOTF/OETF), ITU-R BT.2390 tone mapping,
//! linear Night Light adaptation, and CPU solid-colour conversion.

use super::{
    AlphaMode, ColorPrimaries, ColorRepresentation, ImageDescription, RenderingIntent, TransferFunction, YcbcrRange,
};

// SMPTE ST 2084 (PQ) constants
const PQ_M1: f64 = 2610.0 / 16384.0;
const PQ_M2: f64 = (2523.0 / 4096.0) * 128.0;
const PQ_C1: f64 = 3424.0 / 4096.0;
const PQ_C2: f64 = (2413.0 / 4096.0) * 32.0;
const PQ_C3: f64 = (2392.0 / 4096.0) * 32.0;

// ITU-R BT.2100 HLG constants
const HLG_A: f64 = 0.17883277;
const HLG_B: f64 = 1.0 - 4.0 * HLG_A;
const HLG_C: f64 = 0.55991073;

/// Row-major 3x3 matrix in `f64` for internal calculations.
pub type Mat3 = [[f64; 3]; 3];

pub const MAT3_IDENTITY: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// Bradford cone response matrix (`XYZ -> LMS`).
const BRADFORD: Mat3 = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];

/// Inverse Bradford matrix (`LMS -> XYZ`).
const BRADFORD_INV: Mat3 =
    [[0.9869929, -0.1470543, 0.1599627], [0.4323053, 0.5183603, 0.0492912], [-0.0085287, 0.0400428, 0.9684867]];

pub fn mat3_mul(a: Mat3, b: Mat3) -> Mat3 {
    let mut out = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            out[i][j] = a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j];
        }
    }
    out
}

pub fn mat3_vec(m: Mat3, v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

pub fn mat3_inv(m: Mat3) -> Option<Mat3> {
    let c00 = m[1][1] * m[2][2] - m[1][2] * m[2][1];
    let c01 = -(m[1][0] * m[2][2] - m[1][2] * m[2][0]);
    let c02 = m[1][0] * m[2][1] - m[1][1] * m[2][0];
    let det = m[0][0] * c00 + m[0][1] * c01 + m[0][2] * c02;
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let c10 = -(m[0][1] * m[2][2] - m[0][2] * m[2][1]);
    let c11 = m[0][0] * m[2][2] - m[0][2] * m[2][0];
    let c12 = -(m[0][0] * m[2][1] - m[0][1] * m[2][0]);
    let c20 = m[0][1] * m[1][2] - m[0][2] * m[1][1];
    let c21 = -(m[0][0] * m[1][2] - m[0][2] * m[1][0]);
    let c22 = m[0][0] * m[1][1] - m[0][1] * m[1][0];
    Some([[c00 * inv, c10 * inv, c20 * inv], [c01 * inv, c11 * inv, c21 * inv], [c02 * inv, c12 * inv, c22 * inv]])
}

/// Converts a row-major `Mat3` into a column-major `[f32; 9]` for OpenGL ES
/// `glUniformMatrix3fv(..., transpose = GL_FALSE)`.
pub fn mat3_to_col_major_f32(m: Mat3) -> [f32; 9] {
    [
        m[0][0] as f32,
        m[1][0] as f32,
        m[2][0] as f32,
        m[0][1] as f32,
        m[1][1] as f32,
        m[2][1] as f32,
        m[0][2] as f32,
        m[1][2] as f32,
        m[2][2] as f32,
    ]
}

/// Converts CIE 1931 xy to CIE XYZ with `Y = 1.0`.
pub fn xy_to_xyz(xy: [f32; 2]) -> Option<[f64; 3]> {
    let x = xy[0] as f64;
    let y = xy[1] as f64;
    if !x.is_finite() || !y.is_finite() || y <= 1e-6 {
        return None;
    }
    Some([x / y, 1.0, (1.0 - x - y) / y])
}

/// Computes the 3x3 linear `RGB -> CIE XYZ` matrix for `primaries`.
pub fn rgb_to_xyz_matrix(p: &ColorPrimaries) -> Option<Mat3> {
    if p.is_cie1931_xyz() {
        return Some(MAT3_IDENTITY);
    }
    let r = xy_to_xyz(p.r)?;
    let g = xy_to_xyz(p.g)?;
    let b = xy_to_xyz(p.b)?;
    let w = xy_to_xyz(p.w)?;
    let m = [[r[0], g[0], b[0]], [r[1], g[1], b[1]], [r[2], g[2], b[2]]];
    let inv = mat3_inv(m)?;
    let s = mat3_vec(inv, w);
    if !s.iter().all(|v| v.is_finite() && *v > 1e-6) {
        return None;
    }
    Some([
        [r[0] * s[0], g[0] * s[1], b[0] * s[2]],
        [r[1] * s[0], g[1] * s[1], b[1] * s[2]],
        [r[2] * s[0], g[2] * s[1], b[2] * s[2]],
    ])
}

/// Computes the Bradford chromatic adaptation matrix from source white point to
/// destination white point in CIE XYZ space.
pub fn bradford_adaptation(src_w: [f32; 2], dst_w: [f32; 2]) -> Mat3 {
    if (src_w[0] - dst_w[0]).abs() < 1e-5 && (src_w[1] - dst_w[1]).abs() < 1e-5 {
        return MAT3_IDENTITY;
    }
    let (Some(sw), Some(dw)) = (xy_to_xyz(src_w), xy_to_xyz(dst_w)) else {
        return MAT3_IDENTITY;
    };
    let s_lms = mat3_vec(BRADFORD, sw);
    let d_lms = mat3_vec(BRADFORD, dw);
    if s_lms.iter().any(|v| v.abs() < 1e-9) {
        return MAT3_IDENTITY;
    }
    let scale = [[d_lms[0] / s_lms[0], 0.0, 0.0], [0.0, d_lms[1] / s_lms[1], 0.0], [0.0, 0.0, d_lms[2] / s_lms[2]]];
    mat3_mul(BRADFORD_INV, mat3_mul(scale, BRADFORD))
}

/// Computes the 3x3 linear matrix transforming `src` primaries to `dst` primaries.
/// Applies Bradford chromatic adaptation unless `intent` is `AbsoluteNoAdaptation`.
pub fn primaries_matrix(src: &ColorPrimaries, dst: &ColorPrimaries, intent: RenderingIntent) -> Mat3 {
    if src.approx_eq(dst, 1e-5) {
        return MAT3_IDENTITY;
    }
    let (Some(src_to_xyz), Some(dst_to_xyz)) = (rgb_to_xyz_matrix(src), rgb_to_xyz_matrix(dst)) else {
        return MAT3_IDENTITY;
    };
    let Some(xyz_to_dst) = mat3_inv(dst_to_xyz) else {
        return MAT3_IDENTITY;
    };
    let adapt = match intent {
        RenderingIntent::AbsoluteNoAdaptation => MAT3_IDENTITY,
        _ => bradford_adaptation(src.w, dst.w),
    };
    mat3_mul(xyz_to_dst, mat3_mul(adapt, src_to_xyz))
}

/// IEC 61966-2-1 piecewise sRGB EOTF (electrical `[0, 1]` -> linear `[0, 1]`).
pub fn srgb_eotf(x: f64) -> f64 {
    let x = x.max(0.0);
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

/// Extended piecewise sRGB EOTF (preserves negative and > 1.0 values symmetrically).
pub fn ext_srgb_eotf(x: f64) -> f64 {
    let a = x.abs();
    let lin = if a <= 0.04045 { a / 12.92 } else { ((a + 0.055) / 1.055).powf(2.4) };
    if x < 0.0 { -lin } else { lin }
}

/// IEC 61966-2-1 piecewise sRGB OETF (linear `[0, 1]` -> electrical `[0, 1]`).
pub fn srgb_oetf(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
}

/// SMPTE ST 2084 PQ EOTF: electrical `[0, 1]` -> normalized linear `[0, 1]` (where `1.0 == 10,000 cd/m²`).
pub fn pq_eotf(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.0 {
        return 0.0;
    }
    let p = x.powf(1.0 / PQ_M2);
    let num = (p - PQ_C1).max(0.0);
    let den = (PQ_C2 - PQ_C3 * p).max(1e-12);
    (num / den).powf(1.0 / PQ_M1)
}

/// SMPTE ST 2084 PQ OETF: normalized linear `[0, 1]` (`1.0 == 10,000 cd/m²`) -> electrical `[0, 1]`.
pub fn pq_oetf(y: f64) -> f64 {
    let y = y.clamp(0.0, 1.0);
    if y <= 0.0 {
        return 0.0;
    }
    let ym = y.powf(PQ_M1);
    ((PQ_C1 + PQ_C2 * ym) / (1.0 + PQ_C3 * ym)).powf(PQ_M2)
}

/// ITU-R BT.2100 HLG inverse OETF: electrical `[0, 1]` -> scene linear `[0, 1]`.
pub fn hlg_inv_oetf(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.5 { (x * x) / 3.0 } else { (((x - HLG_C) / HLG_A).exp() + HLG_B) / 12.0 }
}

/// ITU-R BT.2100 HLG system gamma for peak luminance `lw` (cd/m²).
pub fn hlg_system_gamma(lw: f64) -> f64 {
    (1.2 + 0.42 * (lw.max(100.0) / 1000.0).log10()).clamp(1.0, 2.0)
}

/// Applies the HLG OOTF in-place to scene-linear RGB in `[0, 1]` (BT.2020 luminance weights).
pub fn hlg_ootf(rgb: [f64; 3], gamma: f64) -> [f64; 3] {
    let y = (0.2627 * rgb[0] + 0.6780 * rgb[1] + 0.0593 * rgb[2]).max(0.0);
    if y <= 1e-12 {
        return [0.0; 3];
    }
    let scale = y.powf(gamma - 1.0);
    [rgb[0] * scale, rgb[1] * scale, rgb[2] * scale]
}

/// Evaluates `tf`'s EOTF on a single electrical channel (for HLG, call [`eval_eotf_rgb`]
/// so the luminance-dependent OOTF is included).
pub fn eval_eotf_channel(tf: TransferFunction, x: f64) -> f64 {
    match tf {
        TransferFunction::CompoundPower24 => srgb_eotf(x),
        TransferFunction::ExtSrgb => ext_srgb_eotf(x),
        TransferFunction::Gamma22 => x.max(0.0).powf(2.2),
        TransferFunction::Gamma28 => x.max(0.0).powf(2.8),
        TransferFunction::Bt1886 => x.max(0.0).powf(2.4),
        TransferFunction::ExtLinear => x,
        TransferFunction::St2084Pq => pq_eotf(x),
        TransferFunction::Hlg => hlg_inv_oetf(x),
        TransferFunction::Power(e) => x.max(0.0).powf((e as f64).clamp(1.0, 10.0)),
    }
}

/// Evaluates `tf`'s full RGB EOTF (including HLG's luminance OOTF).
pub fn eval_eotf_rgb(tf: TransferFunction, rgb: [f64; 3], hlg_peak_nits: f64) -> [f64; 3] {
    let lin = [eval_eotf_channel(tf, rgb[0]), eval_eotf_channel(tf, rgb[1]), eval_eotf_channel(tf, rgb[2])];
    if matches!(tf, TransferFunction::Hlg) { hlg_ootf(lin, hlg_system_gamma(hlg_peak_nits)) } else { lin }
}

/// ITU-R BT.2390 Hermite-spline EETF roll-off on a single PQ-encoded luminance value.
/// Maps `[0, src_peak_nits]` cleanly into `[0, dst_peak_nits]`, leaving shadow and
/// midtone values below the knee untouched.
pub fn bt2390_tonemap_luma(y_nits: f64, src_peak_nits: f64, dst_peak_nits: f64) -> f64 {
    if y_nits <= 0.0 || src_peak_nits <= dst_peak_nits || dst_peak_nits <= 0.0 {
        return y_nits.clamp(0.0, dst_peak_nits.max(0.0));
    }
    let src_pq = pq_oetf(src_peak_nits / 10000.0).max(1e-6);
    let dst_pq = pq_oetf(dst_peak_nits / 10000.0);
    let e1 = pq_oetf(y_nits / 10000.0) / src_pq;
    let max_lum = (dst_pq / src_pq).clamp(0.0, 1.0);
    let ks = (1.5 * max_lum - 0.5).clamp(0.0, max_lum);
    let e2 = if e1 <= ks {
        e1
    } else if e1 >= 1.0 || (1.0 - ks) < 1e-6 {
        max_lum
    } else {
        let t = (e1 - ks) / (1.0 - ks);
        let t2 = t * t;
        let t3 = t2 * t;
        let p = (2.0 * t3 - 3.0 * t2 + 1.0) * ks + (t3 - 2.0 * t2 + t) * (1.0 - ks) + (-2.0 * t3 + 3.0 * t2) * max_lum;
        p.min(max_lum)
    };
    pq_eotf(e2 * src_pq) * 10000.0
}

/// Applies hue-preserving ITU-R BT.2390 tone mapping to linear RGB in cd/m² nits
/// (using Rec.2020 or Rec.709 luminance weights depending on target primaries).
pub fn bt2390_tonemap_rgb(rgb_nits: [f64; 3], src_peak: f64, dst_peak: f64, is_bt2020: bool) -> [f64; 3] {
    let (wr, wg, wb) = if is_bt2020 { (0.2627, 0.6780, 0.0593) } else { (0.2126, 0.7152, 0.0722) };
    let y = (wr * rgb_nits[0] + wg * rgb_nits[1] + wb * rgb_nits[2]).max(0.0);
    if y <= 1e-9 {
        return [0.0; 3];
    }
    let y_mapped = bt2390_tonemap_luma(y, src_peak, dst_peak);
    let scale = y_mapped / y;
    [
        (rgb_nits[0] * scale).clamp(0.0, dst_peak),
        (rgb_nits[1] * scale).clamp(0.0, dst_peak),
        (rgb_nits[2] * scale).clamp(0.0, dst_peak),
    ]
}

/// Linear BT.2020 3x3 matrix for Night Light at `kelvin` (1900–6500 K).
///
/// `aizome_config::temperature_rgb` produces perceptual sRGB channel gains;
/// converting them through `srgb_eotf` and transforming into linear BT.2020
/// via `BT2020 <- sRGB * diag(linear_gains) * sRGB <- BT2020` makes Night Light
/// on an HDR display visually match Night Light on an SDR display without
/// distorting the PQ curve or clipping chromaticities.
pub fn night_light_bt2020_matrix(kelvin: u32) -> Mat3 {
    if kelvin >= aizome_config::compositor::NEUTRAL_K {
        return MAT3_IDENTITY;
    }
    let g = aizome_config::temperature_rgb(kelvin);
    let lin = [srgb_eotf(g[0]), srgb_eotf(g[1]), srgb_eotf(g[2])];
    let diag = [[lin[0], 0.0, 0.0], [0.0, lin[1], 0.0], [0.0, 0.0, lin[2]]];
    let bt2020_to_srgb = primaries_matrix(&ColorPrimaries::BT2020, &ColorPrimaries::SRGB, RenderingIntent::Relative);
    let srgb_to_bt2020 = primaries_matrix(&ColorPrimaries::SRGB, &ColorPrimaries::BT2020, RenderingIntent::Relative);
    mat3_mul(srgb_to_bt2020, mat3_mul(diag, bt2020_to_srgb))
}

/// Target space for a colour conversion pass (shader or CPU solid conversion).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TargetSpace {
    /// Pass 1 HDR linear BT.2020 framebuffer in cd/m² nits.
    HdrLinearBt2020 { sdr_brightness: f32, max_luminance: f32 },
    /// SDR sRGB `[0, 1]` framebuffer (SDR outputs, screenshots, screencopy).
    SdrSrgb,
}

/// Computes the luminance scale and tone-mapping parameters for converting `src`
/// into `target`.
///
/// Returns `(lum_scale, src_peak_nits, dst_peak_nits, tone_map_enabled)`:
/// - `lum_scale`: multiplies post-EOTF linear values to yield cd/m² nits.
/// - `src_peak_nits` / `dst_peak_nits`: BT.2390 bounds in cd/m².
pub fn luminance_params(src: &ImageDescription, target: TargetSpace) -> (f32, f32, f32, bool) {
    let (dst_sdr_white, dst_peak) = match target {
        TargetSpace::HdrLinearBt2020 { sdr_brightness, max_luminance } => (sdr_brightness, max_luminance),
        // Use BT.2408 reference white (203 cd/m²) when tone-mapping HDR into SDR sRGB
        // so SDR white in HDR content maps cleanly to sRGB 1.0 without dimming.
        TargetSpace::SdrSrgb => (203.0, 203.0),
    };
    let (lum_scale, src_peak) = match src.tf {
        TransferFunction::St2084Pq => (10000.0_f32, src.effective_max_luminance()),
        TransferFunction::ExtLinear => (src.luminances.reference_lum.max(1.0), src.effective_max_luminance()),
        TransferFunction::Hlg => {
            let peak = src.effective_max_luminance().max(100.0);
            (peak, peak)
        }
        _ => {
            if src.is_hdr() {
                let peak = src.effective_max_luminance();
                (peak, peak)
            } else {
                // Relative-luminance SDR surface: 1.0 maps to the output's SDR white level.
                (dst_sdr_white, dst_sdr_white)
            }
        }
    };
    let tone_map = src_peak > dst_peak * 1.01;
    (lum_scale, src_peak, dst_peak, tone_map)
}

/// Converts a premultiplied `[r, g, b, a]` solid colour (e.g., decorations,
/// clear colour, `wp_single_pixel_buffer_v1`) from `src` into `target`.
///
/// Matches the exact pipeline executed by the GLES fragment shader in `pipeline.rs`.
pub fn convert_solid_color(
    color: [f32; 4],
    src: &ImageDescription,
    intent: RenderingIntent,
    repr: ColorRepresentation,
    target: TargetSpace,
) -> [f32; 4] {
    let a = color[3].clamp(0.0, 1.0) as f64;
    if a <= 1e-6 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    let mut rgb = match repr.alpha_mode {
        AlphaMode::PremultipliedElectrical => [color[0] as f64 / a, color[1] as f64 / a, color[2] as f64 / a],
        AlphaMode::PremultipliedOptical | AlphaMode::Straight => [color[0] as f64, color[1] as f64, color[2] as f64],
    };
    if repr.range == YcbcrRange::Limited {
        for c in &mut rgb {
            *c = (*c - 16.0 / 255.0) * (255.0 / 219.0);
        }
    }
    let (lum_scale, src_peak, dst_peak, tone_map) = luminance_params(src, target);
    let mut lin = eval_eotf_rgb(src.tf, rgb, src_peak as f64);
    if repr.alpha_mode == AlphaMode::PremultipliedOptical {
        lin = [lin[0] / a, lin[1] / a, lin[2] / a];
    }
    let dst_prim = match target {
        TargetSpace::HdrLinearBt2020 { .. } => ColorPrimaries::BT2020,
        TargetSpace::SdrSrgb => ColorPrimaries::SRGB,
    };
    let mat = primaries_matrix(&src.primaries, &dst_prim, intent);
    let mapped = mat3_vec(mat, lin);
    let mut nits = [mapped[0] * lum_scale as f64, mapped[1] * lum_scale as f64, mapped[2] * lum_scale as f64];
    if tone_map {
        nits = bt2390_tonemap_rgb(
            nits,
            src_peak as f64,
            dst_peak as f64,
            matches!(target, TargetSpace::HdrLinearBt2020 { .. }),
        );
    }
    nits = [nits[0].max(0.0), nits[1].max(0.0), nits[2].max(0.0)];
    match target {
        TargetSpace::HdrLinearBt2020 { .. } => {
            [(nits[0] * a) as f32, (nits[1] * a) as f32, (nits[2] * a) as f32, a as f32]
        }
        TargetSpace::SdrSrgb => {
            let norm = [nits[0] / dst_peak as f64, nits[1] / dst_peak as f64, nits[2] / dst_peak as f64];
            let enc = [srgb_oetf(norm[0]), srgb_oetf(norm[1]), srgb_oetf(norm[2])];
            [(enc[0] * a) as f32, (enc[1] * a) as f32, (enc[2] * a) as f32, a as f32]
        }
    }
}

/// Converts a premultiplied sRGB `[r, g, b, a]` UI colour (desktop clear colour,
/// window frame, shadow) into Linear BT.2020 nits for Pass 1.
pub fn srgb_solid_to_hdr_nits(color: [f32; 4], sdr_brightness: f32, max_luminance: f32) -> [f32; 4] {
    convert_solid_color(
        color,
        &ImageDescription::srgb(),
        RenderingIntent::Perceptual,
        ColorRepresentation::default(),
        TargetSpace::HdrLinearBt2020 { sdr_brightness, max_luminance },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pq_round_trip_matches_st2084_reference_points() {
        // Known SMPTE ST 2084 checkpoints:
        // 0 nits -> 0.0, 100 nits -> ~0.5081, 203 nits -> ~0.5807, 1000 nits -> ~0.7518, 10000 nits -> 1.0
        assert!((pq_oetf(0.0) - 0.0).abs() < 1e-6);
        assert!((pq_oetf(100.0 / 10000.0) - 0.508078).abs() < 1e-4);
        assert!((pq_oetf(203.0 / 10000.0) - 0.580689).abs() < 1e-4);
        assert!((pq_oetf(1000.0 / 10000.0) - 0.751827).abs() < 1e-4);
        assert!((pq_oetf(1.0) - 1.0).abs() < 1e-6);

        for nits in [0.0, 0.005, 1.0, 80.0, 203.0, 500.0, 1000.0, 4000.0, 10000.0] {
            let enc = pq_oetf(nits / 10000.0);
            let dec = pq_eotf(enc) * 10000.0;
            assert!((dec - nits).abs() < 1e-2, "nits={nits} dec={dec}");
        }
    }

    #[test]
    fn srgb_and_hlg_transfer_functions_are_accurate() {
        for i in 0..=100 {
            let x = i as f64 / 100.0;
            assert!((srgb_oetf(srgb_eotf(x)) - x).abs() < 1e-6);
        }
        assert!((ext_srgb_eotf(-0.5) + srgb_eotf(0.5)).abs() < 1e-9);
        assert!((hlg_inv_oetf(0.0)).abs() < 1e-9);
        assert!((hlg_inv_oetf(0.5) - 1.0 / 12.0).abs() < 1e-6);
        assert!((hlg_inv_oetf(1.0) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn primaries_matrices_preserve_white_and_adapt_dci_p3() {
        // sRGB white -> BT.2020 white must stay [1, 1, 1]
        let m = primaries_matrix(&ColorPrimaries::SRGB, &ColorPrimaries::BT2020, RenderingIntent::Relative);
        let w = mat3_vec(m, [1.0, 1.0, 1.0]);
        assert!((w[0] - 1.0).abs() < 1e-4 && (w[1] - 1.0).abs() < 1e-4 && (w[2] - 1.0).abs() < 1e-4, "{w:?}");
        // sRGB red in BT.2020 must be less saturated (r < 1, g > 0, b > 0)
        let r = mat3_vec(m, [1.0, 0.0, 0.0]);
        assert!(
            (r[0] - 0.6274).abs() < 0.002 && (r[1] - 0.0691).abs() < 0.002 && (r[2] - 0.0164).abs() < 0.002,
            "{r:?}"
        );

        // DCI-P3 (theater white 0.314,0.351) adapted to D65 BT.2020 under Relative maps white -> [1,1,1]
        let m_rel = primaries_matrix(&ColorPrimaries::DCI_P3, &ColorPrimaries::BT2020, RenderingIntent::Relative);
        let w_rel = mat3_vec(m_rel, [1.0, 1.0, 1.0]);
        assert!((w_rel[0] - 1.0).abs() < 1e-3 && (w_rel[1] - 1.0).abs() < 1e-3 && (w_rel[2] - 1.0).abs() < 1e-3);

        // Under AbsoluteNoAdaptation, DCI-P3 greenish theater white does NOT adapt to neutral D65 white.
        let m_abs =
            primaries_matrix(&ColorPrimaries::DCI_P3, &ColorPrimaries::BT2020, RenderingIntent::AbsoluteNoAdaptation);
        let w_abs = mat3_vec(m_abs, [1.0, 1.0, 1.0]);
        assert!(w_abs[1] > w_abs[2] + 0.05, "expected greenish unadapted white: {w_abs:?}");

        // CIE 1931 XYZ doesn't panic or produce NaN.
        let m_xyz = primaries_matrix(&ColorPrimaries::CIE1931_XYZ, &ColorPrimaries::BT2020, RenderingIntent::Relative);
        assert!(m_xyz.iter().flatten().all(|v| v.is_finite()));
    }

    #[test]
    fn bt2390_tonemap_is_monotonic_and_preserves_midtones() {
        let mut prev = -1.0;
        for i in 0..=400 {
            let y = i as f64 * 10.0;
            let m = bt2390_tonemap_luma(y, 4000.0, 1000.0);
            assert!(m >= prev - 1e-6, "non-monotonic at {y}: {m} < {prev}");
            assert!(m <= 1000.01, "exceeded dst peak at {y}: {m}");
            prev = m;
        }
        // Shadows / midtones well below knee pass through nearly linearly
        let mid = bt2390_tonemap_luma(100.0, 4000.0, 1000.0);
        assert!((mid - 100.0).abs() < 1.0, "mid={mid}");
        // Peak maps cleanly to destination peak
        assert!((bt2390_tonemap_luma(4000.0, 4000.0, 1000.0) - 1000.0).abs() < 1.0);
    }

    #[test]
    fn sdr_solid_white_maps_to_exact_sdr_brightness_nits() {
        let white = srgb_solid_to_hdr_nits([1.0, 1.0, 1.0, 1.0], 203.0, 1000.0);
        assert!((white[0] - 203.0).abs() < 0.1 && (white[1] - 203.0).abs() < 0.1 && (white[2] - 203.0).abs() < 0.1);
        assert_eq!(white[3], 1.0);
        // 50% translucent sRGB white converts white to 203 nits, then premultiplies by 0.5 -> 101.5 nits
        let half = srgb_solid_to_hdr_nits([0.5, 0.5, 0.5, 0.5], 203.0, 1000.0);
        assert!((half[0] - 101.5).abs() < 0.1 && (half[3] - 0.5).abs() < 1e-5, "{half:?}");
    }

    #[test]
    fn night_light_matrix_is_identity_at_6500k_and_warms_blue_linearly() {
        assert_eq!(night_light_bt2020_matrix(6500), MAT3_IDENTITY);
        let warm = night_light_bt2020_matrix(3400);
        let white = mat3_vec(warm, [203.0, 203.0, 203.0]);
        assert!(white[0] > white[1] && white[1] > white[2] && white[2] > 0.0, "{white:?}");
    }
}

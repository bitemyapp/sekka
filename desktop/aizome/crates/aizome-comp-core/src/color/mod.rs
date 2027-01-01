//! Colour management and High Dynamic Range (HDR) support.
//!
//! Modelled after GNOME/Mutter's colour-state architecture:
//! - Every display carries [`OutputColorCapabilities`] (from EDID 1.4, CTA-861,
//!   DisplayID 1.3/2.0, and DRM connector properties) and live [`OutputColorState`].
//! - Every Wayland surface carries an optional [`ImageDescription`] (from
//!   `wp_color_management_v1`) and [`ColorRepresentation`] (from
//!   `wp_color_representation_v1`), double-buffered on `wl_surface.commit`.
//! - SDR outputs with only unmanaged sRGB surfaces run the existing single-pass
//!   fast path untouched.
//! - HDR outputs composite in linear BT.2020 cd/m² inside a persistent
//!   `GL_RGBA16F` intermediate buffer (Pass 1) and apply linear Night Light,
//!   gamut clamping, SMPTE ST 2084 PQ encoding, and 10-bit triangular-PDF
//!   dithering into the 10-bit scanout buffer (Pass 2), with zero-copy direct
//!   scanout for fullscreen matching PQ clients.
//! - Screenshots, screencopy, and SDR displays viewing HDR surfaces apply
//!   ITU-R BT.2390 hue-preserving tone mapping into sRGB.

pub mod drm_hdr;
pub mod edid;
pub mod math;
pub mod pipeline;

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use aizome_config::compositor::{DEFAULT_SDR_BRIGHTNESS, MAX_SDR_BRIGHTNESS, MIN_SDR_BRIGHTNESS};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{Cacheable, with_states};

/// Global monotonic non-zero identity counter for `wp_image_description_v1`.
static NEXT_IMAGE_DESC_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_image_desc_id() -> u64 {
    NEXT_IMAGE_DESC_ID.fetch_add(1, Ordering::Relaxed)
}

/// CIE 1931 xy chromaticity coordinates of red, green, blue primaries and white point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorPrimaries {
    pub r: [f32; 2],
    pub g: [f32; 2],
    pub b: [f32; 2],
    pub w: [f32; 2],
}

impl ColorPrimaries {
    /// Rec. ITU-R BT.709 / sRGB (D65).
    pub const SRGB: Self = Self { r: [0.64, 0.33], g: [0.30, 0.60], b: [0.15, 0.06], w: [0.3127, 0.3290] };
    /// Rec. ITU-R BT.470 System M (Illuminant C).
    pub const PAL_M: Self = Self { r: [0.67, 0.33], g: [0.21, 0.71], b: [0.14, 0.08], w: [0.310, 0.316] };
    /// Rec. ITU-R BT.601 625-line / PAL (D65).
    pub const PAL: Self = Self { r: [0.64, 0.33], g: [0.29, 0.60], b: [0.15, 0.06], w: [0.3127, 0.3290] };
    /// Rec. ITU-R BT.601 525-line / SMPTE 170M / NTSC (D65).
    pub const NTSC: Self = Self { r: [0.630, 0.340], g: [0.310, 0.595], b: [0.155, 0.070], w: [0.3127, 0.3290] };
    /// Generic film (Illuminant C).
    pub const GENERIC_FILM: Self = Self { r: [0.681, 0.319], g: [0.243, 0.692], b: [0.145, 0.049], w: [0.310, 0.316] };
    /// Rec. ITU-R BT.2020 / BT.2100 (D65).
    pub const BT2020: Self = Self { r: [0.708, 0.292], g: [0.170, 0.797], b: [0.131, 0.046], w: [0.3127, 0.3290] };
    /// CIE 1931 XYZ (Illuminant E).
    pub const CIE1931_XYZ: Self = Self { r: [1.0, 0.0], g: [0.0, 1.0], b: [0.0, 0.0], w: [1.0 / 3.0, 1.0 / 3.0] };
    /// SMPTE RP 431-2 DCI-P3 (theater white).
    pub const DCI_P3: Self = Self { r: [0.680, 0.320], g: [0.265, 0.690], b: [0.150, 0.060], w: [0.314, 0.351] };
    /// SMPTE EG 432-1 Display P3 (D65).
    pub const DISPLAY_P3: Self = Self { r: [0.680, 0.320], g: [0.265, 0.690], b: [0.150, 0.060], w: [0.3127, 0.3290] };
    /// Adobe RGB (1998) (D65).
    pub const ADOBE_RGB: Self = Self { r: [0.64, 0.33], g: [0.21, 0.71], b: [0.15, 0.06], w: [0.3127, 0.3290] };

    /// True if this is the special CIE 1931 XYZ coordinate set (where R/B have y = 0).
    pub fn is_cie1931_xyz(&self) -> bool {
        (self.r[0] - 1.0).abs() < 1e-4
            && self.r[1].abs() < 1e-4
            && self.g[0].abs() < 1e-4
            && (self.g[1] - 1.0).abs() < 1e-4
            && self.b[0].abs() < 1e-4
            && self.b[1].abs() < 1e-4
    }

    /// Validates that chromaticity coordinates are finite, physically plausible,
    /// and form a non-degenerate triangle with a usable white point.
    pub fn is_valid(&self) -> bool {
        let coords = [self.r[0], self.r[1], self.g[0], self.g[1], self.b[0], self.b[1], self.w[0], self.w[1]];
        if !coords.iter().all(|c| c.is_finite() && (-1.0..=2.0).contains(c)) {
            return false;
        }
        if self.w[1] <= 1e-4 || self.w[0] <= 1e-4 || (self.w[0] + self.w[1]) >= 0.9999 {
            return false;
        }
        if self.is_cie1931_xyz() {
            return true;
        }
        if self.r[1] <= 1e-4 || self.g[1] <= 1e-4 || self.b[1] <= 1e-4 {
            return false;
        }
        // Triangle area in xy space must be non-trivial.
        let area2 = ((self.g[0] - self.r[0]) * (self.b[1] - self.r[1])
            - (self.b[0] - self.r[0]) * (self.g[1] - self.r[1]))
            .abs();
        if area2 < 1e-3 {
            return false;
        }
        // Matrix inversion check ensures white point yields positive primary weights.
        math::rgb_to_xyz_matrix(self).is_some()
    }

    /// True if `self` matches `other` within a small floating-point tolerance.
    pub fn approx_eq(&self, other: &Self, eps: f32) -> bool {
        (self.r[0] - other.r[0]).abs() <= eps
            && (self.r[1] - other.r[1]).abs() <= eps
            && (self.g[0] - other.g[0]).abs() <= eps
            && (self.g[1] - other.g[1]).abs() <= eps
            && (self.b[0] - other.b[0]).abs() <= eps
            && (self.b[1] - other.b[1]).abs() <= eps
            && (self.w[0] - other.w[0]).abs() <= eps
            && (self.w[1] - other.w[1]).abs() <= eps
    }

    /// Converts from `wp_color_management_v1` 1/1,000,000 fixed-point integers.
    #[allow(clippy::too_many_arguments)]
    pub fn from_proto(r_x: i32, r_y: i32, g_x: i32, g_y: i32, b_x: i32, b_y: i32, w_x: i32, w_y: i32) -> Self {
        let s = 1e-6_f32;
        Self {
            r: [r_x as f32 * s, r_y as f32 * s],
            g: [g_x as f32 * s, g_y as f32 * s],
            b: [b_x as f32 * s, b_y as f32 * s],
            w: [w_x as f32 * s, w_y as f32 * s],
        }
    }

    /// Converts to `wp_color_management_v1` 1/1,000,000 fixed-point integers.
    pub fn to_proto(&self) -> (i32, i32, i32, i32, i32, i32, i32, i32) {
        let q = |v: f32| (v as f64 * 1_000_000.0).round() as i32;
        (q(self.r[0]), q(self.r[1]), q(self.g[0]), q(self.g[1]), q(self.b[0]), q(self.b[1]), q(self.w[0]), q(self.w[1]))
    }
}

/// Named primary sets from `wp_color_manager_v1::Primaries`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NamedPrimaries {
    Srgb,
    PalM,
    Pal,
    Ntsc,
    GenericFilm,
    Bt2020,
    Cie1931Xyz,
    DciP3,
    DisplayP3,
    AdobeRgb,
}

impl NamedPrimaries {
    pub fn primaries(self) -> ColorPrimaries {
        match self {
            Self::Srgb => ColorPrimaries::SRGB,
            Self::PalM => ColorPrimaries::PAL_M,
            Self::Pal => ColorPrimaries::PAL,
            Self::Ntsc => ColorPrimaries::NTSC,
            Self::GenericFilm => ColorPrimaries::GENERIC_FILM,
            Self::Bt2020 => ColorPrimaries::BT2020,
            Self::Cie1931Xyz => ColorPrimaries::CIE1931_XYZ,
            Self::DciP3 => ColorPrimaries::DCI_P3,
            Self::DisplayP3 => ColorPrimaries::DISPLAY_P3,
            Self::AdobeRgb => ColorPrimaries::ADOBE_RGB,
        }
    }
}

/// Electro-optical transfer function (EOTF) describing how buffer code values map to linear light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TransferFunction {
    /// Piecewise sRGB (IEC 61966-2-1) — `srgb` (v1) / `compound_power_2_4` (v2+).
    CompoundPower24,
    /// Extended-range piecewise sRGB (mirrors negative values, extends > 1.0).
    ExtSrgb,
    /// Pure power curve 2.2 (`gamma22`).
    Gamma22,
    /// Pure power curve 2.8 (`gamma28`).
    Gamma28,
    /// ITU-R BT.1886 (pure power 2.4).
    Bt1886,
    /// Extended optical linear (`ext_linear`: 1.0 = reference white, supports < 0 and > 1).
    ExtLinear,
    /// SMPTE ST 2084 Perceptual Quantizer (`st2084_pq`: [0, 1] -> [0, 10000] cd/m²).
    St2084Pq,
    /// ITU-R BT.2100 Hybrid Log-Gamma (`hlg`).
    Hlg,
    /// Arbitrary pure power curve with exponent in `[1.0, 10.0]` (`set_tf_power`).
    Power(f32),
}

impl TransferFunction {
    /// Default `(min_lum, max_lum, reference_lum)` in cd/m² per `wp_color_management_v1`.
    pub fn default_luminances(self) -> Luminances {
        match self {
            Self::St2084Pq => Luminances { min_lum: 0.005, max_lum: 10000.0, reference_lum: 203.0 },
            Self::Hlg => Luminances { min_lum: 0.005, max_lum: 1000.0, reference_lum: 203.0 },
            Self::ExtLinear => Luminances { min_lum: 0.0, max_lum: 10000.0, reference_lum: 80.0 },
            Self::CompoundPower24 | Self::ExtSrgb | Self::Gamma22 | Self::Gamma28 | Self::Bt1886 | Self::Power(_) => {
                Luminances { min_lum: 0.2, max_lum: 80.0, reference_lum: 80.0 }
            }
        }
    }

    /// True if this transfer function encodes HDR / extended dynamic range luminance directly.
    pub fn is_hdr_tf(self) -> bool {
        matches!(self, Self::St2084Pq | Self::Hlg | Self::ExtLinear)
    }
}

/// Primary colour volume luminance bounds in cd/m² (nits).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Luminances {
    pub min_lum: f32,
    pub max_lum: f32,
    pub reference_lum: f32,
}

/// Optional target/mastering colour volume metadata.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TargetVolume {
    pub primaries: Option<ColorPrimaries>,
    pub min_lum: Option<f32>,
    pub max_lum: Option<f32>,
    pub max_cll: Option<f32>,
    pub max_fall: Option<f32>,
}

/// Wayland `wp_color_manager_v1::RenderIntent`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RenderingIntent {
    #[default]
    Perceptual,
    Relative,
    Saturation,
    Absolute,
    RelativeBpc,
    AbsoluteNoAdaptation,
}

/// A complete parametric image description (for a surface or an output).
#[derive(Clone, Debug, PartialEq)]
pub struct ImageDescription {
    /// Non-zero unique identifier for protocol identity events.
    pub id: u64,
    pub primaries: ColorPrimaries,
    pub primaries_named: Option<NamedPrimaries>,
    pub tf: TransferFunction,
    pub luminances: Luminances,
    pub target: TargetVolume,
}

impl ImageDescription {
    /// Standard unmanaged sRGB (BT.709, compound_power_2_4, 0.2..80 cd/m²).
    pub fn srgb() -> Self {
        Self {
            id: next_image_desc_id(),
            primaries: ColorPrimaries::SRGB,
            primaries_named: Some(NamedPrimaries::Srgb),
            tf: TransferFunction::CompoundPower24,
            luminances: TransferFunction::CompoundPower24.default_luminances(),
            target: TargetVolume::default(),
        }
    }

    /// Windows scRGB (`create_windows_scrgb`): sRGB primaries, extended linear,
    /// reference 80 cd/m², max 10000 cd/m², BT.2020 mastering primaries.
    pub fn windows_scrgb() -> Self {
        Self {
            id: next_image_desc_id(),
            primaries: ColorPrimaries::SRGB,
            primaries_named: Some(NamedPrimaries::Srgb),
            tf: TransferFunction::ExtLinear,
            luminances: Luminances { min_lum: 0.0, max_lum: 10000.0, reference_lum: 80.0 },
            target: TargetVolume {
                primaries: Some(ColorPrimaries::BT2020),
                min_lum: Some(0.0),
                max_lum: Some(10000.0),
                max_cll: None,
                max_fall: None,
            },
        }
    }

    /// Windows BT.2100 PQ (`create_windows_bt2100`, protocol v3).
    pub fn windows_bt2100() -> Self {
        Self {
            id: next_image_desc_id(),
            primaries: ColorPrimaries::BT2020,
            primaries_named: Some(NamedPrimaries::Bt2020),
            tf: TransferFunction::St2084Pq,
            luminances: Luminances { min_lum: 0.005, max_lum: 10000.0, reference_lum: 203.0 },
            target: TargetVolume {
                primaries: Some(ColorPrimaries::BT2020),
                min_lum: Some(0.005),
                max_lum: Some(10000.0),
                max_cll: None,
                max_fall: None,
            },
        }
    }

    /// True if this description is effectively identical to default sRGB (can use
    /// the zero-overhead SDR fast path when the output is also SDR).
    pub fn is_default_srgb(&self) -> bool {
        matches!(self.tf, TransferFunction::CompoundPower24 | TransferFunction::Gamma22)
            && self.primaries.approx_eq(&ColorPrimaries::SRGB, 1e-3)
            && self.luminances.max_lum <= self.luminances.reference_lum * 1.05
    }

    /// True if this image description represents HDR content (extended luminance range).
    pub fn is_hdr(&self) -> bool {
        self.tf.is_hdr_tf() || self.luminances.max_lum > self.luminances.reference_lum * 1.5
    }

    /// Effective peak luminance (cd/m²) for tone mapping: prefers `max_cll`,
    /// then `target.max_lum`, then `luminances.max_lum`.
    pub fn effective_max_luminance(&self) -> f32 {
        if let Some(cll) = self.target.max_cll.filter(|v| v.is_finite() && *v > 0.0) {
            return cll.clamp(1.0, 10000.0);
        }
        if let Some(ml) = self.target.max_lum.filter(|v| v.is_finite() && *v > 0.0) {
            return ml.clamp(1.0, 10000.0);
        }
        self.luminances.max_lum.clamp(1.0, 10000.0)
    }

    /// Builds the image description advertising an output's current color state.
    pub fn for_output(state: &OutputColorState) -> Self {
        let caps = &state.capabilities;
        if state.hdr {
            let max_lum = caps.max_luminance.clamp(100.0, 10000.0);
            let min_lum = caps.min_luminance.clamp(0.0001, 10.0);
            let max_fall = caps.max_fall.clamp(min_lum.max(1.0), max_lum);
            let ref_lum = state.effective_sdr_brightness() as f32;
            Self {
                id: state.version_id,
                primaries: ColorPrimaries::BT2020,
                primaries_named: Some(NamedPrimaries::Bt2020),
                tf: TransferFunction::St2084Pq,
                luminances: Luminances { min_lum, max_lum, reference_lum: ref_lum },
                target: TargetVolume {
                    primaries: Some(caps.primaries),
                    min_lum: Some(min_lum),
                    max_lum: Some(max_lum),
                    max_cll: Some(max_lum),
                    max_fall: Some(max_fall),
                },
            }
        } else {
            Self {
                id: state.version_id,
                primaries: ColorPrimaries::SRGB,
                primaries_named: Some(NamedPrimaries::Srgb),
                tf: TransferFunction::CompoundPower24,
                luminances: TransferFunction::CompoundPower24.default_luminances(),
                target: TargetVolume {
                    primaries: Some(caps.primaries),
                    min_lum: Some(0.2),
                    max_lum: Some(80.0),
                    max_cll: None,
                    max_fall: None,
                },
            }
        }
    }
}

/// Alpha premultiplication mode from `wp_color_representation_v1`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AlphaMode {
    /// Premultiplied in electrical (non-linear) signal space (Wayland default).
    #[default]
    PremultipliedElectrical,
    /// Premultiplied in optical (linear) light space.
    PremultipliedOptical,
    /// Straight (unpremultiplied) alpha.
    Straight,
}

/// Matrix coefficients from `wp_color_representation_v1`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum YcbcrCoefficients {
    #[default]
    Identity,
    Bt709,
    Bt601,
    Bt2020,
}

/// Value range from `wp_color_representation_v1`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum YcbcrRange {
    #[default]
    Full,
    Limited,
}

/// Chroma siting from `wp_color_representation_v1`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ChromaLocation {
    #[default]
    None,
    Type0,
    Type1,
    Type2,
    Type3,
    Type4,
    Type5,
}

/// Surface colour representation (double-buffered on `wl_surface.commit`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ColorRepresentation {
    pub alpha_mode: AlphaMode,
    pub coefficients: YcbcrCoefficients,
    pub range: YcbcrRange,
    pub chroma_location: ChromaLocation,
}

impl ColorRepresentation {
    pub fn is_default(&self) -> bool {
        self.alpha_mode == AlphaMode::PremultipliedElectrical
            && self.coefficients == YcbcrCoefficients::Identity
            && self.range == YcbcrRange::Full
    }
}

/// Surface colour management state (double-buffered via smithay's `CachedState`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SurfaceColorCached {
    pub description: Option<ImageDescription>,
    pub intent: RenderingIntent,
    pub representation: ColorRepresentation,
    /// Monotonic counter bumped whenever color state commits a change.
    pub generation: u64,
    /// Stable element ID refreshed whenever colour metadata changes so
    /// `OutputDamageTracker` redraws metadata-only commits while preserving
    /// exact partial buffer damage on subsequent frames.
    pub color_elem_id: Option<smithay::backend::renderer::element::Id>,
}

impl Cacheable for SurfaceColorCached {
    fn commit(&mut self, _dh: &smithay::reexports::wayland_server::DisplayHandle) -> Self {
        self.clone()
    }

    fn merge_into(self, into: &mut Self, _dh: &smithay::reexports::wayland_server::DisplayHandle) {
        let changed = into.description != self.description
            || into.intent != self.intent
            || into.representation != self.representation;
        into.description = self.description;
        into.intent = self.intent;
        into.representation = self.representation;
        if changed {
            into.generation = into.generation.wrapping_add(1);
            into.color_elem_id = Some(smithay::backend::renderer::element::Id::new());
        }
    }
}

/// Reads the current committed colour state of `surface`.
pub fn surface_color_state(surface: &WlSurface) -> SurfaceColorCached {
    with_states(surface, |states| states.cached_state.get::<SurfaceColorCached>().current().clone())
}

/// Static display colour capabilities parsed from EDID/DisplayID + DRM properties.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputColorCapabilities {
    /// True if the backend, GPU, driver properties, and display support HDR.
    pub hdr_supported: bool,
    /// True if EDID advertises SMPTE ST 2084 PQ EOTF.
    pub edid_hdr: bool,
    pub bt2020_rgb: bool,
    pub bt2020_ycc: bool,
    pub dci_p3: bool,
    /// Native panel chromaticity primaries (sanitized).
    pub primaries: ColorPrimaries,
    /// Peak luminance in cd/m² (sanitized).
    pub max_luminance: f32,
    /// Maximum full-frame average luminance in cd/m² (sanitized).
    pub max_fall: f32,
    /// Minimum black luminance in cd/m² (sanitized).
    pub min_luminance: f32,
    pub is_laptop_panel: bool,
}

impl Default for OutputColorCapabilities {
    fn default() -> Self {
        Self {
            hdr_supported: false,
            edid_hdr: false,
            bt2020_rgb: false,
            bt2020_ycc: false,
            dci_p3: false,
            primaries: ColorPrimaries::SRGB,
            max_luminance: 80.0,
            max_fall: 80.0,
            min_luminance: 0.2,
            is_laptop_panel: false,
        }
    }
}

impl OutputColorCapabilities {
    /// Default capabilities for a virtual HDR-capable headless GLES output
    /// (models a 1000 cd/m² OLED panel, e.g. for testing and benchmarks).
    pub fn headless_hdr() -> Self {
        Self {
            hdr_supported: true,
            edid_hdr: true,
            bt2020_rgb: true,
            bt2020_ycc: false,
            dci_p3: true,
            primaries: ColorPrimaries::DISPLAY_P3,
            max_luminance: 1000.0,
            max_fall: 250.0,
            min_luminance: 0.0005,
            is_laptop_panel: false,
        }
    }
}

/// Live colour state of an output, kept inside `OutputState` and mirrored in
/// `Output`'s user_data for protocol lookups.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputColorState {
    pub capabilities: OutputColorCapabilities,
    pub hdr: bool,
    pub sdr_brightness: u32,
    /// Monotonic identity for `wp_color_management_output_v1` / `preferred_changed2`.
    pub version_id: u64,
}

impl Default for OutputColorState {
    fn default() -> Self {
        Self {
            capabilities: OutputColorCapabilities::default(),
            hdr: false,
            sdr_brightness: DEFAULT_SDR_BRIGHTNESS,
            version_id: next_image_desc_id(),
        }
    }
}

impl OutputColorState {
    pub fn new(capabilities: OutputColorCapabilities) -> Self {
        Self { capabilities, hdr: false, sdr_brightness: DEFAULT_SDR_BRIGHTNESS, version_id: next_image_desc_id() }
    }

    /// Effective SDR reference white in cd/m², clamped to the display's peak luminance.
    pub fn effective_sdr_brightness(&self) -> u32 {
        let cap = if self.hdr {
            (self.capabilities.max_luminance.round() as u32).clamp(MIN_SDR_BRIGHTNESS, MAX_SDR_BRIGHTNESS)
        } else {
            MAX_SDR_BRIGHTNESS
        };
        self.sdr_brightness.clamp(MIN_SDR_BRIGHTNESS, cap)
    }

    /// Bumps the protocol version ID when output colour state changes.
    pub fn bump_version(&mut self) {
        self.version_id = next_image_desc_id();
    }

    /// Returns the output's current `ImageDescription`.
    pub fn image_description(&self) -> ImageDescription {
        ImageDescription::for_output(self)
    }
}

/// Shared mutex holder attached to an `Output`'s `user_data` so protocol
/// handlers can read the live colour state without touching `State::az.out`.
pub struct OutputColorData(pub Mutex<OutputColorState>);

impl OutputColorData {
    pub fn get(output: &smithay::output::Output) -> OutputColorState {
        output.user_data().get::<Self>().map(|d| d.0.lock().unwrap().clone()).unwrap_or_default()
    }

    pub fn set(output: &smithay::output::Output, state: OutputColorState) {
        if let Some(d) = output.user_data().get::<Self>() {
            *d.0.lock().unwrap() = state;
        } else {
            output.user_data().insert_if_missing_threadsafe(|| Self(Mutex::new(state)));
        }
    }
}

//! Full EDID 1.4, CTA-861, and DisplayID 1.3/2.0 colour & HDR metadata parser.
//!
//! Real monitors and laptops advertise HDR across several incompatible formats:
//! - Desktop DP/HDMI monitors & TVs: CTA-861 extension block (`0x02`) with
//!   Colorimetry (`0x05`) and HDR Static Metadata (`0x06`) data blocks.
//! - Modern OLED laptops (Samsung ATNA, BOE, etc.) and DP 2.x panels:
//!   DisplayID 1.3/2.0 extension block (`0x70`) containing a CTA-861 container
//!   (`0x81`) and/or DisplayID 2.0 Display Parameters (`0x21`) with 12-bit
//!   primaries and binary16 luminance fields.
//! - TVs and budget monitors frequently omit optional luminance bytes, report
//!   zeroes, or report `max_fall > max_lum`. We sanitize all values using the
//!   same heuristics as GNOME/Mutter and Linux `drm_edid.c` so HDR works
//!   cleanly across monitors instead of clipping or washing out.

use super::ColorPrimaries;

/// Fallback peak luminance (cd/m²) when EDID advertises PQ HDR but omits or
/// zeroes the luminance bytes (common on HDMI TVs and DisplayHDR 400/500 panels).
pub const FALLBACK_HDR_MAX_LUMINANCE: f32 = 500.0;
/// Fallback full-frame average luminance upper cap when missing from EDID.
pub const FALLBACK_HDR_MAX_FALL: f32 = 400.0;
/// Fallback minimum luminance (cd/m²) when EDID omits it.
pub const FALLBACK_HDR_MIN_LUMINANCE: f32 = 0.005;

/// Parsed EDID identity, native colour primaries, and HDR metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct EdidInfo {
    pub make: String,
    pub model: String,
    pub serial: String,
    /// Digital colour depth from base block byte 20 (6, 8, 10, 12, 14, 16), if known.
    pub bpc: Option<u8>,
    /// Native display chromaticity primaries (sanitized).
    pub primaries: ColorPrimaries,
    /// True if DisplayID 2.0 supplied 12-bit primaries (preferred over EDID 1.4 10-bit).
    pub has_displayid_primaries: bool,
    /// CTA-861 Colorimetry flags.
    pub bt2020_rgb: bool,
    pub bt2020_ycc: bool,
    pub bt2020_cycc: bool,
    pub dci_p3: bool,
    /// HDR Static Metadata EOTF flags.
    pub eotf_sdr: bool,
    pub eotf_hdr_traditional: bool,
    pub eotf_pq: bool,
    pub eotf_hlg: bool,
    /// Static Metadata Type 1 supported.
    pub static_metadata_type1: bool,
    /// Sanitized luminances (cd/m²).
    pub max_luminance: Option<f32>,
    pub max_fall: Option<f32>,
    pub min_luminance: Option<f32>,
}

impl Default for EdidInfo {
    fn default() -> Self {
        Self {
            make: "Unknown".into(),
            model: "Unknown".into(),
            serial: String::new(),
            bpc: None,
            primaries: ColorPrimaries::SRGB,
            has_displayid_primaries: false,
            bt2020_rgb: false,
            bt2020_ycc: false,
            bt2020_cycc: false,
            dci_p3: false,
            eotf_sdr: true,
            eotf_hdr_traditional: false,
            eotf_pq: false,
            eotf_hlg: false,
            static_metadata_type1: false,
            max_luminance: None,
            max_fall: None,
            min_luminance: None,
        }
    }
}

impl EdidInfo {
    /// True if the EDID advertises SMPTE ST 2084 PQ HDR support.
    pub fn supports_hdr_pq(&self) -> bool {
        self.eotf_pq
    }

    /// Returns sanitized `(min_lum, max_lum, max_fall)` in cd/m² suitable for
    /// DRM `HDR_OUTPUT_METADATA` and Wayland `wp_color_management_v1`.
    pub fn sanitized_hdr_luminances(&self) -> (f32, f32, f32) {
        let max_lum = self
            .max_luminance
            .filter(|v| v.is_finite() && (100.0..=10000.0).contains(v))
            .unwrap_or(FALLBACK_HDR_MAX_LUMINANCE);
        let max_fall = self
            .max_fall
            .filter(|v| v.is_finite() && *v >= 10.0 && *v <= max_lum)
            .unwrap_or_else(|| max_lum.min(FALLBACK_HDR_MAX_FALL));
        let min_lum = self
            .min_luminance
            .filter(|v| v.is_finite() && *v >= 0.0001 && *v <= 10.0 && *v < max_lum * 0.5)
            .unwrap_or(FALLBACK_HDR_MIN_LUMINANCE);
        (min_lum, max_lum, max_fall)
    }
}

/// Parses an EDID blob (base block + all 128-byte CTA-861 and DisplayID extensions).
/// Returns `None` only if the base block header is missing or invalid.
pub fn parse_edid_full(e: &[u8]) -> Option<EdidInfo> {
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

    // Digital input colour bit depth (EDID 1.4 byte 20: bit 7 = digital, bits 6..4 = depth).
    let bpc = if (e[20] & 0x80) != 0 {
        match (e[20] >> 4) & 0x07 {
            1 => Some(6),
            2 => Some(8),
            3 => Some(10),
            4 => Some(12),
            5 => Some(14),
            6 => Some(16),
            _ => None,
        }
    } else {
        None
    };

    // Base block 10-bit CIE 1931 xy primaries (bytes 25..34).
    let base_primaries = parse_edid_base_primaries(&e[25..35]);
    let primaries = if base_primaries.is_valid() { base_primaries } else { ColorPrimaries::SRGB };

    let mut info = EdidInfo { make, model, serial, bpc, primaries, ..EdidInfo::default() };

    let declared_exts = e[126] as usize;
    let avail_exts = (e.len() / 128).saturating_sub(1);
    let ext_count = declared_exts.min(avail_exts);

    for i in 0..ext_count {
        let block = &e[(i + 1) * 128..(i + 2) * 128];
        match block[0] {
            0x02 => parse_cta861_extension(block, &mut info),
            0x70 => parse_displayid_extension(block, &mut info),
            _ => {}
        }
    }

    // If the base block had garbage primaries and no DisplayID replaced them,
    // fall back to BT.2020 for BT.2020/HDR monitors or sRGB otherwise.
    if !info.primaries.is_valid() {
        info.primaries = if info.bt2020_rgb || info.bt2020_ycc || info.eotf_pq {
            ColorPrimaries::BT2020
        } else {
            ColorPrimaries::SRGB
        };
    }

    Some(info)
}

/// Decodes the 10-bit chromaticity coordinates from EDID bytes 25..35.
fn parse_edid_base_primaries(b: &[u8]) -> ColorPrimaries {
    let rg_low = b[0];
    let bw_low = b[1];
    let coord = |hi: u8, lo_bits: u8| -> f32 { (((hi as u16) << 2) | ((lo_bits & 0x03) as u16)) as f32 / 1024.0 };
    ColorPrimaries {
        r: [coord(b[2], rg_low >> 6), coord(b[3], rg_low >> 4)],
        g: [coord(b[4], rg_low >> 2), coord(b[5], rg_low)],
        b: [coord(b[6], bw_low >> 6), coord(b[7], bw_low >> 4)],
        w: [coord(b[8], bw_low >> 2), coord(b[9], bw_low)],
    }
}

/// Parses a 128-byte CTA-861 extension block (`tag == 0x02`).
fn parse_cta861_extension(block: &[u8], info: &mut EdidInfo) {
    if block.len() < 128 || block[0] != 0x02 {
        return;
    }
    let dtd_offset = block[2] as usize;
    if dtd_offset <= 4 || dtd_offset > 127 {
        return;
    }
    parse_cta_data_blocks(&block[4..dtd_offset], info);
}

/// Parses a sequence of CTA-861 Data Block Collection entries.
/// Used both for top-level CTA-861 extension blocks (`0x02`) and for
/// DisplayID CTA-861 container blocks (`0x81`).
fn parse_cta_data_blocks(data: &[u8], info: &mut EdidInfo) {
    let mut pos = 0;
    while pos < data.len() {
        let header = data[pos];
        let tag = (header >> 5) & 0x07;
        let len = (header & 0x1f) as usize;
        pos += 1;
        if pos + len > data.len() {
            break;
        }
        let payload = &data[pos..pos + len];
        pos += len;

        // Extended Tag Code (tag == 7): first payload byte is extended tag.
        if tag == 7 && !payload.is_empty() {
            match payload[0] {
                // Colorimetry Data Block (CTA-861-G section 7.5.5)
                0x05 if payload.len() >= 2 => {
                    let c0 = payload[1];
                    info.bt2020_cycc |= (c0 & (1 << 5)) != 0;
                    info.bt2020_ycc |= (c0 & (1 << 6)) != 0;
                    info.bt2020_rgb |= (c0 & (1 << 7)) != 0;
                    if payload.len() >= 3 {
                        let c1 = payload[2];
                        // Bit 7 = DCI-P3 (CTA-861-G / H).
                        info.dci_p3 |= (c1 & (1 << 7)) != 0;
                    }
                }
                // HDR Static Metadata Data Block (CTA-861-G section 7.5.13)
                0x06 if payload.len() >= 3 => {
                    let eotf = payload[1];
                    let sm = payload[2];
                    info.eotf_sdr |= (eotf & (1 << 0)) != 0;
                    info.eotf_hdr_traditional |= (eotf & (1 << 1)) != 0;
                    info.eotf_pq |= (eotf & (1 << 2)) != 0;
                    info.eotf_hlg |= (eotf & (1 << 3)) != 0;
                    info.static_metadata_type1 |= (sm & (1 << 0)) != 0;

                    if payload.len() >= 4 && payload[3] > 0 {
                        let max_lum = 50.0 * 2.0_f64.powf(payload[3] as f64 / 32.0);
                        info.max_luminance = Some(max_lum as f32);
                    }
                    if payload.len() >= 5 && payload[4] > 0 {
                        let max_fall = 50.0 * 2.0_f64.powf(payload[4] as f64 / 32.0);
                        info.max_fall = Some(max_fall as f32);
                    }
                    if payload.len() >= 6 {
                        if payload[5] == 0 {
                            // Explicit 0 byte on OLED panels indicates near-zero black level.
                            info.min_luminance = Some(0.0001);
                        } else if let Some(max_lum) = info.max_luminance {
                            let ratio = payload[5] as f64 / 255.0;
                            let min_lum = max_lum as f64 * ratio * ratio / 100.0;
                            info.min_luminance = Some((min_lum as f32).max(0.0001));
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// Parses a 128-byte DisplayID 1.3 or 2.0 extension block (`tag == 0x70`).
fn parse_displayid_extension(block: &[u8], info: &mut EdidInfo) {
    if block.len() < 128 || block[0] != 0x70 {
        return;
    }
    let mut offset = 1usize;
    // A 128-byte extension block may hold one or more DisplayID sections (usually 1).
    while offset + 5 <= 127 {
        let ver_rev = block[offset];
        let version = ver_rev >> 4;
        if version != 1 && version != 2 {
            break;
        }
        let section_len = block[offset + 1] as usize;
        // Header is 4 bytes (ver_rev, len, prod_type, ext_count), followed by
        // `section_len` payload bytes and 1 checksum byte.
        let payload_start = offset + 4;
        let payload_end = (payload_start + section_len).min(126);
        if payload_start >= payload_end {
            break;
        }

        let mut pos = payload_start;
        while pos + 3 <= payload_end {
            let db_tag = block[pos];
            let _db_rev = block[pos + 1];
            let db_len = block[pos + 2] as usize;
            let db_start = pos + 3;
            let db_end = db_start + db_len;
            if db_end > payload_end {
                break;
            }
            let payload = &block[db_start..db_end];
            match db_tag {
                // CTA-861 Data Block Container inside DisplayID (modern laptop OLEDs & DP 2.x)
                0x81 => parse_cta_data_blocks(payload, info),
                // DisplayID 2.0 Display Parameters Data Block (0x21):
                // 12-bit primaries (bytes 12..23) and binary16 luminance (bytes 24..29)
                0x21 if version == 2 && payload.len() >= 29 => {
                    parse_displayid2_display_params(payload, info);
                }
                _ => {}
            }
            pos = db_end;
        }

        offset = payload_end + 1;
    }
}

/// Parses DisplayID 2.0 Display Parameters Data Block (`tag == 0x21`, 29+ bytes).
fn parse_displayid2_display_params(p: &[u8], info: &mut EdidInfo) {
    // Bytes 11..23 contain four packed 12-bit (x, y) chromaticity pairs (3 bytes each):
    // Red (11..14), Green (14..17), Blue (17..20), White (20..23).
    let decode_xy = |b: &[u8]| -> [f32; 2] {
        let x = (b[0] as u16) | (((b[1] & 0x0f) as u16) << 8);
        let y = ((b[1] >> 4) as u16) | ((b[2] as u16) << 4);
        [x as f32 / 4095.0, y as f32 / 4095.0]
    };
    let prim = ColorPrimaries {
        r: decode_xy(&p[11..14]),
        g: decode_xy(&p[14..17]),
        b: decode_xy(&p[17..20]),
        w: decode_xy(&p[20..23]),
    };
    if prim.is_valid() {
        info.primaries = prim;
        info.has_displayid_primaries = true;
    }
    // Bytes 23..29 contain IEEE 754 binary16 (little-endian) luminances:
    // native max full-frame (23..25), native max 10% (25..27), native min (27..29).
    let full_lum = f16_to_f32(u16::from_le_bytes([p[23], p[24]]));
    let peak_lum = f16_to_f32(u16::from_le_bytes([p[25], p[26]]));
    let min_lum = f16_to_f32(u16::from_le_bytes([p[27], p[28]]));
    if info.max_luminance.is_none() && peak_lum.is_finite() && (50.0..=10000.0).contains(&peak_lum) {
        info.max_luminance = Some(peak_lum);
    }
    if info.max_fall.is_none() && full_lum.is_finite() && (10.0..=10000.0).contains(&full_lum) {
        info.max_fall = Some(full_lum);
    }
    if info.min_luminance.is_none() && min_lum.is_finite() && (0.0001..=10.0).contains(&min_lum) {
        info.min_luminance = Some(min_lum);
    }
}

/// Decodes an IEEE 754 binary16 half-precision float to `f32`.
fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) as u32) << 31;
    let exp = ((bits >> 10) & 0x1f) as i32;
    let frac = (bits & 0x03ff) as u32;
    if exp == 0 {
        if frac == 0 {
            f32::from_bits(sign)
        } else {
            // Subnormal: (-1)^s * 2^-14 * (frac / 2^10)
            let val = (frac as f32) * (2.0_f32).powi(-24);
            if sign != 0 { -val } else { val }
        }
    } else if exp == 31 {
        if frac == 0 { if sign != 0 { f32::NEG_INFINITY } else { f32::INFINITY } } else { f32::NAN }
    } else {
        let f_exp = ((exp - 15 + 127) as u32) << 23;
        f32::from_bits(sign | f_exp | (frac << 13))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_edid(ext_count: u8) -> Vec<u8> {
        let mut e = vec![0u8; 128];
        e[0..8].copy_from_slice(&[0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]);
        // Manufacturer "AUS" (A=1, U=21, S=19)
        let mfg: u16 = (1 << 10) | (21 << 5) | 19;
        e[8..10].copy_from_slice(&mfg.to_be_bytes());
        // Digital 10-bit input (bit 7 = 1, bits 6..4 = 3 => 10 bpc)
        e[20] = 0xb5;
        // sRGB primaries (r=0.64,0.33 g=0.30,0.60 b=0.15,0.06 w=0.3127,0.3290)
        // Encoded as 10-bit floor(v * 1024):
        let q = |v: f32| (v * 1024.0).round() as u16;
        let (rx, ry) = (q(0.64), q(0.33));
        let (gx, gy) = (q(0.30), q(0.60));
        let (bx, by) = (q(0.15), q(0.06));
        let (wx, wy) = (q(0.3127), q(0.3290));
        e[25] = (((rx & 3) << 6) | ((ry & 3) << 4) | ((gx & 3) << 2) | (gy & 3)) as u8;
        e[26] = (((bx & 3) << 6) | ((by & 3) << 4) | ((wx & 3) << 2) | (wy & 3)) as u8;
        e[27] = (rx >> 2) as u8;
        e[28] = (ry >> 2) as u8;
        e[29] = (gx >> 2) as u8;
        e[30] = (gy >> 2) as u8;
        e[31] = (bx >> 2) as u8;
        e[32] = (by >> 2) as u8;
        e[33] = (wx >> 2) as u8;
        e[34] = (wy >> 2) as u8;
        // Monitor name descriptor "PG27UCDM"
        e[54..59].copy_from_slice(&[0, 0, 0, 0xfc, 0]);
        e[59..68].copy_from_slice(b"PG27UCDM\n");
        e[126] = ext_count;
        e
    }

    fn cta_ext(data_blocks: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; 128];
        b[0] = 0x02;
        b[1] = 0x03;
        b[2] = (4 + data_blocks.len()) as u8;
        b[4..4 + data_blocks.len()].copy_from_slice(data_blocks);
        b
    }

    #[test]
    fn parses_real_pg27ucdm_cta_hdr_metadata() {
        let mut e = base_edid(1);
        // Exact CTA-861 data blocks from an ASUS PG27UCDM QD-OLED monitor:
        // Colorimetry: e3 05 c3 01 (bt2020_rgb + bt2020_ycc)
        // HDR Static Metadata: e6 06 05 01 8b 4d 01 (SDR+PQ, Type 1, max=0x8b, fall=0x4d, min=0x01)
        e.extend_from_slice(&cta_ext(&[0xe3, 0x05, 0xc3, 0x01, 0xe6, 0x06, 0x05, 0x01, 0x8b, 0x4d, 0x01]));
        let info = parse_edid_full(&e).unwrap();
        assert_eq!(info.make, "AUS");
        assert_eq!(info.model, "PG27UCDM");
        assert_eq!(info.bpc, Some(10));
        assert!(info.bt2020_rgb);
        assert!(info.bt2020_ycc);
        assert!(info.supports_hdr_pq());
        assert!(info.static_metadata_type1);
        let (min_l, max_l, max_f) = info.sanitized_hdr_luminances();
        assert!((max_l - 1015.4).abs() < 1.0, "max_lum={max_l}");
        assert!((max_f - 265.1).abs() < 1.0, "max_fall={max_f}");
        assert!((min_l - 0.000156).abs() < 0.0001, "min_lum={min_l}");
    }

    #[test]
    fn parses_displayid2_laptop_oled_with_cta_container_and_12bit_primaries() {
        let mut e = base_edid(1);
        let mut did = vec![0u8; 128];
        did[0] = 0x70; // DisplayID extension
        did[1] = 0x20; // DisplayID 2.0
        // Section payload:
        // 1) Block 0x81 (CTA-861 container) containing HDR Static Metadata (PQ + HLG) + Colorimetry (BT2020_RGB + DCI-P3)
        let cta_inner = [0xe3, 0x05, 0x80, 0x80, 0xe4, 0x06, 0x0d, 0x01, 0x00]; // max_lum=0 -> falls back to DisplayID 2.0!
        // 2) Block 0x21 (Display Parameters, 29 bytes) with Display-P3 12-bit primaries & 600 cd/m² peak
        let mut dp = vec![0u8; 29];
        let pack_xy = |x: f32, y: f32| -> [u8; 3] {
            let xi = (x * 4095.0).round() as u16;
            let yi = (y * 4095.0).round() as u16;
            [(xi & 0xff) as u8, ((xi >> 8) as u8 & 0x0f) | (((yi & 0x0f) as u8) << 4), (yi >> 4) as u8]
        };
        dp[11..14].copy_from_slice(&pack_xy(0.680, 0.320));
        dp[14..17].copy_from_slice(&pack_xy(0.265, 0.690));
        dp[17..20].copy_from_slice(&pack_xy(0.150, 0.060));
        dp[20..23].copy_from_slice(&pack_xy(0.3127, 0.3290));
        // IEEE 754 binary16: 400.0 = 0x5e40, 600.0 = 0x60b0, 0.0005 ~= 0x0c19
        dp[23..25].copy_from_slice(&0x5e40u16.to_le_bytes()); // full-frame 400 cd/m²
        dp[25..27].copy_from_slice(&0x60b0u16.to_le_bytes()); // peak 600 cd/m²
        dp[27..29].copy_from_slice(&0x0c19u16.to_le_bytes()); // min ~0.0005 cd/m²

        let mut payload = Vec::new();
        payload.extend_from_slice(&[0x81, 0x00, cta_inner.len() as u8]);
        payload.extend_from_slice(&cta_inner);
        payload.extend_from_slice(&[0x21, 0x00, dp.len() as u8]);
        payload.extend_from_slice(&dp);

        did[2] = payload.len() as u8;
        did[3] = 0x00;
        did[4] = 0x00;
        did[5..5 + payload.len()].copy_from_slice(&payload);
        e.extend_from_slice(&did);

        let info = parse_edid_full(&e).unwrap();
        assert!(info.supports_hdr_pq());
        assert!(info.eotf_hlg);
        assert!(info.bt2020_rgb);
        assert!(info.dci_p3);
        assert!(info.has_displayid_primaries);
        assert!(info.primaries.approx_eq(&ColorPrimaries::DISPLAY_P3, 0.002));
        let (min_l, max_l, max_f) = info.sanitized_hdr_luminances();
        assert!((max_l - 600.0).abs() < 1.0, "max_l={max_l}");
        assert!((max_f - 400.0).abs() < 1.0, "max_f={max_f}");
        assert!(min_l > 0.0001 && min_l < 0.002, "min_l={min_l}");
    }

    #[test]
    fn sanitizes_missing_and_corrupt_tv_hdr_luminances() {
        // HDMI TV advertising BT2020_YCC only and a short 3-byte HDR Static Metadata block (no luminance bytes)
        let mut e = base_edid(1);
        e.extend_from_slice(&cta_ext(&[0xe3, 0x05, 0x40, 0x00, 0xe3, 0x06, 0x05, 0x01]));
        let info = parse_edid_full(&e).unwrap();
        assert!(info.supports_hdr_pq());
        assert!(!info.bt2020_rgb && info.bt2020_ycc);
        let (min_l, max_l, max_f) = info.sanitized_hdr_luminances();
        assert_eq!(max_l, FALLBACK_HDR_MAX_LUMINANCE);
        assert_eq!(max_f, FALLBACK_HDR_MAX_FALL);
        assert_eq!(min_l, FALLBACK_HDR_MIN_LUMINANCE);

        // Corrupt EDID where max_fall > max_lum and min_lum is absurdly huge
        let mut bad = info;
        bad.max_luminance = Some(400.0);
        bad.max_fall = Some(900.0);
        bad.min_luminance = Some(300.0);
        let (min_l, max_l, max_f) = bad.sanitized_hdr_luminances();
        assert_eq!(max_l, 400.0);
        assert_eq!(max_f, 400.0);
        assert_eq!(min_l, FALLBACK_HDR_MIN_LUMINANCE);
    }

    #[test]
    fn sdr_only_edid_reports_no_hdr() {
        let e = base_edid(0);
        let info = parse_edid_full(&e).unwrap();
        assert!(!info.supports_hdr_pq());
        assert!(!info.bt2020_rgb);
        assert!(info.primaries.approx_eq(&ColorPrimaries::SRGB, 0.003));
        assert!(parse_edid_full(&[0u8; 64]).is_none());
    }
}

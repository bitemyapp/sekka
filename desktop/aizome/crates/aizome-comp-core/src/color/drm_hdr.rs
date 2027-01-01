//! DRM/KMS HDR connector probing and atomic property programming.
//!
//! Handles the wide variety of real-world GPUs, drivers, and displays:
//! - AMD (`amdgpu`), Intel (`i915` / `xe`), NVIDIA (`nvidia-drm` / `nouveau`),
//!   and ARM/SoC KMS drivers.
//! - External DP/HDMI monitors and TVs (`Colorspace`: `BT2020_RGB`,
//!   `RGB_Wide_Fixed`, `RGB_Wide_Gamut_Fixed_Point`, or `BT2020_YCC`).
//! - Laptop internal OLED/MiniLED eDP panels where `HDR_OUTPUT_METADATA` is
//!   exposed (via eDP Aux HDR) without a `Colorspace` enum property.
//! - Drivers that omit `max bpc` (notably some NVIDIA driver versions).
//! - Always populates non-zero static HDR InfoFrame primaries and luminance
//!   bounds (avoiding washed-out output on monitors/TVs that misinterpret
//!   all-zero static metadata — see GNOME Mutter issue #5001).
//! - Atomically validates (`TEST_ONLY | ALLOW_MODESET`) before committing and
//!   falls back cleanly across candidate `Colorspace` values or legacy
//!   `set_property`, destroying superseded kernel property blobs to prevent
//!   leaks.

use smithay::backend::drm::DrmDevice;
use smithay::reexports::drm::control::{AtomicCommitFlags, Device as _, atomic::AtomicModeReq, connector, property};
use tracing::{debug, info, warn};

use super::edid::EdidInfo;
use super::{ColorPrimaries, OutputColorCapabilities};

/// `HDMI_EOTF_SMPTE_ST2084` from Linux UAPI `include/linux/hdmi.h`.
pub const HDMI_EOTF_SMPTE_ST2084: u8 = 2;
/// `HDMI_STATIC_METADATA_TYPE1` from Linux UAPI `include/uapi/drm/drm_mode.h`.
pub const HDMI_STATIC_METADATA_TYPE1: u8 = 0;

/// Exact Linux kernel UAPI `struct hdr_metadata_infoframe` (`drm_mode.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HdrMetadataInfoframe {
    pub eotf: u8,
    pub metadata_type: u8,
    /// Display primaries `[R, G, B]`, each `[x, y]` in units of `0.00002` (multiply by `50000`).
    pub display_primaries: [[u16; 2]; 3],
    /// White point `[x, y]` in units of `0.00002`.
    pub white_point: [u16; 2],
    /// Maximum display mastering luminance in `1 cd/m²`.
    pub max_display_mastering_luminance: u16,
    /// Minimum display mastering luminance in `0.0001 cd/m²`.
    pub min_display_mastering_luminance: u16,
    /// Maximum Content Light Level (MaxCLL) in `1 cd/m²`.
    pub max_cll: u16,
    /// Maximum Frame-Average Light Level (MaxFALL) in `1 cd/m²`.
    pub max_fall: u16,
}

/// Exact Linux kernel UAPI `struct hdr_output_metadata` (`drm_mode.h`, 32 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HdrOutputMetadata {
    /// `HDMI_STATIC_METADATA_TYPE1` (0).
    pub metadata_type: u32,
    pub hdmi_metadata_type1: HdrMetadataInfoframe,
}

impl HdrOutputMetadata {
    /// Builds a populated SMPTE ST 2084 Static Metadata Type 1 blob from
    /// sanitized display capabilities.
    pub fn for_display(caps: &OutputColorCapabilities) -> Self {
        let p = if caps.primaries.is_valid() { caps.primaries } else { ColorPrimaries::BT2020 };
        let q_xy = |v: f32| -> u16 { (v.clamp(0.0, 1.0) as f64 * 50_000.0).round().clamp(0.0, 50_000.0) as u16 };
        let max_lum = caps.max_luminance.round().clamp(100.0, 10_000.0) as u16;
        let max_fall = caps.max_fall.round().clamp(10.0, max_lum as f32) as u16;
        let min_lum = (caps.min_luminance.clamp(0.0001, 10.0) as f64 * 10_000.0).round().clamp(1.0, 65_535.0) as u16;
        Self {
            metadata_type: HDMI_STATIC_METADATA_TYPE1 as u32,
            hdmi_metadata_type1: HdrMetadataInfoframe {
                eotf: HDMI_EOTF_SMPTE_ST2084,
                metadata_type: HDMI_STATIC_METADATA_TYPE1,
                display_primaries: [
                    [q_xy(p.r[0]), q_xy(p.r[1])],
                    [q_xy(p.g[0]), q_xy(p.g[1])],
                    [q_xy(p.b[0]), q_xy(p.b[1])],
                ],
                white_point: [q_xy(p.w[0]), q_xy(p.w[1])],
                max_display_mastering_luminance: max_lum,
                min_display_mastering_luminance: min_lum,
                max_cll: max_lum,
                max_fall,
            },
        }
    }
}

/// Ordered candidate `Colorspace` enum names across KMS drivers:
/// DP/HDMI RGB wide-gamut variants first, YCC fallback last (for HDMI TVs).
fn colorspace_priority(name: &str, allow_ycc: bool) -> Option<u8> {
    match name {
        "BT2020_RGB" => Some(0),
        "RGB_Wide_Fixed" => Some(1),
        "RGB_Wide_Gamut_Fixed_Point" => Some(2),
        "BT2020_YCC" if allow_ycc => Some(3),
        "BT2020_CYCC" if allow_ycc => Some(4),
        _ => None,
    }
}

/// Outcome of programming DRM HDR connector properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdrCommitOutcome {
    /// Properties committed to KMS.
    Applied,
    /// KMS returned `EBUSY` (a page flip is currently in flight); caller should
    /// re-apply right after the pending vblank completes.
    DeferredBusy,
}

/// Probed DRM connector property handles and live blob ownership for one output.
#[derive(Clone, Debug, Default)]
pub struct DrmHdrConnector {
    pub hdr_metadata_prop: Option<property::Handle>,
    pub colorspace_prop: Option<property::Handle>,
    pub colorspace_default: Option<u64>,
    /// Candidate HDR `Colorspace` `(name, raw_enum_value)` pairs ordered by preference.
    pub colorspace_hdr_candidates: Vec<(String, u64)>,
    pub max_bpc_prop: Option<property::Handle>,
    pub max_bpc_range: Option<(u64, u64)>,
    pub initial_max_bpc: Option<u64>,
    /// Currently attached `HDR_OUTPUT_METADATA` kernel blob ID (owned by us).
    pub active_blob: Option<u64>,
    /// Currently selected `Colorspace` raw enum value while HDR is on.
    pub active_colorspace: Option<u64>,
    /// True if HDR properties must be re-committed on the next vblank or session resume.
    pub pending_commit: bool,
}

impl DrmHdrConnector {
    /// Probes DRM connector properties and combines them with parsed EDID data
    /// to determine whether HDR is genuinely supported on this display + driver.
    pub fn probe(
        drm: &DrmDevice,
        conn: connector::Handle,
        connector_name: &str,
        edid: &EdidInfo,
        gpu_supports_hdr: bool,
    ) -> (OutputColorCapabilities, Self) {
        let is_laptop = crate::power::is_laptop_panel(connector_name);
        let mut st = Self::default();
        let allow_ycc = edid.bt2020_ycc || edid.bt2020_cycc || !edid.bt2020_rgb;

        if let Ok(props) = drm.get_properties(conn) {
            let mut candidates: Vec<(u8, String, u64)> = Vec::new();
            for (handle, raw_val) in props {
                let Ok(info) = drm.get_property(handle) else { continue };
                let Ok(prop_name) = info.name().to_str() else { continue };
                match prop_name {
                    "HDR_OUTPUT_METADATA" => {
                        st.hdr_metadata_prop = Some(handle);
                    }
                    "Colorspace" => {
                        st.colorspace_prop = Some(handle);
                        if let property::ValueType::Enum(enums) = info.value_type() {
                            let (vals, items) = enums.values();
                            for (&v, item) in vals.iter().zip(items.iter()) {
                                let Ok(ename) = item.name().to_str() else { continue };
                                if ename == "Default" {
                                    st.colorspace_default = Some(v);
                                } else if let Some(prio) = colorspace_priority(ename, allow_ycc) {
                                    candidates.push((prio, ename.to_owned(), v));
                                }
                            }
                        }
                    }
                    "max bpc" => {
                        st.max_bpc_prop = Some(handle);
                        st.initial_max_bpc = Some(raw_val);
                        if let property::ValueType::UnsignedRange(lo, hi) = info.value_type() {
                            st.max_bpc_range = Some((lo, hi));
                        }
                    }
                    _ => {}
                }
            }
            candidates.sort_by_key(|(prio, _, _)| *prio);
            st.colorspace_hdr_candidates = candidates.into_iter().map(|(_, n, v)| (n, v)).collect();
        }

        let has_metadata_prop = st.hdr_metadata_prop.is_some();
        let has_colorspace = !st.colorspace_hdr_candidates.is_empty() || (is_laptop && st.colorspace_prop.is_none());
        let bpc_ok = st.max_bpc_range.is_none_or(|(_, hi)| hi >= 10);
        let hdr_supported = gpu_supports_hdr && edid.supports_hdr_pq() && has_metadata_prop && has_colorspace && bpc_ok;

        let (min_lum, max_lum, max_fall) =
            if edid.supports_hdr_pq() { edid.sanitized_hdr_luminances() } else { (0.2, 80.0, 80.0) };

        let caps = OutputColorCapabilities {
            hdr_supported,
            edid_hdr: edid.supports_hdr_pq(),
            bt2020_rgb: edid.bt2020_rgb,
            bt2020_ycc: edid.bt2020_ycc,
            dci_p3: edid.dci_p3,
            primaries: edid.primaries,
            max_luminance: max_lum,
            max_fall,
            min_luminance: min_lum,
            is_laptop_panel: is_laptop,
        };

        debug!(
            connector = connector_name,
            hdr_supported,
            edid_pq = edid.supports_hdr_pq(),
            has_metadata_prop,
            colorspaces = ?st.colorspace_hdr_candidates,
            max_bpc = ?st.max_bpc_range,
            max_lum,
            min_lum,
            "probed connector HDR capabilities"
        );

        (caps, st)
    }

    /// Programs DRM connector HDR properties for `enabled` (true = PQ BT.2020,
    /// false = SDR Default).
    ///
    /// On atomic drivers, tests candidate `Colorspace` values with
    /// `TEST_ONLY | ALLOW_MODESET` before committing. Returns
    /// [`HdrCommitOutcome::DeferredBusy`] if KMS responds with `EBUSY` because
    /// a page flip is currently pending.
    pub fn apply(
        &mut self,
        drm: &DrmDevice,
        conn: connector::Handle,
        connector_name: &str,
        caps: &OutputColorCapabilities,
        enabled: bool,
    ) -> Result<HdrCommitOutcome, String> {
        let Some(meta_prop) = self.hdr_metadata_prop else {
            return if enabled {
                Err(format!("{connector_name}: connector has no HDR_OUTPUT_METADATA property"))
            } else {
                Ok(HdrCommitOutcome::Applied)
            };
        };

        if enabled {
            let metadata = HdrOutputMetadata::for_display(caps);
            let blob_val = drm
                .create_property_blob(&metadata)
                .map_err(|e| format!("{connector_name}: create HDR metadata blob: {e}"))?;
            let property::Value::Blob(new_blob) = blob_val else {
                return Err(format!("{connector_name}: unexpected HDR metadata blob handle"));
            };

            let target_bpc =
                self.max_bpc_range.map(|(lo, hi)| self.initial_max_bpc.unwrap_or(10).max(10).clamp(lo, hi));

            // Try each candidate HDR colorspace in priority order (or `None` for eDP without Colorspace).
            let attempts: Vec<Option<(String, u64)>> = if self.colorspace_hdr_candidates.is_empty() {
                vec![None]
            } else {
                self.colorspace_hdr_candidates.iter().cloned().map(Some).collect()
            };

            let mut last_err = String::new();
            for candidate in attempts {
                let cs_val = candidate.as_ref().map(|(_, v)| *v);
                match self.commit_props(drm, conn, meta_prop, new_blob, cs_val, target_bpc) {
                    Ok(HdrCommitOutcome::Applied) => {
                        if let Some(old) = self.active_blob.replace(new_blob)
                            && old != new_blob
                        {
                            let _ = drm.destroy_property_blob(old);
                        }
                        self.active_colorspace = cs_val;
                        self.pending_commit = false;
                        info!(
                            connector = connector_name,
                            colorspace = candidate.as_ref().map(|(n, _)| n.as_str()).unwrap_or("(panel default)"),
                            max_bpc = ?target_bpc,
                            max_lum = metadata.hdmi_metadata_type1.max_display_mastering_luminance,
                            "enabled DRM HDR output"
                        );
                        return Ok(HdrCommitOutcome::Applied);
                    }
                    Ok(HdrCommitOutcome::DeferredBusy) => {
                        // Destroy temporary blob; we'll re-create cleanly on vblank.
                        let _ = drm.destroy_property_blob(new_blob);
                        self.pending_commit = true;
                        return Ok(HdrCommitOutcome::DeferredBusy);
                    }
                    Err(e) => {
                        debug!(
                            connector = connector_name,
                            colorspace = ?candidate,
                            "HDR DRM candidate rejected: {e}"
                        );
                        last_err = e;
                    }
                }
            }
            let _ = drm.destroy_property_blob(new_blob);
            Err(format!("{connector_name}: enabling HDR failed ({last_err})"))
        } else {
            let restore_bpc = self.initial_max_bpc;
            let outcome = self.commit_props(drm, conn, meta_prop, 0, self.colorspace_default, restore_bpc)?;
            if outcome == HdrCommitOutcome::Applied {
                if let Some(old) = self.active_blob.take() {
                    let _ = drm.destroy_property_blob(old);
                }
                self.active_colorspace = self.colorspace_default;
                self.pending_commit = false;
                info!(connector = connector_name, "disabled DRM HDR output");
            } else {
                self.pending_commit = true;
            }
            Ok(outcome)
        }
    }

    fn commit_props(
        &self,
        drm: &DrmDevice,
        conn: connector::Handle,
        meta_prop: property::Handle,
        blob_id: u64,
        colorspace: Option<u64>,
        max_bpc: Option<u64>,
    ) -> Result<HdrCommitOutcome, String> {
        if drm.is_atomic() {
            let mut req = AtomicModeReq::new();
            req.add_raw_property(conn.into(), meta_prop, blob_id);
            if let (Some(cs_prop), Some(cs_val)) = (self.colorspace_prop, colorspace) {
                req.add_raw_property(conn.into(), cs_prop, cs_val);
            }
            if let (Some(bpc_prop), Some(bpc_val)) = (self.max_bpc_prop, max_bpc) {
                req.add_raw_property(conn.into(), bpc_prop, bpc_val);
            }

            // First validate atomically without touching live scanout.
            match drm.atomic_commit(AtomicCommitFlags::TEST_ONLY | AtomicCommitFlags::ALLOW_MODESET, req.clone()) {
                Ok(()) => {}
                Err(e) if e.raw_os_error() == Some(libc::EBUSY) => return Ok(HdrCommitOutcome::DeferredBusy),
                Err(e) => return Err(format!("atomic test: {e}")),
            }
            match drm.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, req) {
                Ok(()) => Ok(HdrCommitOutcome::Applied),
                Err(e) if e.raw_os_error() == Some(libc::EBUSY) => Ok(HdrCommitOutcome::DeferredBusy),
                Err(e) => Err(format!("atomic commit: {e}")),
            }
        } else {
            drm.set_property(conn, meta_prop, blob_id).map_err(|e| format!("set HDR_OUTPUT_METADATA: {e}"))?;
            if let (Some(cs_prop), Some(cs_val)) = (self.colorspace_prop, colorspace) {
                drm.set_property(conn, cs_prop, cs_val).map_err(|e| format!("set Colorspace: {e}"))?;
            }
            if let (Some(bpc_prop), Some(bpc_val)) = (self.max_bpc_prop, max_bpc) {
                let _ = drm.set_property(conn, bpc_prop, bpc_val);
            }
            Ok(HdrCommitOutcome::Applied)
        }
    }

    /// Releases any owned kernel property blob when a connector disables or disconnects.
    pub fn cleanup(&mut self, drm: &DrmDevice, conn: connector::Handle) {
        if let Some(meta_prop) = self.hdr_metadata_prop
            && self.active_blob.is_some()
        {
            let _ = self.commit_props(drm, conn, meta_prop, 0, self.colorspace_default, self.initial_max_bpc);
        }
        if let Some(old) = self.active_blob.take()
            && let Err(e) = drm.destroy_property_blob(old)
        {
            warn!("destroying HDR metadata blob {old}: {e}");
        }
        self.pending_commit = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_output_metadata_matches_linux_uapi_layout() {
        // Linux include/uapi/drm/drm_mode.h:
        // struct hdr_metadata_infoframe = 26 bytes (u8, u8, 3*[u16;2], [u16;2], 4*u16)
        // struct hdr_output_metadata = u32 + hdr_metadata_infoframe + 2 bytes align padding = 32 bytes
        assert_eq!(std::mem::size_of::<HdrMetadataInfoframe>(), 26);
        assert_eq!(std::mem::size_of::<HdrOutputMetadata>(), 32);
        assert_eq!(std::mem::align_of::<HdrOutputMetadata>(), 4);
        assert_eq!(std::mem::offset_of!(HdrOutputMetadata, hdmi_metadata_type1), 4);
    }

    #[test]
    fn metadata_populates_nonzero_primaries_and_luminance() {
        let caps = OutputColorCapabilities {
            hdr_supported: true,
            edid_hdr: true,
            bt2020_rgb: true,
            primaries: ColorPrimaries::DISPLAY_P3,
            max_luminance: 1015.4,
            max_fall: 265.1,
            min_luminance: 0.0002,
            ..Default::default()
        };
        let meta = HdrOutputMetadata::for_display(&caps);
        assert_eq!(meta.metadata_type, 0);
        assert_eq!(meta.hdmi_metadata_type1.eotf, HDMI_EOTF_SMPTE_ST2084);
        assert_eq!(meta.hdmi_metadata_type1.display_primaries[0], [34000, 16000]); // P3 red 0.68, 0.32
        assert_eq!(meta.hdmi_metadata_type1.white_point, [15635, 16450]); // D65 0.3127, 0.3290
        assert_eq!(meta.hdmi_metadata_type1.max_display_mastering_luminance, 1015);
        assert_eq!(meta.hdmi_metadata_type1.min_display_mastering_luminance, 2);
        assert_eq!(meta.hdmi_metadata_type1.max_cll, 1015);
        assert_eq!(meta.hdmi_metadata_type1.max_fall, 265);
    }

    #[test]
    fn colorspace_priority_prefers_rgb_and_gates_ycc() {
        assert_eq!(colorspace_priority("BT2020_RGB", false), Some(0));
        assert_eq!(colorspace_priority("RGB_Wide_Fixed", false), Some(1));
        assert_eq!(colorspace_priority("RGB_Wide_Gamut_Fixed_Point", false), Some(2));
        assert_eq!(colorspace_priority("BT2020_YCC", false), None);
        assert_eq!(colorspace_priority("BT2020_YCC", true), Some(3));
        assert_eq!(colorspace_priority("Default", true), None);
    }
}

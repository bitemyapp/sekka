//! Live machine performance and hardware-life telemetry shared between
//! `tasuke-daemon` and the Aizome Tasuke GUI.
//!
//! All fields use `#[serde(default)]` so newer clients and older daemons
//! interoperate cleanly across a mixed-version tailnet.

use serde::{Deserialize, Serialize};

/// Snapshot of live resource usage and slow-changing hardware health for one
/// machine.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MachineTelemetry {
    /// Unix epoch milliseconds when this snapshot was collected.
    pub collected_at_ms: u64,
    /// System uptime in seconds (`/proc/uptime`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uptime_secs: Option<u64>,
    /// 1-, 5-, and 15-minute load averages (`/proc/loadavg`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_avg: Option<[f32; 3]>,
    pub cpu: CpuTelemetry,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemoryTelemetry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub gpus: Vec<GpuTelemetry>,
    /// Mounted physical filesystems, deduplicated by backing device.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub disks: Vec<DiskSpace>,
    /// Internal drive SMART / NVMe wear and health readings.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub drives: Vec<DriveHealth>,
    /// Primary laptop battery charge and wear health (`None` on desktops).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery: Option<BatteryHealth>,
}

/// Live CPU utilization, logical thread count, and package temperature.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CpuTelemetry {
    /// Overall CPU busy percentage across all logical threads (0–100).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_percent: Option<f32>,
    /// Number of logical CPU threads.
    pub threads: u32,
    /// Package or die temperature in °C, when readable from hwmon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_celsius: Option<f32>,
    /// Concise CPU model string, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// Live system RAM and swap usage (`/proc/meminfo`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryTelemetry {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
}

impl MemoryTelemetry {
    pub fn used_percent(&self) -> f32 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.used_bytes as f64 / self.total_bytes as f64 * 100.0).clamp(0.0, 100.0) as f32
        }
    }

    pub fn swap_used_percent(&self) -> f32 {
        if self.swap_total_bytes == 0 {
            0.0
        } else {
            (self.swap_used_bytes as f64 / self.swap_total_bytes as f64 * 100.0).clamp(0.0, 100.0) as f32
        }
    }
}

/// Live GPU utilization, VRAM, temperature, and board power.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GpuTelemetry {
    pub name: String,
    pub integrated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub busy_percent: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vram_used_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vram_total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_celsius: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_watts: Option<f32>,
}

impl GpuTelemetry {
    pub fn vram_used_percent(&self) -> Option<f32> {
        let used = self.vram_used_bytes?;
        let total = self.vram_total_bytes.filter(|&t| t > 0)?;
        Some((used as f64 / total as f64 * 100.0).clamp(0.0, 100.0) as f32)
    }
}

/// Mounted filesystem capacity and free space (`statvfs`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiskSpace {
    pub mount: String,
    pub device: String,
    pub fstype: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
    /// Space available to unprivileged users (`f_bavail * f_frsize`).
    pub available_bytes: u64,
}

impl DiskSpace {
    /// Percentage used out of non-reserved capacity (`used / (used + available)`),
    /// matching `df` and `tasuke-agent::usage`.
    pub fn used_percent(&self) -> f32 {
        let denom = self.used_bytes.saturating_add(self.available_bytes);
        if denom == 0 {
            0.0
        } else {
            (self.used_bytes as f64 / denom as f64 * 100.0).clamp(0.0, 100.0) as f32
        }
    }
}

/// Physical drive transport / media class.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriveKind {
    Nvme,
    SataSsd,
    Hdd,
    #[default]
    Unknown,
}

impl DriveKind {
    pub fn label(self) -> &'static str {
        match self {
            DriveKind::Nvme => "NVMe",
            DriveKind::SataSsd => "SSD",
            DriveKind::Hdd => "HDD",
            DriveKind::Unknown => "Drive",
        }
    }
}

/// High-level SMART / NVMe drive health verdict.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Healthy,
    Warning,
    Failing,
    #[default]
    Unknown,
}

impl HealthStatus {
    pub fn label(self) -> &'static str {
        match self {
            HealthStatus::Healthy => "Healthy",
            HealthStatus::Warning => "Watch",
            HealthStatus::Failing => "Failing",
            HealthStatus::Unknown => "No SMART",
        }
    }
}

/// Drive SMART health, endurance/wear, and lifetime counters.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DriveHealth {
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    pub kind: DriveKind,
    pub size_bytes: u64,
    pub status: HealthStatus,
    /// Manufacturer-reported percentage of rated endurance consumed (NVMe `percent_used`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub life_used_percent: Option<u8>,
    /// Remaining spare blocks percentage (NVMe `avail_spare`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available_spare_percent: Option<u8>,
    /// Lifetime bytes written to the drive (TBW).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_written_bytes: Option<u64>,
    /// Lifetime bytes read from the drive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_read_bytes: Option<u64>,
    /// Cumulative power-on hours.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_on_hours: Option<u64>,
    /// Lifetime power cycles.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_cycles: Option<u64>,
    /// Lifetime unsafe / unexpected power-loss shutdowns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unsafe_shutdowns: Option<u64>,
    /// Reallocated / bad sectors (ATA).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bad_sectors: Option<u64>,
    /// Media and data integrity errors (NVMe).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_errors: Option<u64>,
    /// Current drive temperature in °C.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_celsius: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selftest_status: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl DriveHealth {
    /// Estimated remaining endurance percentage (`100 - life_used_percent`, clamped to 0).
    pub fn life_remaining_percent(&self) -> Option<u8> {
        self.life_used_percent.map(|used| 100u8.saturating_sub(used))
    }
}

/// Laptop battery charge and lifetime wear health (`/sys/class/power_supply/BAT*`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BatteryHealth {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charge_percent: Option<u8>,
    pub status: String,
    /// Current full capacity as a percentage of design capacity (can exceed 100% on brand-new cells).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health_percent: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycle_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_watts: Option<f32>,
}

impl BatteryHealth {
    /// True when maximum capacity has degraded below the standard 80% threshold.
    pub fn degraded(&self) -> bool {
        self.health_percent.is_some_and(|h| h < 80.0)
    }
}

/// Format bytes in human-readable binary gigabytes/megabytes for RAM/VRAM (`18.2 GB`, `64 GB`).
pub fn format_ram_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        let g = b / GIB;
        if g >= 100.0 || (g - g.round()).abs() < 0.05 {
            format!("{:.0} GB", g.round())
        } else {
            format!("{g:.1} GB")
        }
    } else if b >= MIB {
        format!("{:.0} MB", b / MIB)
    } else {
        format!("{:.0} KB", b / 1024.0)
    }
}

/// Format bytes in decimal storage units (`4.5 TB`, `512 GB`, `953 GB`).
pub fn format_storage_bytes(bytes: u64) -> String {
    const TB: f64 = 1e12;
    const GB: f64 = 1e9;
    const MB: f64 = 1e6;
    let b = bytes as f64;
    if b >= TB {
        let t = b / TB;
        if t >= 100.0 {
            format!("{t:.0} TB")
        } else if t >= 10.0 {
            format!("{t:.1} TB")
        } else {
            format!("{t:.2} TB")
        }
    } else if b >= GB {
        let g = b / GB;
        if g >= 100.0 || (g - g.round()).abs() < 0.05 {
            format!("{:.0} GB", g.round())
        } else {
            format!("{g:.1} GB")
        }
    } else if b >= MB {
        format!("{:.0} MB", b / MB)
    } else {
        format!("{:.0} KB", b / 1e3)
    }
}

/// Format uptime seconds concisely (`3d 8h`, `4h 12m`, `18m`).
pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{}m", mins.max(1))
    }
}

/// Format cumulative drive power-on hours concisely (`265h (11d)` or `18h` or `1.4y`).
pub fn format_power_on_hours(hours: u64) -> String {
    if hours >= 24 * 365 {
        format!("{:.1}y", hours as f64 / (24.0 * 365.0))
    } else if hours >= 48 {
        format!("{}d on", hours / 24)
    } else {
        format!("{hours}h on")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serde_round_trip_and_defaults() {
        let minimal: MachineTelemetry = serde_json::from_str("{}").expect("empty json deserializes with defaults");
        assert_eq!(minimal, MachineTelemetry::default());

        let sample = MachineTelemetry {
            collected_at_ms: 1_797_661_876_000,
            uptime_secs: Some(3 * 86_400 + 8 * 3_600),
            load_avg: Some([1.42, 1.10, 0.95]),
            cpu: CpuTelemetry {
                usage_percent: Some(24.5),
                threads: 16,
                temp_celsius: Some(52.0),
                model: Some("Core Ultra 7".into()),
            },
            memory: Some(MemoryTelemetry {
                total_bytes: 64 * (1 << 30),
                used_bytes: 18 * (1 << 30),
                available_bytes: 46 * (1 << 30),
                swap_total_bytes: 16 * (1 << 30),
                swap_used_bytes: 0,
            }),
            gpus: vec![GpuTelemetry {
                name: "GeForce RTX 5090".into(),
                integrated: false,
                busy_percent: Some(12.0),
                vram_used_bytes: Some(22 * (1 << 30)),
                vram_total_bytes: Some(32 * (1 << 30)),
                temp_celsius: Some(48.0),
                power_watts: Some(145.0),
            }],
            disks: vec![DiskSpace {
                mount: "/".into(),
                device: "/dev/nvme0n1p2".into(),
                fstype: "ext4".into(),
                total_bytes: 1_000_000_000_000,
                used_bytes: 412_000_000_000,
                available_bytes: 541_000_000_000,
            }],
            drives: vec![DriveHealth {
                model: "SLEG 900 1TB".into(),
                device: Some("nvme0n1".into()),
                kind: DriveKind::Nvme,
                size_bytes: 1_024_209_543_168,
                status: HealthStatus::Healthy,
                life_used_percent: Some(1),
                available_spare_percent: Some(100),
                data_written_bytes: Some(4_487_165_440_000),
                data_read_bytes: Some(3_196_819_968_000),
                power_on_hours: Some(265),
                power_cycles: Some(1871),
                unsafe_shutdowns: Some(10),
                bad_sectors: None,
                media_errors: Some(0),
                temp_celsius: Some(45.0),
                selftest_status: Some("success".into()),
                warnings: Vec::new(),
            }],
            battery: Some(BatteryHealth {
                name: "BAT1".into(),
                model: Some("ATC FRANEDA".into()),
                charge_percent: Some(100),
                status: "Not charging".into(),
                health_percent: Some(100.0),
                cycle_count: Some(4),
                power_watts: None,
            }),
        };
        let raw = serde_json::to_string(&sample).expect("serialize");
        let parsed: MachineTelemetry = serde_json::from_str(&raw).expect("deserialize");
        assert_eq!(parsed, sample);
        assert_eq!(parsed.drives[0].life_remaining_percent(), Some(99));
        assert!(!parsed.battery.as_ref().unwrap().degraded());
    }

    #[test]
    fn helpers_and_formatters() {
        let mem = MemoryTelemetry {
            total_bytes: 64 * (1 << 30),
            used_bytes: 16 * (1 << 30),
            available_bytes: 48 * (1 << 30),
            swap_total_bytes: 8 * (1 << 30),
            swap_used_bytes: 2 * (1 << 30),
        };
        assert!((mem.used_percent() - 25.0).abs() < 0.01);
        assert!((mem.swap_used_percent() - 25.0).abs() < 0.01);

        let disk = DiskSpace {
            mount: "/".into(),
            device: "/dev/nvme0n1p2".into(),
            fstype: "ext4".into(),
            total_bytes: 1000,
            used_bytes: 850,
            available_bytes: 150,
        };
        assert!((disk.used_percent() - 85.0).abs() < 0.01);

        assert_eq!(format_ram_bytes(64 * (1 << 30)), "64 GB");
        assert_eq!(format_ram_bytes((18.2 * (1u64 << 30) as f64) as u64), "18.2 GB");
        assert_eq!(format_storage_bytes(4_487_165_440_000), "4.49 TB");
        assert_eq!(format_storage_bytes(412_000_000_000), "412 GB");
        assert_eq!(format_uptime(3 * 86_400 + 8 * 3_600 + 120), "3d 8h");
        assert_eq!(format_uptime(4 * 3_600 + 15 * 60), "4h 15m");
        assert_eq!(format_power_on_hours(265), "11d on");
        assert_eq!(format_power_on_hours(18), "18h on");
        assert_eq!(format_power_on_hours(12_000), "1.4y");
    }
}

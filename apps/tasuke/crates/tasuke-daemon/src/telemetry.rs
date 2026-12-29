//! Zero-root, dependency-free live performance and hardware-life telemetry
//! collector for `tasuke-daemon`.
//!
//! - Live performance (CPU, RAM/swap, GPUs, mounted disk space, load, uptime)
//!   reads `/proc`, `/sys`, `statvfs`, and `nvidia-smi`, cached for ~2 s.
//! - Hardware life (NVMe & SATA/ATA SMART via UDisks2 `busctl`, laptop battery
//!   capacity/cycles via `/sys/class/power_supply`) changes slowly and is
//!   cached for 5 minutes unless `refresh = true`.

use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::fs;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tasuke_models::{
    BatteryHealth, CpuTelemetry, DiskSpace, DriveHealth, DriveKind, GpuTelemetry, Hardware, HealthStatus,
    MachineTelemetry, MemoryTelemetry,
};

/// Minimum cache lifetime for live performance counters.
pub const PERF_CACHE_TTL: Duration = Duration::from_secs(2);

/// Cache lifetime for slow-changing hardware health (SMART + battery).
pub const HEALTH_CACHE_TTL: Duration = Duration::from_secs(300);

/// Cold-start CPU delta sampling window when no prior `/proc/stat` sample exists.
const COLD_CPU_SAMPLE: Duration = Duration::from_millis(120);

/// Subprocess timeout for `nvidia-smi` and `busctl` UDisks2 calls.
const CMD_TIMEOUT: Duration = Duration::from_secs(3);

/// Cached live + health telemetry sampler owned by `tasuke-daemon`.
pub struct TelemetryCollector {
    state: Mutex<CollectorState>,
    cpu_model: OnceLock<Option<String>>,
    gpu_names_by_pci: OnceLock<HashMap<String, (String, bool)>>,
}

#[derive(Default)]
struct CollectorState {
    prev_cpu: Option<(u64, u64, Instant)>,
    last_perf: Option<(Instant, PerfSnapshot)>,
    last_health: Option<(Instant, HealthSnapshot)>,
}

#[derive(Clone, Debug, Default)]
struct PerfSnapshot {
    collected_at_ms: u64,
    uptime_secs: Option<u64>,
    load_avg: Option<[f32; 3]>,
    cpu: CpuTelemetry,
    memory: Option<MemoryTelemetry>,
    gpus: Vec<GpuTelemetry>,
    disks: Vec<DiskSpace>,
}

#[derive(Clone, Debug, Default)]
struct HealthSnapshot {
    drives: Vec<DriveHealth>,
    battery: Option<BatteryHealth>,
}

impl Default for TelemetryCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl TelemetryCollector {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(CollectorState::default()),
            cpu_model: OnceLock::new(),
            gpu_names_by_pci: OnceLock::new(),
        }
    }

    /// Collect (or return cached) machine performance and hardware-life telemetry.
    ///
    /// When `refresh` is true, bypasses the 5-minute hardware-health cache and
    /// collects fresh live metrics. Remote callers can still pass `refresh = true`
    /// when a user clicks Refresh on the Machines page; we enforce a tiny 1 s
    /// guard against bursts so multiple peers cannot stampede subprocesses.
    pub fn collect(&self, refresh: bool) -> MachineTelemetry {
        let now = Instant::now();
        let (cached_perf, cached_health, prev_cpu) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let perf_ttl = if refresh { Duration::from_secs(1) } else { PERF_CACHE_TTL };
            let perf = st
                .last_perf
                .as_ref()
                .filter(|(at, _)| now.saturating_duration_since(*at) < perf_ttl)
                .map(|(_, p)| p.clone());
            let health = if refresh {
                st.last_health
                    .as_ref()
                    .filter(|(at, _)| now.saturating_duration_since(*at) < Duration::from_secs(2))
                    .map(|(_, h)| h.clone())
            } else {
                st.last_health
                    .as_ref()
                    .filter(|(at, _)| now.saturating_duration_since(*at) < HEALTH_CACHE_TTL)
                    .map(|(_, h)| h.clone())
            };
            (perf, health, st.prev_cpu)
        };

        let perf = match cached_perf {
            Some(p) => p,
            None => {
                let (p, next_cpu) = self.sample_perf(prev_cpu);
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(c) = next_cpu {
                    st.prev_cpu = Some(c);
                }
                st.last_perf = Some((Instant::now(), p.clone()));
                p
            }
        };

        let health = match cached_health {
            Some(h) => h,
            None => {
                let h = sample_health();
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.last_health = Some((Instant::now(), h.clone()));
                h
            }
        };

        MachineTelemetry {
            collected_at_ms: perf.collected_at_ms,
            uptime_secs: perf.uptime_secs,
            load_avg: perf.load_avg,
            cpu: perf.cpu,
            memory: perf.memory,
            gpus: perf.gpus,
            disks: perf.disks,
            drives: health.drives,
            battery: health.battery,
        }
    }

    fn cpu_model(&self) -> Option<String> {
        self.cpu_model
            .get_or_init(|| {
                fs::read_to_string("/proc/cpuinfo")
                    .ok()
                    .and_then(|s| parse_cpu_model(&s))
            })
            .clone()
    }

    fn gpu_names_by_pci(&self) -> &HashMap<String, (String, bool)> {
        self.gpu_names_by_pci.get_or_init(|| {
            let mut map = HashMap::new();
            let hw = Hardware::detect();
            for g in hw.gpus {
                if let Some(pci) = g.pci {
                    map.insert(pci.to_ascii_lowercase(), (g.name, g.integrated));
                }
            }
            map
        })
    }

    fn sample_perf(&self, prev_cpu: Option<(u64, u64, Instant)>) -> (PerfSnapshot, Option<(u64, u64, Instant)>) {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        let (usage_percent, threads, next_cpu) = sample_cpu_usage(prev_cpu);
        let temp_celsius = read_cpu_temp(Path::new("/sys/class/hwmon"));
        let cpu = CpuTelemetry {
            usage_percent,
            threads,
            temp_celsius,
            model: self.cpu_model(),
        };

        let uptime_secs = fs::read_to_string("/proc/uptime").ok().and_then(|s| parse_uptime(&s));
        let load_avg = fs::read_to_string("/proc/loadavg").ok().and_then(|s| parse_loadavg(&s));
        let memory = fs::read_to_string("/proc/meminfo").ok().and_then(|s| parse_meminfo(&s));
        let disks = fs::read_to_string("/proc/self/mounts")
            .ok()
            .map(|s| collect_disks(&s))
            .unwrap_or_default();
        let gpus = collect_gpus(self.gpu_names_by_pci());

        (
            PerfSnapshot {
                collected_at_ms: now_ms,
                uptime_secs,
                load_avg,
                cpu,
                memory,
                gpus,
                disks,
            },
            next_cpu,
        )
    }
}

/// Sample overall CPU busy percentage using `/proc/stat`, falling back to a
/// brief 120 ms window only on the cold first call.
fn sample_cpu_usage(prev: Option<(u64, u64, Instant)>) -> (Option<f32>, u32, Option<(u64, u64, Instant)>) {
    let first = fs::read_to_string("/proc/stat").ok().and_then(|s| parse_proc_stat(&s));
    let Some((b1, t1, threads)) = first else {
        return (None, 0, None);
    };
    let now = Instant::now();

    if let Some((b0, t0, at0)) = prev
        && now.saturating_duration_since(at0) >= Duration::from_millis(100)
        && t1 > t0
    {
        let pct = ((b1.saturating_sub(b0)) as f64 / (t1 - t0) as f64 * 100.0).clamp(0.0, 100.0) as f32;
        return (Some(pct), threads, Some((b1, t1, now)));
    }

    std::thread::sleep(COLD_CPU_SAMPLE);
    let second = fs::read_to_string("/proc/stat").ok().and_then(|s| parse_proc_stat(&s));
    let Some((b2, t2, threads2)) = second else {
        return (None, threads, Some((b1, t1, now)));
    };
    let now2 = Instant::now();
    let pct = if t2 > t1 {
        Some(((b2.saturating_sub(b1)) as f64 / (t2 - t1) as f64 * 100.0).clamp(0.0, 100.0) as f32)
    } else {
        None
    };
    (pct, threads2, Some((b2, t2, now2)))
}

fn sample_health() -> HealthSnapshot {
    let drives = collect_udisks_drives();
    let battery = read_battery(Path::new("/sys/class/power_supply"));
    HealthSnapshot { drives, battery }
}

// ---------------------------------------------------------------------------
// Procfs / sysfs pure parsers
// ---------------------------------------------------------------------------

/// Parse `(busy_ticks, total_ticks, logical_threads)` from `/proc/stat`.
pub(crate) fn parse_proc_stat(text: &str) -> Option<(u64, u64, u32)> {
    let first = text.lines().next()?.strip_prefix("cpu ")?;
    let v: Vec<u64> = first.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    if v.len() < 4 {
        return None;
    }
    let all: u64 = v.iter().take(8).sum();
    let idle = v.get(3).copied().unwrap_or(0) + v.get(4).copied().unwrap_or(0);
    let threads = text
        .lines()
        .filter(|l| l.starts_with("cpu") && l.as_bytes().get(3).is_some_and(u8::is_ascii_digit))
        .count() as u32;
    Some((all.saturating_sub(idle), all, threads))
}

pub(crate) fn parse_cpu_model(cpuinfo: &str) -> Option<String> {
    cpuinfo.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if k.trim() == "model name" {
            let s = v.trim();
            if !s.is_empty() {
                return Some(s.to_owned());
            }
        }
        None
    })
}

pub(crate) fn parse_uptime(text: &str) -> Option<u64> {
    text.split_whitespace().next()?.parse::<f64>().ok().map(|s| s.max(0.0) as u64)
}

pub(crate) fn parse_loadavg(text: &str) -> Option<[f32; 3]> {
    let mut it = text.split_whitespace();
    let a: f32 = it.next()?.parse().ok()?;
    let b: f32 = it.next()?.parse().ok()?;
    let c: f32 = it.next()?.parse().ok()?;
    Some([a, b, c])
}

pub(crate) fn parse_meminfo(text: &str) -> Option<MemoryTelemetry> {
    let kib = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
            .map(|v| v * 1024)
    };
    let total_bytes = kib("MemTotal")?;
    let available_bytes = kib("MemAvailable").or_else(|| kib("MemFree"))?;
    let used_bytes = total_bytes.saturating_sub(available_bytes);
    let swap_total_bytes = kib("SwapTotal").unwrap_or(0);
    let swap_free_bytes = kib("SwapFree").unwrap_or(0);
    let swap_used_bytes = swap_total_bytes.saturating_sub(swap_free_bytes);
    Some(MemoryTelemetry {
        total_bytes,
        used_bytes,
        available_bytes,
        swap_total_bytes,
        swap_used_bytes,
    })
}

/// Read the best CPU package temperature from `/sys/class/hwmon`.
pub(crate) fn read_cpu_temp(hwmon_root: &Path) -> Option<f32> {
    const PRIORITY: &[&str] = &[
        "coretemp",
        "k10temp",
        "zenpower",
        "zenergy",
        "cpu_thermal",
        "x86_pkg_temp",
        "acpitz",
    ];
    let entries = fs::read_dir(hwmon_root).ok()?;
    let mut best: Option<(usize, f32)> = None;

    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(name_raw) = fs::read_to_string(dir.join("name")) else { continue };
        let name = name_raw.trim();
        let Some(rank) = PRIORITY.iter().position(|&p| p == name) else { continue };
        let Some(temp) = read_hwmon_best_temp(&dir) else { continue };
        if best.is_none_or(|(best_rank, _)| rank < best_rank) {
            best = Some((rank, temp));
        }
    }
    best.map(|(_, t)| t)
}

fn read_hwmon_best_temp(dir: &Path) -> Option<f32> {
    let entries = fs::read_dir(dir).ok()?;
    let mut preferred: Option<f32> = None;
    let mut max_temp: Option<f32> = None;

    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(fname_str) = fname.to_str() else { continue };
        let Some(prefix) = fname_str.strip_suffix("_input") else { continue };
        if !prefix.starts_with("temp") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(entry.path()) else { continue };
        let Ok(milli) = raw.trim().parse::<i64>() else { continue };
        let c = milli as f32 / 1000.0;
        if !(-20.0..=150.0).contains(&c) {
            continue;
        }
        max_temp = Some(max_temp.map_or(c, |m| m.max(c)));

        if let Ok(label) = fs::read_to_string(dir.join(format!("{prefix}_label"))) {
            let l = label.trim().to_ascii_lowercase();
            if l.contains("package") || l == "tctl" || l == "tdie" {
                preferred = Some(preferred.map_or(c, |p| p.max(c)));
            }
        }
    }
    preferred.or(max_temp)
}

/// Collect deduplicated physical mounted filesystems from `/proc/self/mounts`.
fn collect_disks(mounts: &str) -> Vec<DiskSpace> {
    collect_disks_with(mounts, statvfs_space)
}

pub(crate) fn collect_disks_with<F>(mounts: &str, mut measure: F) -> Vec<DiskSpace>
where
    F: FnMut(&str) -> Option<(u64, u64, u64)>,
{
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for line in mounts.lines() {
        let f: Vec<String> = line.split_whitespace().map(unescape_mount).collect();
        let [source, mount, fstype, ..] = f.as_slice() else { continue };
        let on_device = (source.starts_with("/dev/") && !source.starts_with("/dev/loop"))
            || matches!(fstype.as_str(), "zfs" | "bcachefs");
        if !on_device || matches!(fstype.as_str(), "squashfs" | "iso9660") {
            continue;
        }
        // Skip small EFI/boot partitions so the summary reflects real storage.
        if mount == "/boot" || mount.starts_with("/boot/") || mount == "/efi" || mount.starts_with("/efi/") {
            continue;
        }
        if !seen.insert(source.clone()) {
            continue;
        }
        if let Some((total_bytes, used_bytes, available_bytes)) = measure(mount) {
            out.push(DiskSpace {
                mount: mount.clone(),
                device: source.clone(),
                fstype: fstype.clone(),
                total_bytes,
                used_bytes,
                available_bytes,
            });
        }
    }
    // Always put `/` first, then largest volumes first.
    out.sort_by(|a, b| {
        let a_root = a.mount == "/";
        let b_root = b.mount == "/";
        b_root
            .cmp(&a_root)
            .then_with(|| b.total_bytes.cmp(&a.total_bytes))
            .then_with(|| a.mount.cmp(&b.mount))
    });
    out
}

fn unescape_mount(field: &str) -> String {
    let mut out = String::new();
    let mut chars = field.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let digits: String = (0..3).filter_map(|_| chars.next_if(|d| d.is_digit(8))).collect();
            if let (3, Ok(n)) = (digits.len(), u8::from_str_radix(&digits, 8)) {
                out.push(n as char);
                continue;
            }
            out.push(c);
            out.push_str(&digits);
        } else {
            out.push(c);
        }
    }
    out
}

fn statvfs_space(mount: &str) -> Option<(u64, u64, u64)> {
    let path = CString::new(Path::new(mount).as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut s) } != 0 || s.f_blocks == 0 {
        return None;
    }
    let unit = s.f_frsize as u64;
    let total = s.f_blocks as u64 * unit;
    let used = (s.f_blocks as u64).saturating_sub(s.f_bfree as u64) * unit;
    let available = s.f_bavail as u64 * unit;
    Some((total, used, available))
}

// ---------------------------------------------------------------------------
// GPU live metrics (NVIDIA via nvidia-smi, AMD/Intel via DRM sysfs)
// ---------------------------------------------------------------------------

fn collect_gpus(names_by_pci: &HashMap<String, (String, bool)>) -> Vec<GpuTelemetry> {
    let mut out = Vec::new();
    if let Some(raw) = run_cmd_with_timeout(
        "nvidia-smi",
        &[
            "--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw",
            "--format=csv,noheader,nounits",
        ],
        CMD_TIMEOUT,
    ) {
        out.extend(parse_nvidia_smi_csv(&raw));
    }
    out.extend(read_drm_gpus(Path::new("/sys/class/drm"), names_by_pci));
    // Discrete cards first, then integrated.
    out.sort_by_key(|g| g.integrated);
    out
}

pub(crate) fn parse_nvidia_smi_csv(csv: &str) -> Vec<GpuTelemetry> {
    let parse_f = |s: &str| {
        let t = s.trim();
        if t.is_empty() || t.starts_with('[') || t.eq_ignore_ascii_case("n/a") {
            None
        } else {
            t.parse::<f32>().ok()
        }
    };
    let parse_mib = |s: &str| parse_f(s).map(|m| (m.max(0.0) * 1024.0 * 1024.0) as u64);

    csv.lines()
        .filter_map(|line| {
            let cols: Vec<&str> = line.split(',').collect();
            if cols.len() < 6 {
                return None;
            }
            let name = cols[0].trim();
            if name.is_empty() {
                return None;
            }
            Some(GpuTelemetry {
                name: short_gpu_name(name),
                integrated: false,
                busy_percent: parse_f(cols[1]),
                vram_used_bytes: parse_mib(cols[2]),
                vram_total_bytes: parse_mib(cols[3]),
                temp_celsius: parse_f(cols[4]),
                power_watts: parse_f(cols[5]),
            })
        })
        .collect()
}

pub(crate) fn read_drm_gpus(
    drm_root: &Path,
    names_by_pci: &HashMap<String, (String, bool)>,
) -> Vec<GpuTelemetry> {
    let Ok(entries) = fs::read_dir(drm_root) else { return Vec::new() };
    let mut cards: Vec<(String, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let suffix = name.strip_prefix("card")?;
            if suffix.is_empty() || !suffix.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            Some((name, e.path()))
        })
        .collect();
    cards.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::new();
    for (card_name, card_path) in cards {
        let dev = card_path.join("device");
        let vendor_hex = fs::read_to_string(dev.join("vendor")).unwrap_or_default();
        let vendor = vendor_hex.trim().to_ascii_lowercase();
        // Skip NVIDIA here — nvidia-smi reports richer live telemetry for it.
        if vendor == "0x10de" {
            continue;
        }
        let pci = fs::read_to_string(dev.join("uevent"))
            .ok()
            .and_then(|u| {
                u.lines()
                    .find_map(|l| l.strip_prefix("PCI_SLOT_NAME="))
                    .map(|s| s.trim().to_ascii_lowercase())
            });
        let (friendly_name, integrated) = pci
            .as_ref()
            .and_then(|p| names_by_pci.get(p).cloned())
            .unwrap_or_else(|| {
                let fallback = match vendor.as_str() {
                    "0x1002" => format!("AMD GPU ({card_name})"),
                    "0x8086" => format!("Intel GPU ({card_name})"),
                    _ => format!("GPU ({card_name})"),
                };
                (fallback, vendor == "0x8086")
            });

        let busy_percent = fs::read_to_string(dev.join("gpu_busy_percent"))
            .ok()
            .and_then(|s| s.trim().parse::<f32>().ok());
        let vram_used_bytes = fs::read_to_string(dev.join("mem_info_vram_used"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok());
        let vram_total_bytes = fs::read_to_string(dev.join("mem_info_vram_total"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&v| v > 0);
        let (temp_celsius, power_watts) = read_device_hwmon(&dev.join("hwmon"));

        // Only include a DRM GPU when we have at least one live metric or it's discrete.
        let has_live = busy_percent.is_some()
            || vram_total_bytes.is_some()
            || temp_celsius.is_some()
            || power_watts.is_some();
        if !has_live && integrated {
            continue;
        }
        out.push(GpuTelemetry {
            name: short_gpu_name(&friendly_name),
            integrated,
            busy_percent,
            vram_used_bytes,
            vram_total_bytes,
            temp_celsius,
            power_watts,
        });
    }
    out
}

fn read_device_hwmon(hwmon_dir: &Path) -> (Option<f32>, Option<f32>) {
    let Ok(entries) = fs::read_dir(hwmon_dir) else { return (None, None) };
    let mut temp = None;
    let mut power = None;
    for entry in entries.flatten() {
        let p = entry.path();
        if temp.is_none()
            && let Ok(raw) = fs::read_to_string(p.join("temp1_input"))
            && let Ok(milli) = raw.trim().parse::<i64>()
        {
            let c = milli as f32 / 1000.0;
            if (-20.0..=150.0).contains(&c) {
                temp = Some(c);
            }
        }
        if power.is_none() {
            for fname in ["power1_average", "power1_input"] {
                if let Ok(raw) = fs::read_to_string(p.join(fname))
                    && let Ok(uw) = raw.trim().parse::<u64>()
                    && uw > 0
                {
                    power = Some(uw as f32 / 1_000_000.0);
                    break;
                }
            }
        }
    }
    (temp, power)
}

fn short_gpu_name(name: &str) -> String {
    let mut s = name.trim();
    if s.ends_with(')')
        && let Some(i) = s.rfind(" (")
    {
        s = &s[..i];
    }
    for prefix in ["NVIDIA ", "AMD ", "Intel "] {
        if let Some(rest) = s.strip_prefix(prefix)
            && !rest.to_ascii_lowercase().starts_with("graphics")
        {
            s = rest;
        }
    }
    s.to_owned()
}

// ---------------------------------------------------------------------------
// Battery health (/sys/class/power_supply)
// ---------------------------------------------------------------------------

pub(crate) fn read_battery(power_supply_root: &Path) -> Option<BatteryHealth> {
    let entries = fs::read_dir(power_supply_root).ok()?;
    let mut candidates: Vec<(String, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            Some((name, e.path()))
        })
        .collect();
    candidates.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, dir) in candidates {
        // Skip peripheral batteries (mouse, keyboard, headset).
        if let Ok(scope) = fs::read_to_string(dir.join("scope"))
            && scope.trim().eq_ignore_ascii_case("device")
        {
            continue;
        }
        let uevent = fs::read_to_string(dir.join("uevent")).ok()?;
        if let Some(bat) = parse_battery_uevent(&name, &uevent) {
            return Some(bat);
        }
    }
    None
}

pub(crate) fn parse_battery_uevent(name: &str, text: &str) -> Option<BatteryHealth> {
    let mut kv: HashMap<&str, &str> = HashMap::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            kv.insert(k.trim(), v.trim());
        }
    }
    if kv.get("POWER_SUPPLY_TYPE").copied() != Some("Battery") {
        return None;
    }
    if kv.get("POWER_SUPPLY_PRESENT").copied() == Some("0") {
        return None;
    }
    let get_u64 = |k: &str| kv.get(k).and_then(|v| v.parse::<u64>().ok());
    let charge_percent = get_u64("POWER_SUPPLY_CAPACITY").map(|c| c.min(100) as u8);
    let status = kv.get("POWER_SUPPLY_STATUS").copied().unwrap_or("Unknown").to_owned();
    let cycle_count = get_u64("POWER_SUPPLY_CYCLE_COUNT")
        .filter(|&c| c > 0)
        .and_then(|c| u32::try_from(c).ok());

    let health_percent = match (
        get_u64("POWER_SUPPLY_ENERGY_FULL"),
        get_u64("POWER_SUPPLY_ENERGY_FULL_DESIGN"),
    ) {
        (Some(full), Some(design)) if full > 0 && design > 0 => Some((full as f64 / design as f64 * 100.0) as f32),
        _ => match (
            get_u64("POWER_SUPPLY_CHARGE_FULL"),
            get_u64("POWER_SUPPLY_CHARGE_FULL_DESIGN"),
        ) {
            (Some(full), Some(design)) if full > 0 && design > 0 => {
                Some((full as f64 / design as f64 * 100.0) as f32)
            }
            _ => None,
        },
    };

    let power_watts = get_u64("POWER_SUPPLY_POWER_NOW")
        .filter(|&p| p > 0)
        .map(|uw| uw as f32 / 1_000_000.0)
        .or_else(|| {
            let cur = get_u64("POWER_SUPPLY_CURRENT_NOW").filter(|&c| c > 0)?;
            let volt = get_u64("POWER_SUPPLY_VOLTAGE_NOW").filter(|&v| v > 0)?;
            Some((cur as f64 * volt as f64 / 1e12) as f32)
        });

    let mfr = kv.get("POWER_SUPPLY_MANUFACTURER").copied().unwrap_or("").trim();
    let mdl = kv.get("POWER_SUPPLY_MODEL_NAME").copied().unwrap_or("").trim();
    let model_str = format!("{mfr} {mdl}").trim().to_owned();
    let model = (!model_str.is_empty()).then_some(model_str);

    Some(BatteryHealth {
        name: name.to_owned(),
        model,
        charge_percent,
        status,
        health_percent,
        cycle_count,
        power_watts,
    })
}

// ---------------------------------------------------------------------------
// Drive SMART / NVMe life via UDisks2 over `busctl --json=short`
// ---------------------------------------------------------------------------

fn collect_udisks_drives() -> Vec<DriveHealth> {
    let Some(raw) = run_cmd_with_timeout(
        "busctl",
        &[
            "--system",
            "--allow-interactive-authorization=false",
            "--json=short",
            "call",
            "org.freedesktop.UDisks2",
            "/org/freedesktop/UDisks2",
            "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects",
        ],
        CMD_TIMEOUT,
    ) else {
        return Vec::new();
    };

    parse_udisks_managed_objects(&raw, |drive_path| {
        run_cmd_with_timeout(
            "busctl",
            &[
                "--system",
                "--allow-interactive-authorization=false",
                "--json=short",
                "call",
                "org.freedesktop.UDisks2",
                drive_path,
                "org.freedesktop.UDisks2.NVMe.Controller",
                "SmartGetAttributes",
                "a{sv}",
                "0",
            ],
            CMD_TIMEOUT,
        )
    })
}

/// Unwrap a `busctl --json=short` variant object (`{"type": ..., "data": V}`).
fn dbus_data<'a>(props: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a Value> {
    props.get(key)?.get("data")
}

fn dbus_str(props: &serde_json::Map<String, Value>, key: &str) -> String {
    dbus_data(props, key).and_then(Value::as_str).unwrap_or("").trim().to_owned()
}

fn dbus_bool(props: &serde_json::Map<String, Value>, key: &str) -> bool {
    dbus_data(props, key).and_then(Value::as_bool).unwrap_or(false)
}

fn dbus_u64(props: &serde_json::Map<String, Value>, key: &str) -> Option<u64> {
    dbus_data(props, key).and_then(Value::as_u64)
}

fn dbus_i64(props: &serde_json::Map<String, Value>, key: &str) -> Option<i64> {
    dbus_data(props, key).and_then(Value::as_i64)
}

fn dbus_f64(props: &serde_json::Map<String, Value>, key: &str) -> Option<f64> {
    dbus_data(props, key).and_then(Value::as_f64)
}

fn dbus_strings(props: &serde_json::Map<String, Value>, key: &str) -> Vec<String> {
    dbus_data(props, key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn dbus_bytestring(props: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    let arr = dbus_data(props, key)?.as_array()?;
    let mut bytes: Vec<u8> = arr
        .iter()
        .filter_map(|v| v.as_u64().and_then(|n| u8::try_from(n).ok()))
        .collect();
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    let s = String::from_utf8(bytes).ok()?;
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn kelvin_to_celsius(k: f64) -> Option<f32> {
    if k > 200.0 && k < 500.0 {
        Some((k - 273.15) as f32)
    } else {
        None
    }
}

/// Parse UDisks2 `GetManagedObjects` JSON and optionally query NVMe
/// `SmartGetAttributes` via `fetch_nvme_attrs`.
pub(crate) fn parse_udisks_managed_objects<F>(json_text: &str, mut fetch_nvme_attrs: F) -> Vec<DriveHealth>
where
    F: FnMut(&str) -> Option<String>,
{
    let Ok(root) = serde_json::from_str::<Value>(json_text) else { return Vec::new() };
    let Some(objects) = root
        .get("data")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };

    // Map UDisks drive object path -> whole-disk short device name (e.g. "nvme0n1", "sda").
    let mut drive_to_dev: HashMap<String, String> = HashMap::new();
    for (path, ifaces_val) in objects {
        if !path.starts_with("/org/freedesktop/UDisks2/block_devices/") {
            continue;
        }
        let Some(ifaces) = ifaces_val.as_object() else { continue };
        if ifaces.contains_key("org.freedesktop.UDisks2.Partition") {
            continue;
        }
        let Some(block) = ifaces.get("org.freedesktop.UDisks2.Block").and_then(Value::as_object) else {
            continue;
        };
        let drive_path = dbus_str(block, "Drive");
        if drive_path.is_empty() || drive_path == "/" {
            continue;
        }
        let dev = dbus_bytestring(block, "Device")
            .map(|d| d.strip_prefix("/dev/").unwrap_or(&d).to_owned())
            .or_else(|| path.rsplit('/').next().map(str::to_owned));
        if let Some(d) = dev {
            drive_to_dev.entry(drive_path).or_insert(d);
        }
    }

    let mut drives = Vec::new();
    for (path, ifaces_val) in objects {
        if !path.starts_with("/org/freedesktop/UDisks2/drives/") {
            continue;
        }
        let Some(ifaces) = ifaces_val.as_object() else { continue };
        let Some(drive) = ifaces.get("org.freedesktop.UDisks2.Drive").and_then(Value::as_object) else {
            continue;
        };
        let size_bytes = dbus_u64(drive, "Size").unwrap_or(0);
        if size_bytes == 0 || dbus_bool(drive, "Removable") || dbus_bool(drive, "Optical") {
            continue;
        }
        let vendor = dbus_str(drive, "Vendor");
        let model_raw = dbus_str(drive, "Model");
        let model = if !vendor.is_empty()
            && !model_raw.to_ascii_lowercase().contains(&vendor.to_ascii_lowercase())
        {
            format!("{vendor} {model_raw}").trim().to_owned()
        } else if !model_raw.is_empty() {
            model_raw
        } else {
            drive_to_dev
                .get(path)
                .cloned()
                .unwrap_or_else(|| "Internal drive".to_owned())
        };

        let nvme = ifaces
            .get("org.freedesktop.UDisks2.NVMe.Controller")
            .and_then(Value::as_object);
        let ata = ifaces.get("org.freedesktop.UDisks2.Drive.Ata").and_then(Value::as_object);

        let kind = if nvme.is_some() {
            DriveKind::Nvme
        } else {
            match dbus_i64(drive, "RotationRate") {
                Some(0) => DriveKind::SataSsd,
                Some(r) if r > 0 => DriveKind::Hdd,
                _ => DriveKind::Unknown,
            }
        };

        let mut health = DriveHealth {
            model,
            device: drive_to_dev.get(path).cloned(),
            kind,
            size_bytes,
            status: HealthStatus::Unknown,
            ..DriveHealth::default()
        };

        if let Some(n) = nvme {
            health.temp_celsius = dbus_f64(n, "SmartTemperature").and_then(kelvin_to_celsius);
            health.power_on_hours = dbus_u64(n, "SmartPowerOnHours").filter(|&h| h > 0);
            health.warnings = dbus_strings(n, "SmartCriticalWarning");
            let st = dbus_str(n, "SmartSelftestStatus");
            if !st.is_empty() {
                health.selftest_status = Some(st);
            }

            let mut spare_thresh = None;
            if let Some(attrs_json) = fetch_nvme_attrs(path) {
                apply_nvme_smart_attrs(&attrs_json, &mut health, &mut spare_thresh);
            }

            let spare_low = match (health.available_spare_percent, spare_thresh) {
                (Some(s), Some(t)) if t > 0 => s < t,
                _ => false,
            };
            let failing = !health.warnings.is_empty()
                || spare_low
                || health.life_used_percent.is_some_and(|p| p >= 100)
                || health.media_errors.is_some_and(|m| m > 0);
            let warning = health.life_used_percent.is_some_and(|p| p >= 85)
                || health.temp_celsius.is_some_and(|c| c >= 70.0);
            health.status = if failing {
                HealthStatus::Failing
            } else if warning {
                HealthStatus::Warning
            } else {
                HealthStatus::Healthy
            };
        } else if let Some(a) = ata {
            let supported = dbus_bool(a, "SmartSupported");
            let enabled = dbus_bool(a, "SmartEnabled");
            if supported {
                let smart_failing = dbus_bool(a, "SmartFailing");
                let attrs_failing = dbus_i64(a, "SmartNumAttributesFailing").unwrap_or(0).max(0) as u64;
                let bad_sectors = dbus_i64(a, "SmartNumBadSectors").and_then(|n| u64::try_from(n).ok());
                health.temp_celsius = dbus_f64(a, "SmartTemperature").and_then(kelvin_to_celsius);
                health.power_on_hours = dbus_u64(a, "SmartPowerOnSeconds")
                    .map(|s| s / 3600)
                    .filter(|&h| h > 0);
                health.bad_sectors = bad_sectors;
                let st = dbus_str(a, "SmartSelftestStatus");
                if !st.is_empty() {
                    health.selftest_status = Some(st);
                }
                if smart_failing {
                    health.warnings.push("SMART overall health failing".into());
                }
                if attrs_failing > 0 {
                    health.warnings.push(format!("{attrs_failing} SMART attributes failing"));
                }
                health.status = if smart_failing || attrs_failing > 0 {
                    HealthStatus::Failing
                } else if bad_sectors.is_some_and(|b| b > 0) || health.temp_celsius.is_some_and(|c| c >= 65.0) {
                    HealthStatus::Warning
                } else if enabled {
                    HealthStatus::Healthy
                } else {
                    HealthStatus::Unknown
                };
            }
        }

        drives.push(health);
    }

    drives.sort_by(|a, b| a.device.cmp(&b.device).then_with(|| a.model.cmp(&b.model)));
    drives
}

pub(crate) fn apply_nvme_smart_attrs(json_text: &str, health: &mut DriveHealth, spare_thresh: &mut Option<u8>) {
    let Ok(root) = serde_json::from_str::<Value>(json_text) else { return };
    let Some(map) = root
        .get("data")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_object)
    else {
        return;
    };

    if let Some(v) = dbus_u64(map, "percent_used") {
        health.life_used_percent = Some(v.min(255) as u8);
    }
    if let Some(v) = dbus_u64(map, "avail_spare") {
        health.available_spare_percent = Some(v.min(100) as u8);
    }
    if let Some(v) = dbus_u64(map, "spare_thresh") {
        *spare_thresh = Some(v.min(100) as u8);
    }
    if let Some(v) = dbus_u64(map, "total_data_written") {
        health.data_written_bytes = Some(v);
    }
    if let Some(v) = dbus_u64(map, "total_data_read") {
        health.data_read_bytes = Some(v);
    }
    if let Some(v) = dbus_u64(map, "power_cycles") {
        health.power_cycles = Some(v);
    }
    if let Some(v) = dbus_u64(map, "unsafe_shutdowns") {
        health.unsafe_shutdowns = Some(v);
    }
    if let Some(v) = dbus_u64(map, "media_errors") {
        health.media_errors = Some(v);
    }
}

/// Run a short read-only subprocess with a hard wall-clock timeout and bounded output.
fn run_cmd_with_timeout(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        const MAX_BYTES: usize = 2 * 1024 * 1024;
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let take = n.min(MAX_BYTES.saturating_sub(buf.len()));
                    buf.extend_from_slice(&chunk[..take]);
                    if buf.len() >= MAX_BYTES {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = reader.join().ok()?;
                if !status.success() {
                    return None;
                }
                return String::from_utf8(bytes).ok();
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_stat_uptime_load_meminfo() {
        let stat = "\
cpu  1000 50 300 8000 100 0 20 0 0 0
cpu0 500 25 150 4000 50 0 10 0 0 0
cpu1 500 25 150 4000 50 0 10 0 0 0
intr 12345
";
        assert_eq!(parse_proc_stat(stat), Some((1370, 9470, 2)));
        assert_eq!(parse_uptime("288123.45 991234.12\n"), Some(288123));
        assert_eq!(parse_loadavg("1.42 1.10 0.95 2/912 12345\n"), Some([1.42, 1.10, 0.95]));

        let mem = parse_meminfo(
            "MemTotal:       32768000 kB\n\
             MemFree:         2000000 kB\n\
             MemAvailable:   20480000 kB\n\
             SwapTotal:       8192000 kB\n\
             SwapFree:        6144000 kB\n",
        )
        .expect("meminfo");
        assert_eq!(mem.total_bytes, 32_768_000 * 1024);
        assert_eq!(mem.available_bytes, 20_480_000 * 1024);
        assert_eq!(mem.used_bytes, (32_768_000 - 20_480_000) * 1024);
        assert_eq!(mem.swap_total_bytes, 8_192_000 * 1024);
        assert_eq!(mem.swap_used_bytes, 2_048_000 * 1024);
    }

    #[test]
    fn parses_mounts_deduplicates_devices_and_skips_boot() {
        let mounts = "\
/dev/nvme0n1p2 / ext4 rw,relatime 0 0
/dev/nvme0n1p2 /nix/store ext4 ro,relatime 0 0
/dev/nvme0n1p1 /boot vfat rw,relatime 0 0
/dev/loop0 /snap/x squashfs ro 0 0
/dev/sda1 /mnt/Data\\040Drive xfs rw 0 0
tmpfs /run tmpfs rw 0 0
";
        let disks = collect_disks_with(mounts, |m| match m {
            "/" => Some((1_000_000, 400_000, 550_000)),
            "/mnt/Data Drive" => Some((4_000_000, 1_000_000, 3_000_000)),
            _ => None,
        });
        assert_eq!(disks.len(), 2);
        assert_eq!(disks[0].mount, "/", "root stays first");
        assert_eq!(disks[1].mount, "/mnt/Data Drive");
    }

    #[test]
    fn parses_nvidia_smi_csv_with_na_fields() {
        let csv = "\
NVIDIA GeForce RTX 5090, 14, 22528, 32607, 48, 142.50
NVIDIA GB10, 0, [N/A], [N/A], 41, [N/A]
";
        let gpus = parse_nvidia_smi_csv(csv);
        assert_eq!(gpus.len(), 2);
        assert_eq!(gpus[0].name, "GeForce RTX 5090");
        assert_eq!(gpus[0].busy_percent, Some(14.0));
        assert_eq!(gpus[0].vram_used_bytes, Some(22528 * 1024 * 1024));
        assert_eq!(gpus[0].vram_total_bytes, Some(32607 * 1024 * 1024));
        assert_eq!(gpus[0].temp_celsius, Some(48.0));
        assert_eq!(gpus[0].power_watts, Some(142.5));
        assert_eq!(gpus[1].name, "GB10");
        assert_eq!(gpus[1].vram_used_bytes, None);
        assert_eq!(gpus[1].power_watts, None);
    }

    #[test]
    fn reads_hwmon_cpu_temp_with_package_priority() {
        let dir = std::env::temp_dir().join(format!("tasuke-hwmon-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("hwmon0")).unwrap();
        fs::write(dir.join("hwmon0/name"), "acpitz\n").unwrap();
        fs::write(dir.join("hwmon0/temp1_input"), "41000\n").unwrap();

        fs::create_dir_all(dir.join("hwmon1")).unwrap();
        fs::write(dir.join("hwmon1/name"), "coretemp\n").unwrap();
        fs::write(dir.join("hwmon1/temp1_label"), "Package id 0\n").unwrap();
        fs::write(dir.join("hwmon1/temp1_input"), "54500\n").unwrap();
        fs::write(dir.join("hwmon1/temp2_label"), "Core 0\n").unwrap();
        fs::write(dir.join("hwmon1/temp2_input"), "62000\n").unwrap();

        assert_eq!(read_cpu_temp(&dir), Some(54.5));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_battery_uevent_charge_and_energy_forms() {
        let charge_form = "\
POWER_SUPPLY_NAME=BAT1
POWER_SUPPLY_TYPE=Battery
POWER_SUPPLY_STATUS=Not charging
POWER_SUPPLY_PRESENT=1
POWER_SUPPLY_CYCLE_COUNT=4
POWER_SUPPLY_CHARGE_FULL_DESIGN=4640000
POWER_SUPPLY_CHARGE_FULL=4798000
POWER_SUPPLY_CAPACITY=100
POWER_SUPPLY_MODEL_NAME=FRANEDA
POWER_SUPPLY_MANUFACTURER=ATC
";
        let bat = parse_battery_uevent("BAT1", charge_form).expect("battery");
        assert_eq!(bat.charge_percent, Some(100));
        assert_eq!(bat.cycle_count, Some(4));
        assert_eq!(bat.model.as_deref(), Some("ATC FRANEDA"));
        assert!(bat.health_percent.unwrap() > 100.0);
        assert!(!bat.degraded());

        let degraded_form = "\
POWER_SUPPLY_TYPE=Battery
POWER_SUPPLY_STATUS=Discharging
POWER_SUPPLY_PRESENT=1
POWER_SUPPLY_CYCLE_COUNT=612
POWER_SUPPLY_ENERGY_FULL_DESIGN=60000000
POWER_SUPPLY_ENERGY_FULL=45000000
POWER_SUPPLY_POWER_NOW=14500000
POWER_SUPPLY_CAPACITY=62
";
        let bat2 = parse_battery_uevent("BAT0", degraded_form).expect("degraded");
        assert!((bat2.health_percent.unwrap() - 75.0).abs() < 0.01);
        assert!(bat2.degraded());
        assert_eq!(bat2.power_watts, Some(14.5));
    }

    #[test]
    fn parses_udisks_nvme_and_ata_and_skips_removable() {
        let managed = serde_json::json!({
            "type": "a{oa{sa{sv}}}",
            "data": [{
                "/org/freedesktop/UDisks2/block_devices/nvme0n1": {
                    "org.freedesktop.UDisks2.Block": {
                        "Drive": {"type": "o", "data": "/org/freedesktop/UDisks2/drives/NVME_1"},
                        "Device": {"type": "ay", "data": [47,100,101,118,47,110,118,109,101,48,110,49,0]}
                    }
                },
                "/org/freedesktop/UDisks2/block_devices/nvme0n1p1": {
                    "org.freedesktop.UDisks2.Block": {
                        "Drive": {"type": "o", "data": "/org/freedesktop/UDisks2/drives/NVME_1"},
                        "Device": {"type": "ay", "data": [47,100,101,118,47,110,118,109,101,48,110,49,112,49,0]}
                    },
                    "org.freedesktop.UDisks2.Partition": {}
                },
                "/org/freedesktop/UDisks2/block_devices/sda": {
                    "org.freedesktop.UDisks2.Block": {
                        "Drive": {"type": "o", "data": "/org/freedesktop/UDisks2/drives/ATA_1"},
                        "Device": {"type": "ay", "data": [47,100,101,118,47,115,100,97,0]}
                    }
                },
                "/org/freedesktop/UDisks2/drives/NVME_1": {
                    "org.freedesktop.UDisks2.Drive": {
                        "Vendor": {"type": "s", "data": ""},
                        "Model": {"type": "s", "data": "SLEG 900 1TB"},
                        "Size": {"type": "t", "data": 1024209543168u64},
                        "RotationRate": {"type": "i", "data": 0},
                        "Removable": {"type": "b", "data": false},
                        "Optical": {"type": "b", "data": false}
                    },
                    "org.freedesktop.UDisks2.NVMe.Controller": {
                        "SmartPowerOnHours": {"type": "t", "data": 265},
                        "SmartTemperature": {"type": "q", "data": 318},
                        "SmartCriticalWarning": {"type": "as", "data": []},
                        "SmartSelftestStatus": {"type": "s", "data": "success"}
                    }
                },
                "/org/freedesktop/UDisks2/drives/ATA_1": {
                    "org.freedesktop.UDisks2.Drive": {
                        "Vendor": {"type": "s", "data": "WDC"},
                        "Model": {"type": "s", "data": "WD40EFRX"},
                        "Size": {"type": "t", "data": 4000787030016u64},
                        "RotationRate": {"type": "i", "data": 5400},
                        "Removable": {"type": "b", "data": false},
                        "Optical": {"type": "b", "data": false}
                    },
                    "org.freedesktop.UDisks2.Drive.Ata": {
                        "SmartSupported": {"type": "b", "data": true},
                        "SmartEnabled": {"type": "b", "data": true},
                        "SmartFailing": {"type": "b", "data": false},
                        "SmartTemperature": {"type": "d", "data": 309.15},
                        "SmartPowerOnSeconds": {"type": "t", "data": 3600000u64},
                        "SmartNumBadSectors": {"type": "x", "data": 2},
                        "SmartNumAttributesFailing": {"type": "i", "data": 0},
                        "SmartSelftestStatus": {"type": "s", "data": "success"}
                    }
                },
                "/org/freedesktop/UDisks2/drives/USB_STICK": {
                    "org.freedesktop.UDisks2.Drive": {
                        "Model": {"type": "s", "data": "SanDisk Ultra"},
                        "Size": {"type": "t", "data": 64000000000u64},
                        "Removable": {"type": "b", "data": true},
                        "Optical": {"type": "b", "data": false}
                    }
                }
            }]
        })
        .to_string();

        let nvme_attrs = serde_json::json!({
            "type": "a{sv}",
            "data": [{
                "avail_spare": {"type": "y", "data": 100},
                "spare_thresh": {"type": "y", "data": 10},
                "percent_used": {"type": "y", "data": 1},
                "total_data_read": {"type": "t", "data": 3196819968000u64},
                "total_data_written": {"type": "t", "data": 4487165440000u64},
                "power_cycles": {"type": "t", "data": 1871},
                "unsafe_shutdowns": {"type": "t", "data": 10},
                "media_errors": {"type": "t", "data": 0}
            }]
        })
        .to_string();

        let drives = parse_udisks_managed_objects(&managed, |path| {
            (path == "/org/freedesktop/UDisks2/drives/NVME_1").then(|| nvme_attrs.clone())
        });
        assert_eq!(drives.len(), 2, "removable USB stick skipped");

        let nvme = &drives[0];
        assert_eq!(nvme.device.as_deref(), Some("nvme0n1"));
        assert_eq!(nvme.kind, DriveKind::Nvme);
        assert_eq!(nvme.status, HealthStatus::Healthy);
        assert_eq!(nvme.life_used_percent, Some(1));
        assert_eq!(nvme.life_remaining_percent(), Some(99));
        assert_eq!(nvme.available_spare_percent, Some(100));
        assert_eq!(nvme.data_written_bytes, Some(4_487_165_440_000));
        assert_eq!(nvme.power_on_hours, Some(265));
        assert_eq!(nvme.power_cycles, Some(1871));
        assert_eq!(nvme.unsafe_shutdowns, Some(10));
        assert!((nvme.temp_celsius.unwrap() - 44.85).abs() < 0.1);

        let ata = &drives[1];
        assert_eq!(ata.device.as_deref(), Some("sda"));
        assert_eq!(ata.kind, DriveKind::Hdd);
        assert_eq!(ata.model, "WDC WD40EFRX");
        assert_eq!(ata.status, HealthStatus::Warning, "2 bad sectors triggers Warning");
        assert_eq!(ata.power_on_hours, Some(1000));
        assert_eq!(ata.bad_sectors, Some(2));
        assert!((ata.temp_celsius.unwrap() - 36.0).abs() < 0.1);
    }

    #[test]
    fn reads_drm_amd_gpu_sysfs_and_skips_nvidia() {
        let dir = std::env::temp_dir().join(format!("tasuke-drm-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let amd = dir.join("card0/device");
        fs::create_dir_all(amd.join("hwmon/hwmon0")).unwrap();
        fs::write(amd.join("vendor"), "0x1002\n").unwrap();
        fs::write(amd.join("uevent"), "DRIVER=amdgpu\nPCI_SLOT_NAME=0000:03:00.0\n").unwrap();
        fs::write(amd.join("gpu_busy_percent"), "37\n").unwrap();
        fs::write(amd.join("mem_info_vram_used"), "8589934592\n").unwrap();
        fs::write(amd.join("mem_info_vram_total"), "25769803776\n").unwrap();
        fs::write(amd.join("hwmon/hwmon0/temp1_input"), "51000\n").unwrap();
        fs::write(amd.join("hwmon/hwmon0/power1_average"), "112000000\n").unwrap();

        let nv = dir.join("card1/device");
        fs::create_dir_all(&nv).unwrap();
        fs::write(nv.join("vendor"), "0x10de\n").unwrap();

        let mut names = HashMap::new();
        names.insert("0000:03:00.0".to_owned(), ("AMD Radeon RX 7900 XTX".to_owned(), false));

        let gpus = read_drm_gpus(&dir, &names);
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].name, "Radeon RX 7900 XTX");
        assert!(!gpus[0].integrated);
        assert_eq!(gpus[0].busy_percent, Some(37.0));
        assert_eq!(gpus[0].vram_used_bytes, Some(8_589_934_592));
        assert_eq!(gpus[0].vram_total_bytes, Some(25_769_803_776));
        assert_eq!(gpus[0].temp_celsius, Some(51.0));
        assert_eq!(gpus[0].power_watts, Some(112.0));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn collector_caches_live_snapshots_within_ttl() {
        let collector = TelemetryCollector::new();
        let first = collector.collect(false);
        assert!(first.collected_at_ms > 0);
        assert!(first.cpu.threads > 0);
        assert!(first.memory.is_some());
        let second = collector.collect(false);
        assert_eq!(
            first.collected_at_ms, second.collected_at_ms,
            "second call within PERF_CACHE_TTL returns cached snapshot"
        );
    }
}

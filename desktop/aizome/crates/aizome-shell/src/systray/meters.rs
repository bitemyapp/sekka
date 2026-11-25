//! The CPU and memory meters: samples taken off the shell's thread every
//! two seconds, turned into whole-point bar heights so a meter repaints
//! only when a bar visibly moves. Their tooltip's numbers move more often
//! than that, so those wake the shell only while the pointer's over them.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use aizome_sys::sysinfo::{CpuInfo, CpuSampler, CpuUsage, LoadAverage, Memory, cpu_info, load_average, memory};

/// The meters' track height, in points.
pub const TRACK: f64 = 14.0;
/// At most this many CPU bars; more cores share bars (each the busiest of
/// its share).
pub const MAX_BARS: usize = 8;
/// A core at or above this is hot (amber).
pub const HOT: f32 = 60.0;

/// One reading of both meters.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    /// Each bar's load, 0–100.
    pub cores: Vec<f32>,
    /// Memory in use, 0–100.
    pub memory: f32,
    pub total: f32,
    pub detail: Detail,
}

/// What the tooltip tells beyond the bars; what couldn't be read is left
/// out of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Detail {
    pub cpu: CpuInfo,
    /// The busiest logical CPU's load, 0–100.
    pub busiest: Option<f32>,
    /// The fastest clock among them now.
    pub mhz: Option<u32>,
    pub load: Option<LoadAverage>,
    pub memory: Option<Memory>,
}

impl Reading {
    /// The bars' heights in whole points (at least 1 for a live core, as
    /// the boards draw idle cores).
    pub fn bar_heights(&self) -> Vec<u8> {
        self.cores.iter().map(|l| height(*l)).collect()
    }

    pub fn memory_height(&self) -> u8 {
        height(self.memory)
    }

    pub fn hot(&self) -> Vec<bool> {
        self.cores.iter().map(|l| *l >= HOT).collect()
    }

    /// The meters' tooltip, for those of them that show.
    pub fn tip(&self, cpu: bool, memory: bool) -> String {
        let d = &self.detail;
        let mut lines = Vec::new();
        if cpu {
            lines.extend(d.cpu.display_name());
            let mut line = format!("CPU {:.0}%", self.total);
            let threads = d.cpu.threads;
            match d.cpu.cores {
                Some(c) if c != threads && threads > 0 => {
                    line.push_str(&format!(" of {}, {}", count(c, "core"), count(threads, "thread")));
                }
                _ if threads > 0 => line.push_str(&format!(" of {}", count(threads, "core"))),
                _ => {}
            }
            lines.push(line);
            if let Some(b) = d.busiest {
                // Threads are what's sampled, where a core runs several.
                let what = if d.cpu.cores.is_some_and(|c| c != threads) { "thread" } else { "core" };
                lines.push(format!("Busiest {what} {b:.0}%"));
            }
            if let Some(mhz) = d.mhz {
                lines.push(format!("Fastest clock {:.1} GHz", f64::from(mhz) / 1000.0));
            }
            if let Some(l) = d.load {
                lines.push(format!("Load {:.2}, {:.2}, {:.2}", l.one, l.five, l.fifteen));
            }
        }
        if memory {
            match &d.memory {
                Some(m) => {
                    lines.push(format!("Memory {:.0}%, {} of {}", self.memory, gib(m.used), gib(m.total)));
                    if m.swap_total > 0 {
                        lines.push(format!("Swap {} of {}", gib(m.swap_used), gib(m.swap_total)));
                    }
                }
                None => lines.push(format!("Memory {:.0}%", self.memory)),
            }
        }
        lines.join("\n")
    }
}

fn count(n: u32, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// A size as Myaku gives it.
fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
}

/// Between the shell and the thread taking the readings: the last one
/// taken, and whether the tooltip's numbers are wanted as they change.
#[derive(Debug, Default)]
pub struct Watch {
    wanted: AtomicBool,
    latest: Mutex<Option<Reading>>,
}

impl Watch {
    /// The pointer came over the meters (or left them).
    pub fn want(&self, on: bool) {
        self.wanted.store(on, Ordering::Relaxed);
    }

    pub fn wanted(&self) -> bool {
        self.wanted.load(Ordering::Relaxed)
    }

    /// The last reading taken, whether or not it was sent.
    pub fn latest(&self) -> Option<Reading> {
        self.latest.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn keep(&self, r: &Reading) {
        *self.latest.lock().unwrap_or_else(PoisonError::into_inner) = Some(r.clone());
    }
}

/// Which readings the shell hears of: those that change a bar, so an idle
/// machine doesn't redraw, and, while the tooltip's numbers are wanted,
/// those that change them.
#[derive(Default)]
pub struct Gate {
    bars: Option<(Vec<u8>, Vec<bool>, u8)>,
    tip: Option<String>,
}

impl Gate {
    pub fn passes(&mut self, r: &Reading, watch: &Watch) -> bool {
        watch.keep(r);
        let bars = Some((r.bar_heights(), r.hot(), r.memory_height()));
        let tip = watch.wanted().then(|| r.tip(true, true));
        let passes = bars != self.bars || (tip.is_some() && tip != self.tip);
        (self.bars, self.tip) = (bars, tip);
        passes
    }
}

fn height(load: f32) -> u8 {
    ((load.clamp(0.0, 100.0) / 100.0 * TRACK as f32).round() as u8).clamp(1, TRACK as u8)
}

/// Loads per bar from per-core loads: cores split as evenly as they go
/// into at most [`MAX_BARS`] bars.
pub fn bars(cores: &[f32]) -> Vec<f32> {
    if cores.len() <= MAX_BARS {
        return cores.to_vec();
    }
    let n = MAX_BARS;
    (0..n)
        .map(|b| {
            let lo = b * cores.len() / n;
            let hi = (b + 1) * cores.len() / n;
            cores[lo..hi].iter().copied().fold(0.0, f32::max)
        })
        .collect()
}

/// Takes readings; lives on a background thread.
pub struct Sampler {
    cpu: CpuSampler,
    info: CpuInfo,
}

impl Default for Sampler {
    fn default() -> Self {
        Sampler::new()
    }
}

impl Sampler {
    pub fn new() -> Sampler {
        let mut cpu = CpuSampler::new();
        // The first sample has nothing to compare with.
        let _ = cpu.sample();
        Sampler { cpu, info: cpu_info() }
    }

    pub fn read(&mut self) -> Reading {
        let usage: CpuUsage = self.cpu.sample();
        let per_core: Vec<f32> = usage.cores.iter().map(|c| c.percent).collect();
        let memory = memory().ok();
        Reading {
            cores: bars(&per_core),
            memory: memory.as_ref().map_or(0.0, Memory::used_percent),
            total: usage.total,
            detail: Detail {
                cpu: self.info.clone(),
                busiest: per_core.iter().copied().reduce(f32::max),
                mhz: usage.cores.iter().filter_map(|c| c.frequency_mhz).max(),
                load: load_average().ok(),
                memory,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_cores_share_bars() {
        let cores: Vec<f32> = (0..32).map(|i| if i == 13 { 90.0 } else { 5.0 }).collect();
        let b = bars(&cores);
        assert_eq!(b.len(), MAX_BARS);
        assert_eq!(b[3], 90.0, "the busiest core of a share shows");
        assert_eq!(bars(&[10.0, 20.0]), [10.0, 20.0]);
    }

    #[test]
    fn heights_are_whole_points_and_never_vanish() {
        let r = Reading { cores: vec![0.0, 50.0, 100.0, 71.0], memory: 38.0, total: 30.0, detail: Detail::default() };
        assert_eq!(r.bar_heights(), [1, 7, 14, 10]);
        assert_eq!(r.memory_height(), 5);
        assert_eq!(r.hot(), [false, false, true, true]);
    }

    #[test]
    fn the_sampler_reads_this_machine() {
        let mut s = Sampler::new();
        let r = s.read();
        assert!(!r.cores.is_empty());
        assert!(r.memory > 0.0 && r.memory <= 100.0);
        assert!(r.detail.cpu.threads > 0 && r.detail.busiest.is_some() && r.detail.memory.is_some());
    }

    fn reading() -> Reading {
        const GIB: u64 = 1 << 30;
        Reading {
            cores: vec![18.0, 71.0],
            memory: 38.0,
            total: 22.4,
            detail: Detail {
                cpu: CpuInfo {
                    model: Some("AMD Ryzen 7 7840U".into()),
                    cores: Some(8),
                    threads: 16,
                    ..CpuInfo::default()
                },
                busiest: Some(71.0),
                mhz: Some(4630),
                load: Some(LoadAverage { one: 1.19, five: 3.15, fifteen: 2.25, ..LoadAverage::default() }),
                memory: Some(Memory {
                    total: 32 * GIB,
                    used: 12 * GIB,
                    swap_total: 8 * GIB,
                    swap_used: GIB / 2,
                    ..Memory::default()
                }),
            },
        }
    }

    #[test]
    fn the_tooltip_tells_what_the_meters_shown_stand_for() {
        let r = reading();
        assert_eq!(
            r.tip(true, true),
            "AMD Ryzen 7 7840U\nCPU 22% of 8 cores, 16 threads\nBusiest thread 71%\nFastest clock 4.6 GHz\n\
             Load 1.19, 3.15, 2.25\nMemory 38%, 12.0 GiB of 32.0 GiB\nSwap 0.5 GiB of 8.0 GiB"
        );
        assert_eq!(r.tip(false, true), "Memory 38%, 12.0 GiB of 32.0 GiB\nSwap 0.5 GiB of 8.0 GiB");
        assert!(!r.tip(true, false).contains("Memory"));
    }

    #[test]
    fn the_tooltip_leaves_out_what_could_not_be_read() {
        let mut r = Reading { detail: Detail::default(), ..reading() };
        assert_eq!(r.tip(true, true), "CPU 22%\nMemory 38%");
        // A virtual machine: one thread a core, no clock, no swap.
        r.detail.cpu = CpuInfo { cores: Some(4), threads: 4, ..CpuInfo::default() };
        r.detail.busiest = Some(40.0);
        assert_eq!(r.tip(true, false), "CPU 22% of 4 cores\nBusiest core 40%");
        r.detail.cpu = CpuInfo { cores: None, threads: 1, ..CpuInfo::default() };
        assert_eq!(r.tip(true, false), "CPU 22% of 1 core\nBusiest core 40%");
    }

    #[test]
    fn numbers_no_bar_shows_wake_the_shell_only_while_the_tooltip_wants_them() {
        let (watch, mut gate) = (Watch::default(), Gate::default());
        assert!(watch.latest().is_none());
        let mut r = reading();
        assert!(gate.passes(&r, &watch), "the first");
        r.total = 23.0;
        assert!(!gate.passes(&r, &watch), "no bar moved");
        assert_eq!(watch.latest().as_ref(), Some(&r), "kept for when the pointer comes");
        watch.want(true);
        r.total = 24.0;
        assert!(gate.passes(&r, &watch));
        assert!(!gate.passes(&r, &watch), "nothing changed");
        watch.want(false);
        r.total = 25.0;
        assert!(!gate.passes(&r, &watch));
        r.memory = 90.0;
        assert!(gate.passes(&r, &watch), "a bar moved");
    }
}

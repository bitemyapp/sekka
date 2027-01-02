//! External monitors' brightness over DDC/CI, through `ddcutil`.
//!
//! One worker thread runs every `ddcutil` command: it detects monitors and
//! reads their levels at startup and every [`REFRESH_INTERVAL`], and applies
//! queued brightness changes one at a time, keeping only the latest level
//! for each monitor between runs. A monitor is addressed by its I2C bus when
//! `ddcutil detect` names one (else by its display number), so reads and
//! writes skip `ddcutil`'s slow detection step.

use crate::error::{Error, Result};
use crate::service::{Done, Model, Stop, Task, Wake, lock, service_handle};
use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// External monitors are re-read this often so changes made with their own
/// buttons show up, without keeping a `ddcutil` process busy continuously.
const REFRESH_INTERVAL: Duration = Duration::from_secs(60);
/// A burst of writes (a slider being dragged) waits this long so only its
/// last level reaches the monitor.
const COALESCE_DELAY: Duration = Duration::from_millis(40);
/// VCP code 0x10: brightness.
const BRIGHTNESS_VCP: &str = "10";

/// The external monitors.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DdcState {
    pub devices: Vec<DdcDevice>,
}

/// One external monitor, by its DRM connector.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DdcDevice {
    /// The DRM connector without its `cardN-` prefix (`DP-1`).
    pub id: String,
    /// The EDID model, or the `id` when the monitor has no model.
    pub model: String,
    pub brightness: u32,
    pub max_brightness: u32,
}

impl DdcDevice {
    /// The level as a fraction, 0.0–1.0.
    pub fn fraction(&self) -> f32 {
        fraction_of(self.brightness, self.max_brightness)
    }

    /// The raw level for a fraction.
    pub fn level_for(&self, fraction: f32) -> u32 {
        let fraction = if fraction.is_finite() { fraction.clamp(0.0, 1.0) } else { 0.0 };
        (fraction * self.max_brightness as f32).round() as u32
    }
}

fn fraction_of(brightness: u32, max: u32) -> f32 {
    if max == 0 { 0.0 } else { brightness as f32 / max as f32 }
}

/// The next level for a brightness key: a step of `step` (a fraction of the
/// maximum), snapping to a grid multiple within 0.02, down to 0%.
pub fn stepped(device: &DdcDevice, step: f32) -> u32 {
    if device.max_brightness == 0 || !step.is_finite() || step == 0.0 {
        return device.brightness;
    }
    let size = step.abs();
    let fraction = device.fraction();
    let steps = fraction / size;
    let near = steps.round();
    let base = if (fraction - near * size).abs() < 0.02 {
        near
    } else if step > 0.0 {
        steps.floor()
    } else {
        steps.ceil()
    };
    let next = ((base + step.signum()) * size).clamp(0.0, 1.0);
    device.level_for(next).min(device.max_brightness)
}

/// One display in `ddcutil detect`'s output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DetectedMonitor {
    display: u32,
    bus: Option<u32>,
    id: String,
    model: String,
}

#[derive(Default)]
struct Block {
    display: u32,
    bus: Option<u32>,
    connector: Option<String>,
    model: Option<String>,
}

/// Monitors in `ddcutil detect`'s output.
pub(crate) fn parse_detect(text: &str) -> Vec<DetectedMonitor> {
    let mut found = Vec::new();
    let mut block: Option<Block> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Display ") {
            let display = rest.split_whitespace().next().and_then(|n| n.parse::<u32>().ok());
            if let Some(display) = display {
                if let Some(previous) = block.take() {
                    finish_block(previous, &mut found);
                }
                block = Some(Block { display, ..Block::default() });
            }
            continue;
        }
        let Some(block) = block.as_mut() else { continue };
        let Some((key, value)) = line.split_once(':') else { continue };
        match key.trim() {
            "I2C bus" => block.bus = bus_of(value),
            "DRM_connector" | "DRM connector" => block.connector = Some(value.trim().to_owned()),
            "Model" => block.model = Some(value.trim().to_owned()),
            _ => {}
        }
    }
    if let Some(block) = block {
        finish_block(block, &mut found);
    }
    found
}

/// The bus number at the end of an I2C device path (`/dev/i2c-10` is 10).
fn bus_of(value: &str) -> Option<u32> {
    let (_, rest) = value.trim().rsplit_once("i2c-")?;
    if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

fn finish_block(block: Block, found: &mut Vec<DetectedMonitor>) {
    let Some(connector) = block.connector.filter(|connector| !connector.is_empty()) else { return };
    let Some(model) = block.model else { return };
    let id = connector_id(&connector);
    if id.is_empty() {
        return;
    }
    let model = if model.is_empty() { id.clone() } else { model };
    found.push(DetectedMonitor { display: block.display, bus: block.bus, id, model });
}

/// `card1-DP-1` is `DP-1`; a connector without a card prefix is unchanged.
fn connector_id(raw: &str) -> String {
    let raw = raw.trim();
    if let Some(rest) = raw.strip_prefix("card")
        && let Some((number, id)) = rest.split_once('-')
        && !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit())
    {
        return id.to_owned();
    }
    raw.to_owned()
}

/// The current and maximum brightness in `ddcutil getvcp 10`'s output.
pub(crate) fn parse_getvcp(text: &str) -> Option<(u32, u32)> {
    let current = value_after(text, "current value")?;
    let max = value_after(text, "max value")?;
    Some((current, max))
}

fn value_after(text: &str, label: &str) -> Option<u32> {
    let rest = &text[text.find(label)? + label.len()..];
    let after = &rest[rest.find('=')? + 1..];
    let digits = after.trim_start();
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    digits[..end].parse().ok()
}

fn run(args: &[&str]) -> Result<String> {
    let out = std::process::Command::new("ddcutil")
        .args(args)
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| Error::Unavailable(format!("ddcutil: {error}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(Error::Command { program: "ddcutil".into(), message: stderr.trim().to_owned() });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn detect() -> Result<Vec<DetectedMonitor>> {
    let text = run(&["detect"])?;
    Ok(parse_detect(&text))
}

/// Where a monitor is addressed: its I2C bus, else its `ddcutil` display number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Target {
    display: u32,
    bus: Option<u32>,
}

fn targets_from(found: &[DetectedMonitor]) -> BTreeMap<String, Target> {
    found.iter().map(|m| (m.id.clone(), Target { display: m.display, bus: m.bus })).collect()
}

fn read_brightness(target: Target) -> Result<(u32, u32)> {
    let text = match target.bus {
        Some(bus) => {
            let bus = bus.to_string();
            run(&["getvcp", BRIGHTNESS_VCP, "--bus", bus.as_str()])?
        }
        None => {
            let display = target.display.to_string();
            run(&["getvcp", BRIGHTNESS_VCP, "--display", display.as_str()])?
        }
    };
    parse_getvcp(&text).ok_or_else(|| Error::Failed(format!("ddcutil getvcp: unexpected output: {}", text.trim())))
}

fn set_brightness(target: Target, level: u32) -> Result<()> {
    let level = level.to_string();
    match target.bus {
        Some(bus) => {
            let bus = bus.to_string();
            run(&["setvcp", BRIGHTNESS_VCP, level.as_str(), "--bus", bus.as_str(), "--noverify"]).map(|_| ())
        }
        None => {
            let display = target.display.to_string();
            run(&["setvcp", BRIGHTNESS_VCP, level.as_str(), "--display", display.as_str(), "--noverify"]).map(|_| ())
        }
    }
}

struct Queued {
    level: u32,
    max: u32,
    generation: u64,
    done: Done<f32>,
}

#[derive(Default)]
struct SharedState {
    pending: BTreeMap<String, Queued>,
    /// Bumped on every optimistic change of a monitor, so a read that ran
    /// while the slider moved can tell it's stale.
    generations: BTreeMap<String, u64>,
    refresh_requested: bool,
    redetect_requested: bool,
}

struct Shared {
    state: Mutex<SharedState>,
    wake: Condvar,
}

/// External monitors' brightness.
pub struct DdcMonitors {
    model: Arc<Model<DdcState>>,
    shared: Arc<Shared>,
    stop: Stop,
}

service_handle!(DdcMonitors, DdcState);

impl DdcMonitors {
    /// Start following the DDC/CI monitors `ddcutil` finds.
    pub fn new(wake: Wake) -> DdcMonitors {
        let model = Arc::new(Model::new(DdcState::default(), wake));
        let shared = Arc::new(Shared { state: Mutex::new(SharedState::default()), wake: Condvar::new() });
        let stop = Stop::default();
        {
            let model = model.clone();
            let shared = shared.clone();
            let stop = stop.clone();
            let _ =
                std::thread::Builder::new().name("aizome-sys ddc".into()).spawn(move || worker(&model, &shared, &stop));
        }
        DdcMonitors { model, shared, stop }
    }

    /// Whether there are external monitors to control.
    pub fn available(&self) -> bool {
        !self.model.get().devices.is_empty()
    }

    /// Set a monitor to a fraction of its maximum; the snapshot shows the
    /// new level at once, and the result is the fraction written.
    pub fn set_fraction(&self, id: &str, fraction: f32) -> Task<f32> {
        let Some(device) = self.model.get().devices.iter().find(|d| d.id == id).cloned() else {
            return Task::ready(Err(Error::NotFound(id.to_owned())));
        };
        let level = device.level_for(fraction);
        self.queue(vec![(id.to_owned(), level, device.max_brightness)]).pop().expect("one queued write")
    }

    /// Set every monitor to a fraction of its maximum.
    pub fn set_all(&self, fraction: f32) {
        let devices = self.model.get().devices.clone();
        let levels = devices.iter().map(|d| (d.id.clone(), d.level_for(fraction), d.max_brightness)).collect();
        self.queue(levels);
    }

    /// Step one monitor by `delta` (a fraction of its maximum); returns the
    /// new fraction.
    pub fn step(&self, id: &str, delta: f32) -> Option<f32> {
        let device = self.model.get().devices.iter().find(|d| d.id == id).cloned()?;
        let level = stepped(&device, delta);
        let fraction = fraction_of(level, device.max_brightness);
        self.queue(vec![(id.to_owned(), level, device.max_brightness)]);
        Some(fraction)
    }

    /// Step every monitor by `delta`; returns the new average fraction.
    pub fn step_all(&self, delta: f32) -> Option<f32> {
        let devices = self.model.get().devices.clone();
        if devices.is_empty() {
            return None;
        }
        let mut total = 0.0;
        let mut levels = Vec::with_capacity(devices.len());
        for device in &devices {
            let level = stepped(device, delta);
            total += fraction_of(level, device.max_brightness);
            levels.push((device.id.clone(), level, device.max_brightness));
        }
        self.queue(levels);
        Some(total / devices.len() as f32)
    }

    /// Re-read the known monitors' levels soon (when the Display panel opens).
    pub fn refresh(&self) {
        lock(&self.shared.state).refresh_requested = true;
        self.shared.wake.notify_one();
    }

    /// Detect the monitors and their buses again (when outputs changed).
    pub fn redetect(&self) {
        lock(&self.shared.state).redetect_requested = true;
        self.shared.wake.notify_one();
    }

    /// Show the new levels at once and queue one write per display,
    /// replacing any write not yet sent.
    fn queue(&self, levels: Vec<(String, u32, u32)>) -> Vec<Task<f32>> {
        if levels.is_empty() {
            return Vec::new();
        }
        let wake = self.model.wake();
        let mut tasks = Vec::with_capacity(levels.len());
        let mut entries = Vec::with_capacity(levels.len());
        for (id, level, max) in levels {
            let (task, done) = Task::pending(wake.clone());
            tasks.push(task);
            entries.push((id, level, max, done));
        }
        let superseded = {
            let mut state = lock(&self.shared.state);
            {
                let shown: BTreeMap<&str, u32> =
                    entries.iter().map(|(id, level, _, _)| (id.as_str(), *level)).collect();
                self.model.update(|m| {
                    for d in &mut m.devices {
                        if let Some(&level) = shown.get(d.id.as_str()) {
                            d.brightness = level;
                        }
                    }
                });
            }
            let mut superseded = Vec::new();
            for (id, level, max, done) in entries {
                let generation = {
                    let g = state.generations.entry(id.clone()).or_default();
                    *g += 1;
                    *g
                };
                if let Some(old) = state.pending.insert(id, Queued { level, max, generation, done }) {
                    superseded.push(old);
                }
            }
            superseded
        };
        for old in superseded {
            drop(old.done);
        }
        self.shared.wake.notify_one();
        tasks
    }
}

impl Drop for DdcMonitors {
    fn drop(&mut self) {
        self.stop.stop();
        self.shared.wake.notify_all();
    }
}

fn worker(model: &Model<DdcState>, shared: &Shared, stop: &Stop) {
    let mut targets = BTreeMap::new();
    let mut next_refresh = Instant::now();
    let mut startup = true;
    while !stop.stopped() {
        // Let a burst of changes settle into one write.
        {
            let mut state = lock(&shared.state);
            if !state.pending.is_empty() {
                let deadline = Instant::now() + COALESCE_DELAY;
                while !state.pending.is_empty() && !stop.stopped() {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    state = shared.wake.wait_timeout(state, left).unwrap_or_else(|e| e.into_inner()).0;
                }
            }
        }
        if stop.stopped() {
            break;
        }
        let pending = {
            let mut state = lock(&shared.state);
            std::mem::take(&mut state.pending)
        };
        for (id, queued) in pending {
            let current = lock(&shared.state).generations.get(&id).copied() == Some(queued.generation);
            let result =
                if current { apply_set(&mut targets, &id, queued.level, queued.max) } else { Err(Error::Cancelled) };
            queued.done.finish(result);
        }
        if stop.stopped() {
            break;
        }
        let (refresh_requested, redetect_requested) = {
            let mut state = lock(&shared.state);
            (std::mem::take(&mut state.refresh_requested), std::mem::take(&mut state.redetect_requested))
        };
        let due = Instant::now() >= next_refresh;
        if startup || redetect_requested {
            startup = false;
            detect_and_read(model, shared, &mut targets);
            next_refresh = Instant::now() + REFRESH_INTERVAL;
        } else if refresh_requested || due {
            if refresh_requested && targets.is_empty() {
                detect_and_read(model, shared, &mut targets);
            } else if !targets.is_empty() {
                refresh_levels(model, shared, &mut targets);
            }
            if due {
                next_refresh = Instant::now() + REFRESH_INTERVAL;
            }
        }
        let state = lock(&shared.state);
        let has_work = !state.pending.is_empty() || state.refresh_requested || state.redetect_requested;
        if has_work || stop.stopped() {
            continue;
        }
        let timeout = next_refresh.saturating_duration_since(Instant::now());
        let _ = shared.wake.wait_timeout_while(state, timeout, |state| {
            state.pending.is_empty() && !state.refresh_requested && !state.redetect_requested && !stop.stopped()
        });
    }
}

/// Detect monitors, read their levels and replace the snapshot. A transient
/// `detect` failure keeps what we knew; only an empty detection or no
/// `ddcutil` at all clears it.
fn detect_and_read(model: &Model<DdcState>, shared: &Shared, targets: &mut BTreeMap<String, Target>) {
    let found = match detect() {
        Ok(found) => found,
        Err(Error::Unavailable(_)) => {
            targets.clear();
            model.set_if_changed(DdcState::default());
            return;
        }
        Err(_) => return,
    };
    *targets = targets_from(&found);
    let before = lock(&shared.state).generations.clone();
    let mut devices = Vec::new();
    for monitor in found {
        let target = Target { display: monitor.display, bus: monitor.bus };
        let Ok((current, max)) = read_brightness(target) else { continue };
        if max == 0 {
            continue;
        }
        devices.push(DdcDevice {
            id: monitor.id,
            model: monitor.model,
            brightness: current.min(max),
            max_brightness: max,
        });
    }
    devices.sort_by(|a, b| a.id.cmp(&b.id));
    let state = lock(&shared.state);
    let previous = model.get();
    for d in &mut devices {
        let generation = state.generations.get(&d.id).copied().unwrap_or(0);
        let read_at = before.get(&d.id).copied().unwrap_or(0);
        let busy = state.pending.contains_key(&d.id) || generation != read_at;
        if busy && let Some(old) = previous.devices.iter().find(|o| o.id == d.id) {
            d.brightness = old.brightness;
        }
    }
    model.set_if_changed(DdcState { devices });
}

/// Read the known monitors' levels over their buses, keeping any monitor
/// whose slider moved while its read was running.
fn refresh_levels(model: &Model<DdcState>, shared: &Shared, targets: &mut BTreeMap<String, Target>) {
    let before = lock(&shared.state).generations.clone();
    let devices = model.get().devices.clone();
    let mut reads: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    let mut stale_bus = false;
    for device in &devices {
        let Some(target) = targets.get(&device.id).copied() else {
            stale_bus = true;
            break;
        };
        match read_brightness(target) {
            Ok((current, max)) if max > 0 => {
                reads.insert(device.id.clone(), (current.min(max), max));
            }
            Ok(_) => {}
            Err(_) if target.bus.is_some() => {
                stale_bus = true;
                break;
            }
            Err(_) => {}
        }
    }
    if stale_bus {
        // A bus may have moved after a replug: detect once and read again.
        detect_and_read(model, shared, targets);
        return;
    }
    let state = lock(&shared.state);
    let mut next = (*model.get()).clone();
    for d in &mut next.devices {
        let Some(&(brightness, max)) = reads.get(&d.id) else { continue };
        let generation = state.generations.get(&d.id).copied().unwrap_or(0);
        let read_at = before.get(&d.id).copied().unwrap_or(0);
        if generation == read_at && !state.pending.contains_key(&d.id) {
            d.brightness = brightness;
            d.max_brightness = max;
        }
    }
    model.set_if_changed(next);
}

fn apply_set(targets: &mut BTreeMap<String, Target>, id: &str, level: u32, max: u32) -> Result<f32> {
    let Some(target) = targets.get(id).copied() else {
        return Err(Error::NotFound(id.to_owned()));
    };
    match set_brightness(target, level) {
        Ok(()) => Ok(fraction_of(level, max)),
        Err(error) => {
            // The bus number may have shifted after a replug: detect once
            // and retry with the fresh bus if the connector is still there.
            let Ok(found) = detect() else { return Err(error) };
            *targets = targets_from(&found);
            let Some(target) = targets.get(id).copied() else { return Err(error) };
            set_brightness(target, level)?;
            Ok(fraction_of(level, max))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DETECT: &str = "\
Display 1
   I2C bus:  /dev/i2c-10
   DRM_connector:           card1-DP-1
   EDID synopsis:
      Mfg id:               AOC - UNK
      Model:                Q27G2SG4
      Serial number:        PKIN7XA000469
   VCP version:         2.2

Display 2
   I2C bus:  /dev/i2c-11
   DRM_connector:           card1-DP-3
   EDID synopsis:
      Mfg id:               AOC - UNK
      Model:                2250W
      Serial number:        PKIN7XA000470
   VCP version:         2.0
";

    #[test]
    fn detect_parses_displays_and_strips_the_card_prefix() {
        assert_eq!(
            parse_detect(DETECT),
            vec![
                DetectedMonitor { display: 1, bus: Some(10), id: "DP-1".into(), model: "Q27G2SG4".into() },
                DetectedMonitor { display: 2, bus: Some(11), id: "DP-3".into(), model: "2250W".into() },
            ]
        );
    }

    #[test]
    fn detect_keeps_the_display_number_when_the_bus_is_missing() {
        let text = "\
Display 3
   I2C bus:  /dev/i2c-12

Display 4
   DRM_connector:           card1-HDMI-1

Display 5
   I2C bus:  /dev/i2c-nope
   DRM_connector:           card1-DP-5
   EDID synopsis:
      Model:
";
        assert_eq!(
            parse_detect(text),
            vec![DetectedMonitor { display: 5, bus: None, id: "DP-5".into(), model: "DP-5".into() }]
        );
        assert!(parse_detect("").is_empty());
        assert!(parse_detect("not ddcutil output").is_empty());
    }

    #[test]
    fn getvcp_reads_current_and_max_with_any_spacing() {
        let sample = "VCP code 0x10 (Brightness                    ): current value =     0, max value =   100\n";
        assert_eq!(parse_getvcp(sample), Some((0, 100)));
        assert_eq!(parse_getvcp("VCP code 0x10 (Brightness): current value = 42, max value = 100"), Some((42, 100)));
        assert_eq!(parse_getvcp("VCP code 0x10 (Brightness): current value = 17, max value =    50"), Some((17, 50)));
        assert_eq!(parse_getvcp("VCP code 0x10: DDC communication failed"), None);
        assert_eq!(parse_getvcp("current value = 5"), None);
    }

    #[test]
    fn fractions_and_levels_clamp() {
        let device = DdcDevice { id: "DP-1".into(), model: "Q27G2SG4".into(), brightness: 25, max_brightness: 100 };
        assert!((device.fraction() - 0.25).abs() < 1e-6);
        assert_eq!(device.level_for(0.5), 50);
        assert_eq!(device.level_for(2.0), 100);
        assert_eq!(device.level_for(f32::NAN), 0);
    }

    #[test]
    fn stepped_snaps_to_the_grid_and_reaches_zero() {
        let device = |brightness: u32| DdcDevice {
            id: "DP-1".into(),
            model: "Q27G2SG4".into(),
            brightness,
            max_brightness: 100,
        };
        assert_eq!(stepped(&device(0), 0.10), 10);
        assert_eq!(stepped(&device(0), -0.10), 0);
        assert_eq!(stepped(&device(49), 0.10), 60);
        assert_eq!(stepped(&device(49), -0.10), 40);
        assert_eq!(stepped(&device(45), 0.10), 50);
        assert_eq!(stepped(&device(5), -0.10), 0);
        assert_eq!(stepped(&device(100), 0.10), 100);
        assert_eq!(stepped(&device(50), 0.0), 50);
        let wide = DdcDevice { id: "DP-1".into(), model: "X".into(), brightness: 25, max_brightness: 50 };
        assert_eq!(stepped(&wide, 0.10), 30);
    }
}

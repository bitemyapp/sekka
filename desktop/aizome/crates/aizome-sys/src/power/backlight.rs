//! Screen brightness: backlights from `/sys/class/backlight`, read from
//! sysfs and set through logind's `Session.SetBrightness`, which needs no
//! root and no polkit prompt for the active session's user.
//!
//! A thread re-reads the levels when the kernel flags a change (it
//! notifies `actual_brightness` on changes) and blocks until then or shutdown.

use super::logind::{IFACE_SESSION, LOGIN1, session_path};
use crate::bus::{Bus, Opts};
use crate::error::{Error, Result};
use crate::service::{Model, Stop, Task, Wake, lock, service_handle};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const SYSFS: &str = "/sys/class/backlight";
/// Brightness keys never go below this fraction: an unlit panel looks
/// like a dead one.
pub const MIN_STEP_FRACTION: f32 = 0.01;

/// The backlights.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BacklightState {
    pub devices: Vec<BacklightDevice>,
}

impl BacklightState {
    /// The backlight to control: firmware interfaces first, then platform,
    /// then raw (the kernel's recommendation).
    pub fn primary(&self) -> Option<&BacklightDevice> {
        self.devices.iter().min_by_key(|d| match d.kind.as_str() {
            "firmware" => 0,
            "platform" => 1,
            _ => 2,
        })
    }
}

/// One backlight.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BacklightDevice {
    /// Its sysfs name (`intel_backlight`, `amdgpu_bl0`, `acpi_video0`).
    pub name: String,
    /// `firmware`, `platform` or `raw`.
    pub kind: String,
    pub brightness: u32,
    pub max_brightness: u32,
}

impl BacklightDevice {
    /// The level as a fraction, 0.0–1.0.
    pub fn fraction(&self) -> f32 {
        if self.max_brightness == 0 { 0.0 } else { self.brightness as f32 / self.max_brightness as f32 }
    }

    /// The raw level for a fraction.
    pub fn level_for(&self, fraction: f32) -> u32 {
        let fraction = if fraction.is_finite() { fraction.clamp(0.0, 1.0) } else { 0.0 };
        (fraction * self.max_brightness as f32).round() as u32
    }
}

/// Read every backlight under `root`.
pub(crate) fn read(root: &Path) -> Vec<BacklightDevice> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let number =
        |dir: &Path, name: &str| -> Option<u32> { std::fs::read_to_string(dir.join(name)).ok()?.trim().parse().ok() };
    let mut devices: Vec<BacklightDevice> = entries
        .flatten()
        .filter_map(|entry| {
            let dir = entry.path();
            let max_brightness = number(&dir, "max_brightness")?;
            let brightness = number(&dir, "brightness")?;
            Some(BacklightDevice {
                name: entry.file_name().to_string_lossy().into_owned(),
                kind: std::fs::read_to_string(dir.join("type"))
                    .map(|t| t.trim().to_owned())
                    .unwrap_or_else(|_| "raw".into()),
                brightness: brightness.min(max_brightness),
                max_brightness,
            })
        })
        .filter(|d| d.max_brightness > 0)
        .collect();
    devices.sort_by(|a, b| a.name.cmp(&b.name));
    devices
}

/// The next level for a brightness key: of `steps` evenly spaced levels,
/// the nearest above the current one, or below it. A backlight with fewer
/// levels than steps still changes at every press. Never below
/// [`MIN_STEP_FRACTION`], nor dark.
pub fn stepped(device: &BacklightDevice, steps: u32, up: bool) -> u32 {
    let (now, max) = (device.brightness, device.max_brightness);
    if max == 0 || steps == 0 {
        return now;
    }
    // Step `k` of `steps`, as a level.
    let level = |k: u32| ((u64::from(k) * u64::from(max) + u64::from(steps) / 2) / u64::from(steps)) as u32;
    if up {
        (1..=steps).map(level).find(|&l| l > now).unwrap_or(max)
    } else {
        let dimmest = device.level_for(MIN_STEP_FRACTION).max(1);
        (0..steps).rev().map(level).find(|&l| l < now).unwrap_or(0).max(dimmest)
    }
}

#[derive(Default)]
struct BacklightSync {
    next_ticket: u64,
    pending: std::collections::HashMap<String, u64>,
}

/// Reconcile a single failed `SetBrightness` request against sysfs without
/// clobbering other devices' pending optimistic updates, and invoke wake
/// callbacks only after releasing `sync`.
fn reconcile_failed(
    root: &Path,
    model: &Model<BacklightState>,
    sync: &Mutex<BacklightSync>,
    device_name: &str,
    ticket: u64,
) {
    let changed = {
        let mut guard = lock(sync);
        if guard.pending.get(device_name) != Some(&ticket) {
            false
        } else {
            guard.pending.remove(device_name);
            let actual = read(root).into_iter().find(|d| d.name == device_name);
            model.update_if_changed_silent(|state| match &actual {
                Some(real) => {
                    if let Some(d) = state.devices.iter_mut().find(|d| d.name == device_name) {
                        *d = real.clone();
                    } else {
                        state.devices.push(real.clone());
                        state.devices.sort_by(|a, b| a.name.cmp(&b.name));
                    }
                }
                None => state.devices.retain(|d| d.name != device_name),
            })
        }
    };
    if changed {
        model.notify();
    }
}

/// Screen backlights.
pub struct Backlight {
    bus: Option<Bus>,
    session: Arc<Mutex<Option<String>>>,
    root: PathBuf,
    model: Arc<Model<BacklightState>>,
    sync: Arc<Mutex<BacklightSync>>,
    stop: Stop,
}

service_handle!(Backlight, BacklightState);

impl Backlight {
    /// The machine's backlights, set through this process's logind session.
    pub fn new(wake: Wake) -> Backlight {
        Backlight::with(Bus::system().ok(), PathBuf::from(SYSFS), None, wake)
    }

    /// Backlights under `root` (a `/sys/class/backlight`), set through the
    /// logind session at `session` (an object path; found when `None`).
    pub fn with(bus: Option<Bus>, root: PathBuf, session: Option<String>, wake: Wake) -> Backlight {
        // Arm sysfs notifications before reading the initial snapshot so any
        // change after arming stays pending for the watcher's first `poll`.
        let files = open_and_arm(&root);
        let devices = read(&root);
        let has_devices = !devices.is_empty() && !files.is_empty();
        let model = Arc::new(Model::new(BacklightState { devices }, wake));
        let sync = Arc::new(Mutex::new(BacklightSync::default()));
        let stop = Stop::default();
        let session = Arc::new(Mutex::new(session));
        if has_devices {
            let model = model.clone();
            let root = root.clone();
            let sync = sync.clone();
            let stop = stop.clone();
            let _ = std::thread::Builder::new()
                .name("aizome-sys backlight".into())
                .spawn(move || watch(&root, files, &model, &sync, &stop));
        }
        Backlight { bus, session, root, model, sync, stop }
    }

    /// Whether there is a backlight to control.
    pub fn available(&self) -> bool {
        !self.model.get().devices.is_empty()
    }

    /// Re-read the levels now.
    pub fn refresh(&self) {
        let changed = {
            let mut guard = lock(&self.sync);
            guard.pending.clear();
            self.model.set_if_changed_silent(BacklightState { devices: read(&self.root) })
        };
        if changed {
            self.model.notify();
        }
    }

    fn session(&self, bus: &Bus) -> Result<String> {
        let mut cached = lock(&self.session);
        if let Some(path) = cached.as_ref() {
            return Ok(path.clone());
        }
        let path = session_path(bus).ok_or_else(|| Error::NotFound("no login session".into()))?;
        *cached = Some(path.clone());
        Ok(path)
    }

    /// Re-read sysfs only when no optimistic `SetBrightness` is in flight, so
    /// drivers without `sysfs_notify` pick up hardware-button changes without
    /// clobbering rapid brightness-key repeats.
    fn refresh_if_idle(&self) {
        let changed = {
            let guard = lock(&self.sync);
            if !guard.pending.is_empty() {
                false
            } else {
                self.model.set_if_changed_silent(BacklightState { devices: read(&self.root) })
            }
        };
        if changed {
            self.model.notify();
        }
    }

    fn find_device(&self, name: &str) -> Option<BacklightDevice> {
        if let Some(device) = self.model.get().devices.iter().find(|d| d.name == name).cloned() {
            return Some(device);
        }
        // Re-scan sysfs on a miss so late-attached backlights are picked up
        // without polling when idle.
        self.refresh_if_idle();
        self.model.get().devices.iter().find(|d| d.name == name).cloned()
    }

    /// Set a backlight's raw level (0–its maximum); the result is the new
    /// fraction.
    pub fn set_brightness(&self, name: &str, level: u32) -> Task<f32> {
        let Some(device) = self.find_device(name) else {
            return Task::ready(Err(Error::NotFound(name.to_owned())));
        };
        let level = level.min(device.max_brightness);
        self.apply(device, level)
    }

    /// Set a backlight to a fraction of its maximum.
    pub fn set_fraction(&self, name: &str, fraction: f32) -> Task<f32> {
        let Some(device) = self.find_device(name) else {
            return Task::ready(Err(Error::NotFound(name.to_owned())));
        };
        let level = device.level_for(fraction);
        self.apply(device, level)
    }

    /// The brightness keys: move the primary backlight to the next of
    /// `steps` evenly spaced levels, up or down ([`stepped`]). The snapshot
    /// shows the new level at once; the result is the new fraction.
    pub fn step(&self, steps: u32, up: bool) -> Task<f32> {
        self.refresh_if_idle();
        let Some(device) = self.model.get().primary().cloned() else {
            return Task::ready(Err(Error::NotFound("no backlight".into())));
        };
        let level = stepped(&device, steps, up);
        self.apply(device, level)
    }

    /// Show `level` at once, then ask logind to set it.
    fn apply(&self, device: BacklightDevice, level: u32) -> Task<f32> {
        let Some(bus) = self.bus.clone() else {
            return Task::ready(Err(Error::Unavailable("logind".into())));
        };
        let session = match self.session(&bus) {
            Ok(session) => session,
            Err(error) => return Task::ready(Err(error)),
        };
        let ticket = {
            let mut guard = lock(&self.sync);
            guard.next_ticket = guard.next_ticket.wrapping_add(1);
            let ticket = guard.next_ticket;
            guard.pending.insert(device.name.clone(), ticket);
            self.model.update_silent(|state| {
                if let Some(d) = state.devices.iter_mut().find(|d| d.name == device.name) {
                    d.brightness = level;
                }
            });
            ticket
        };
        self.model.notify();
        let fraction = BacklightDevice { brightness: level, ..device.clone() }.fraction();
        let (task, done) = Task::pending(self.model.wake());
        let model = self.model.clone();
        let root = self.root.clone();
        let sync = self.sync.clone();
        let device_name = device.name.clone();
        let spawned = std::thread::Builder::new().name("aizome-sys backlight".into()).spawn(move || {
            let result = match bus.call_with::<_, ()>(
                Opts::QUERY,
                LOGIN1,
                &session,
                IFACE_SESSION,
                "SetBrightness",
                &("backlight", device.name.as_str(), level),
            ) {
                Ok(()) => {
                    let mut guard = lock(&sync);
                    if guard.pending.get(&device.name) == Some(&ticket) {
                        guard.pending.remove(&device.name);
                    }
                    Ok(fraction)
                }
                Err(err) => {
                    reconcile_failed(&root, &model, &sync, &device.name, ticket);
                    Err(err)
                }
            };
            done.finish(result);
        });
        if let Err(error) = spawned {
            reconcile_failed(&self.root, &self.model, &self.sync, &device_name, ticket);
            return Task::ready(Err(Error::Failed(format!("could not start a thread: {error}"))));
        }
        task
    }
}

impl Drop for Backlight {
    fn drop(&mut self) {
        self.stop.stop();
    }
}

/// Open every backlight's `actual_brightness` and read it once to arm
/// `sysfs_notify` before the caller reads the published snapshot. Although the
/// levels are read from `brightness`, the kernel does not notify that file.
fn open_and_arm(root: &Path) -> Vec<std::fs::File> {
    use std::io::Read;
    let mut files: Vec<std::fs::File> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| std::fs::File::open(entry.path().join("actual_brightness")).ok())
        .collect();
    let mut buf = String::new();
    for file in &mut files {
        buf.clear();
        let _ = file.read_to_string(&mut buf);
    }
    files
}

/// Re-read on each kernel notification; block until then or `stop`.
fn watch(
    root: &Path,
    mut files: Vec<std::fs::File>,
    model: &Model<BacklightState>,
    sync: &Mutex<BacklightSync>,
    stop: &Stop,
) {
    let stop_fd = stop.fd();
    while !stop.stopped() {
        let mut fds = Vec::with_capacity(files.len() + 1);
        fds.push(libc::pollfd { fd: stop_fd.as_ref().map_or(-1, |f| f.as_raw_fd()), events: libc::POLLIN, revents: 0 });
        fds.extend(files.iter().map(|f| libc::pollfd {
            fd: f.as_raw_fd(),
            events: libc::POLLPRI | libc::POLLERR,
            revents: 0,
        }));
        let timeout = if stop_fd.is_some() { -1 } else { 1000 };
        // SAFETY: valid pollfds for the duration of the call.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        if fds[0].revents != 0 || stop.stopped() {
            return;
        }
        // Re-arm sysfs notifications before reading the published snapshot so
        // any change after arming stays pending for the next `poll`.
        files = open_and_arm(root);
        let changed = {
            let mut guard = lock(sync);
            guard.pending.clear();
            model.set_if_changed_silent(BacklightState { devices: read(root) })
        };
        if changed {
            model.notify();
        }
        if files.is_empty() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(brightness: u32, max: u32) -> BacklightDevice {
        BacklightDevice { name: "b".into(), kind: "raw".into(), brightness, max_brightness: max }
    }

    #[test]
    fn keys_step_on_the_grid_and_never_go_dark() {
        // Sixteenths of 100: 6, 13, 19, 25, 31, 38, 44, 50, 56, …
        assert_eq!(stepped(&device(50, 100), 16, true), 56);
        assert_eq!(stepped(&device(50, 100), 16, false), 44);
        assert_eq!(stepped(&device(48, 100), 16, true), 50);
        assert_eq!(stepped(&device(48, 100), 16, false), 44);
        assert_eq!(stepped(&device(3, 100), 16, false), 1);
        assert_eq!(stepped(&device(1, 100), 16, false), 1);
        assert_eq!(stepped(&device(100, 100), 16, true), 100);
        assert_eq!(stepped(&device(25, 496), 16, true), 31);
        assert_eq!(stepped(&device(50, 100), 0, true), 50);
    }

    #[test]
    fn every_key_press_changes_a_backlight_with_few_levels() {
        // Sixteen levels (acpi_video0's 0–15) and sixteen steps: two steps
        // round to level 8, and stepping to the first of them again would
        // leave the key doing nothing.
        let mut d = device(0, 15);
        for level in 1..=15 {
            d.brightness = stepped(&d, 16, true);
            assert_eq!(d.brightness, level);
        }
        assert_eq!(stepped(&d, 16, true), 15);
        for level in (1..15).rev() {
            d.brightness = stepped(&d, 16, false);
            assert_eq!(d.brightness, level);
        }
        assert_eq!(stepped(&d, 16, false), 1, "never dark");
        // Fewer levels than steps.
        assert_eq!(stepped(&device(3, 7), 16, true), 4);
        assert_eq!(stepped(&device(3, 7), 16, false), 2);
    }

    #[test]
    fn sysfs_backlights_and_the_primary_one() {
        let root = std::env::temp_dir().join(format!("aizome-sys-backlight-{}", std::process::id()));
        for (name, kind, now) in [("intel_backlight", "raw", "25"), ("acpi_video0", "firmware", "7")] {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("max_brightness"), if kind == "raw" { "496\n" } else { "15\n" }).unwrap();
            std::fs::write(dir.join("brightness"), format!("{now}\n")).unwrap();
            std::fs::write(dir.join("type"), format!("{kind}\n")).unwrap();
        }
        std::fs::create_dir_all(root.join("broken")).unwrap();
        let state = BacklightState { devices: read(&root) };
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(state.devices.len(), 2, "a device without levels is skipped");
        assert_eq!(state.primary().unwrap().name, "acpi_video0");
        let raw = state.devices.iter().find(|d| d.kind == "raw").unwrap();
        assert!((raw.fraction() - 25.0 / 496.0).abs() < 1e-6);
    }

    #[test]
    fn a_panel_that_is_off_reads_the_level_set() {
        // Blanked or with the lid shut, intel_backlight reads 0 actual:
        // the keys step from the level it comes back at, not from dark.
        let root = std::env::temp_dir().join(format!("aizome-sys-backlight-off-{}", std::process::id()));
        let dir = root.join("intel_backlight");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("max_brightness"), "496\n").unwrap();
        std::fs::write(dir.join("brightness"), "124\n").unwrap();
        std::fs::write(dir.join("actual_brightness"), "0\n").unwrap();
        let devices = read(&root);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(devices[0].brightness, 124);
        assert_eq!(stepped(&devices[0], 16, true), 155);
    }

    #[test]
    fn a_lit_panel_reads_the_level_set_too() {
        // amdgpu with a firmware brightness curve (a Framework 13's panel):
        // set to 14746 of 65535, the hardware reports 4369. Stepping from
        // that, the key for brighter set 10%.
        let root = std::env::temp_dir().join(format!("aizome-sys-backlight-curve-{}", std::process::id()));
        let dir = root.join("amdgpu_bl1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("max_brightness"), "65535\n").unwrap();
        std::fs::write(dir.join("brightness"), "14746\n").unwrap();
        std::fs::write(dir.join("actual_brightness"), "4369\n").unwrap();
        let devices = read(&root);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(devices[0].brightness, 14746);
        assert_eq!(stepped(&devices[0], 16, true), 16384);
        assert_eq!(stepped(&devices[0], 16, false), 12288);
    }
}

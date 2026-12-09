//! A game, played on a thread of its own: the core runs a frame at a time
//! at its own rate, frames go to the window's video sink, sound to
//! PipeWire, and the controllers are read from [`Shared`] as the core asks.
//!
//! - **Saves are kept**: the game's own battery-backed save is read before
//!   it starts and written whenever it changes (checked every half
//!   minute) and when it ends.
//! - **Where it was left**: leaving a game saves its whole state and a
//!   picture of its last frame, and the next start can carry on from there.
//! - **Paused**, the core doesn't run and the sound stops; the controllers
//!   reach it again only when it carries on.

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use aizome_kit::sidestep_ui::video::VideoSink;

use super::audio::{self, Resampler, Speaker};
use super::ffi::{self, Api};
use super::guard;
use super::host::Host;
use super::video::{self, Screen};
use crate::pad::Shared;

/// Where the core comes from.
pub enum CoreSource {
    /// A library to load.
    Library(PathBuf),
    /// Entry points already in the process (tests).
    Api(Api),
}

/// What to play and where its things are kept.
pub struct Launch {
    pub core: CoreSource,
    pub game: PathBuf,
    /// The game's battery-backed save, as its name has it. Another file
    /// played under the name keeps its own beside this, and so with
    /// `state` and `picture` ([`crate::saves`]).
    pub save_ram: PathBuf,
    /// Older versions saved the same game under this name.
    pub legacy_key: Option<String>,
    /// Its state where it was left.
    pub state: PathBuf,
    /// A picture of where it was left.
    pub picture: PathBuf,
    /// Carry on from the state left.
    pub resume: bool,
    pub system_dir: PathBuf,
    /// Folders of console BIOS images offered to the core: linked into
    /// `system_dir` beside what's there ([`offer_bios`]).
    pub bios: Vec<PathBuf>,
    /// Images from a `bios` folder by the games, and where each goes in
    /// `system_dir` ([`super::bios`]).
    pub found_bios: Vec<(PathBuf, PathBuf)>,
    pub save_dir: PathBuf,
    pub players: usize,
    /// Core settings to use instead of the core's defaults.
    pub prefer: Vec<(String, String)>,
    /// Lines the picture is shown in, for the enlargement.
    pub screen_lines: u32,
    /// Play without sound.
    pub silent: bool,
    /// Where a zipped game is unpacked for its core, and the extensions
    /// of the system's games, to know which file in the zip is the game.
    pub unpack_dir: PathBuf,
    pub extensions: &'static [&'static str],
}

/// What the game says.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// It runs: its name, its picture's shape (width over height) and
    /// whether it carried on from where it was left.
    Started {
        core: String,
        aspect: f64,
        resumed: bool,
        /// Whose its saves are, among those of its name (saves.rs).
        whose: crate::saves::Whose,
    },
    /// It couldn't start.
    Failed(String),
    /// A write to the game's save or resume state failed.
    SaveFailed(String),
    /// The picture's shape changed.
    Aspect(f64),
    /// It ended: whether where it was left was kept.
    Ended { kept: bool },
    /// It stopped by itself, its core having thrown (`guard`): what it
    /// said. Where it was isn't kept.
    Stopped(String),
}

/// One completed `retro_run` call, timed around Chanoma's C++ exception guard.
#[derive(Clone, Copy, Debug)]
pub struct RunTiming {
    /// Wall time spent in the guarded `retro_run` call, including `video_refresh`.
    pub elapsed: Duration,
    /// Time spent inside Chanoma's `video_refresh` callback during the run.
    pub video: Duration,
    /// Stereo audio frames emitted by the core during the run.
    pub audio_frames: usize,
    /// The core's active refresh rate (Hz) at the end of the run.
    pub fps: f64,
    /// The core's active audio sample rate (Hz) at the end of the run.
    pub sample_rate: f64,
}

type OnRun = Box<dyn Fn(RunTiming) + Send>;

enum Ctl {
    Pause(bool),
    Reset,
    Volume(f32),
    Stop { keep: bool },
}

/// A game being played.
pub struct Session {
    tx: mpsc::Sender<Ctl>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Presses reach the game.
    pub live: Arc<AtomicBool>,
}

impl Session {
    pub fn start(
        launch: Launch,
        sink: Option<VideoSink>,
        pads: Arc<Shared>,
        rumble: Option<super::Rumble>,
        events: impl Fn(Event) + Send + 'static,
    ) -> Session {
        Self::start_inner(launch, sink, pads, rumble, Box::new(events), None)
    }

    /// Start a session and report each completed `retro_run` call without
    /// wrapping the core's function pointer between the C++ exception guard
    /// and the core.
    pub fn start_observed(
        launch: Launch,
        sink: Option<VideoSink>,
        pads: Arc<Shared>,
        rumble: Option<super::Rumble>,
        events: impl Fn(Event) + Send + 'static,
        on_run: impl Fn(RunTiming) + Send + 'static,
    ) -> Session {
        Self::start_inner(launch, sink, pads, rumble, Box::new(events), Some(Box::new(on_run)))
    }

    fn start_inner(
        launch: Launch,
        sink: Option<VideoSink>,
        pads: Arc<Shared>,
        rumble: Option<super::Rumble>,
        events: Box<dyn Fn(Event) + Send>,
        on_run: Option<OnRun>,
    ) -> Session {
        let (tx, rx) = mpsc::channel();
        let live = Arc::new(AtomicBool::new(true));
        let l = live.clone();
        let thread = std::thread::Builder::new()
            .name("chanoma-game".into())
            .spawn(move || run(launch, sink, pads, l, rumble, rx, events, on_run))
            .ok();
        Session { tx, thread, live }
    }

    /// Stop the game where it is (a menu over it), or carry on.
    pub fn pause(&self, on: bool) {
        self.live.store(!on, Ordering::Release);
        let _ = self.tx.send(Ctl::Pause(on));
    }

    pub fn reset(&self) {
        let _ = self.tx.send(Ctl::Reset);
    }

    pub fn set_volume(&self, v: f32) {
        let _ = self.tx.send(Ctl::Volume(v));
    }

    /// End it, keeping where it was left if `keep`; waits until it has.
    pub fn stop(mut self, keep: bool) {
        self.live.store(false, Ordering::Release);
        let _ = self.tx.send(Ctl::Stop { keep });
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    /// Give up on a game still starting: it's told to end without keeping
    /// where it was left, and nobody waits for it, since a core stuck
    /// loading may never come back. Its thread ends by itself if it does;
    /// it's handed back to see when.
    pub fn abandon(mut self) -> Option<std::thread::JoinHandle<()>> {
        self.live.store(false, Ordering::Release);
        let _ = self.tx.send(Ctl::Stop { keep: false });
        self.thread.take()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.tx.send(Ctl::Stop { keep: true });
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn cstring(p: &Path) -> CString {
    CString::new(p.as_os_str().as_encoded_bytes()).unwrap_or_default()
}

/// Link each file in the folders `offered` into `system` (the core's
/// system folder): a file of its name already there stays (a grown-up's
/// own console's BIOS), a link to elsewhere is pointed here, and links to
/// what's gone (one offered before) go.
pub fn offer_bios(offered: &[PathBuf], system: &Path) {
    if let Ok(entries) = std::fs::read_dir(system) {
        for e in entries.flatten() {
            let is_link = e.file_type().is_ok_and(|t| t.is_symlink());
            if is_link && !e.path().exists() {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    for dir in offered {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for e in entries.flatten() {
            let (from, to) = (e.path(), system.join(e.file_name()));
            match std::fs::symlink_metadata(&to) {
                Ok(m) if !m.file_type().is_symlink() => continue,
                Ok(_) if std::fs::read_link(&to).is_ok_and(|t| t == from) => continue,
                Ok(_) => {
                    let _ = std::fs::remove_file(&to);
                }
                Err(_) => {}
            }
            if let Err(err) = std::os::unix::fs::symlink(&from, &to) {
                log::warn!("chanoma: offering {} to the cores: {err}", from.display());
            }
        }
    }
}

/// The core's own save, read into its memory.
fn load_save_ram(api: &Api, path: &Path) {
    // SAFETY: the core's memory of the size it says, alive while loaded.
    unsafe {
        let size = (api.get_memory_size)(ffi::RETRO_MEMORY_SAVE_RAM);
        let data = (api.get_memory_data)(ffi::RETRO_MEMORY_SAVE_RAM);
        if size == 0 || data.is_null() {
            return;
        }
        if let Ok(bytes) = std::fs::read(path) {
            let n = bytes.len().min(size);
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), data.cast::<u8>(), n);
        }
    }
}

/// The core's save as it is now.
fn save_ram(api: &Api) -> Option<Vec<u8>> {
    // SAFETY: as above.
    unsafe {
        let size = (api.get_memory_size)(ffi::RETRO_MEMORY_SAVE_RAM);
        let data = (api.get_memory_data)(ffi::RETRO_MEMORY_SAVE_RAM);
        (size > 0 && !data.is_null()).then(|| std::slice::from_raw_parts(data.cast::<u8>(), size).to_vec())
    }
}

/// Only bytes that reached disk can suppress the next write.
fn checkpoint(path: &Path, last: &mut Option<Vec<u8>>, current: Option<Vec<u8>>) -> std::io::Result<()> {
    if let Some(bytes) = &current
        && current != *last
    {
        crate::store::write_bytes(path, bytes)?;
        *last = current;
    }
    Ok(())
}

fn state(api: &Api) -> Option<Vec<u8>> {
    // SAFETY: a buffer of the size the core asks for.
    unsafe {
        let size = (api.serialize_size)();
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size];
        match guard::state(api.serialize, buf.as_mut_ptr().cast(), size) {
            Ok(saved) => saved.then_some(buf),
            Err(why) => {
                log::warn!("chanoma: the core couldn't keep where the game was: {why}");
                None
            }
        }
    }
}

fn aspect(av: &ffi::retro_system_av_info) -> f64 {
    let g = &av.geometry;
    if g.aspect_ratio > 0.0 {
        f64::from(g.aspect_ratio)
    } else if g.base_height > 0 {
        f64::from(g.base_width) / f64::from(g.base_height)
    } else {
        4.0 / 3.0
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    mut launch: Launch,
    sink: Option<VideoSink>,
    pads: Arc<Shared>,
    live: Arc<AtomicBool>,
    rumble: Option<super::Rumble>,
    rx: mpsc::Receiver<Ctl>,
    events: Box<dyn Fn(Event) + Send>,
    on_run: Option<OnRun>,
) {
    // The library stays loaded until the thread ends: some cores don't
    // like being unloaded and loaded again in one process.
    let (api, _lib, core_path) = match &launch.core {
        CoreSource::Api(api) => (*api, None, PathBuf::new()),
        // SAFETY: a core's initialisers run as it's loaded; Chanoma loads
        // only the cores it was given.
        CoreSource::Library(path) => match unsafe { libloading::Library::new(path) } {
            Ok(lib) => match unsafe { Api::of(&lib) } {
                Ok(api) => (api, Some(lib), path.clone()),
                Err(e) => return events(Event::Failed(format!("{} isn't a game core: {e}", path.display()))),
            },
            Err(e) => return events(Event::Failed(format!("{}: {e}", path.display()))),
        },
    };
    // SAFETY: calling the core's entry points as libretro defines them.
    if unsafe { (api.api_version)() } != ffi::RETRO_API_VERSION {
        return events(Event::Failed("The game core is for another version of libretro".into()));
    }
    for d in [&launch.system_dir, &launch.save_dir] {
        let _ = std::fs::create_dir_all(d);
    }
    offer_bios(&launch.bios, &launch.system_dir);
    super::bios::offer(&launch.found_bios, &launch.system_dir);
    // A zipped game is unpacked first, as RetroArch does: a core takes a
    // file or its bytes, never a zip. The last few stay unpacked.
    if launch.game.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) {
        match crate::zip::unpack(&launch.game, launch.extensions, &launch.unpack_dir, 8) {
            Ok(game) => launch.game = game,
            Err(e) => return events(Event::Failed(format!("{}: {e}", launch.game.display()))),
        }
    }
    // What the compositor takes, known since the window showed: a core
    // drawing with OpenGL draws on its GPU.
    let caps = sink.as_ref().and_then(|_| aizome_kit::sidestep_ui::video::caps(Duration::from_millis(500)));
    let mut host = Box::new(Host::new(Screen::new(sink), pads, live.clone()));
    host.caps = caps;
    host.system_dir = cstring(&launch.system_dir);
    host.save_dir = cstring(&launch.save_dir);
    host.core_path = cstring(&core_path);
    host.players = launch.players.clamp(1, 4);
    host.rumble = rumble;
    host.options.prefer = launch.prefer.iter().cloned().collect();
    host.time_video = on_run.is_some();
    let host_ptr: *mut Host = &mut *host;
    // SAFETY: the box stays put until unregistered below; the code here
    // touches it only between calls into the core.
    unsafe { Host::register(host_ptr) };
    let fail = |msg: String| {
        Host::unregister();
        crate::watch::stopped();
        events(Event::Failed(msg));
    };

    // SAFETY: the core's entry points in libretro's order.
    let mut info: ffi::retro_system_info = unsafe { std::mem::zeroed() };
    unsafe { Host::connect_environment(&api) };
    // SAFETY: as above.
    if let Err(why) = unsafe { guard::call(api.init) } {
        return fail(format!("The game's player couldn't start: {why}"));
    }
    unsafe {
        Host::connect(&api);
        (api.get_system_info)(&mut info);
    }
    let core_name = info_string(info.library_name).unwrap_or_else(|| "a game core".into());
    // Should the core crash, Chanoma says what it was playing as it starts
    // again (`watch`).
    crate::watch::playing(&core_name, &crate::library::title_of(&launch.game));
    let game_path = cstring(&launch.game);
    // Cores that read the game themselves get its path; the rest its
    // bytes too, kept until it's unloaded.
    let data = if info.need_fullpath {
        None
    } else {
        match std::fs::read(&launch.game) {
            Ok(d) => Some(d),
            Err(e) => {
                // SAFETY: as above.
                unsafe { (api.deinit)() };
                return fail(format!("{}: {e}", launch.game.display()));
            }
        }
    };
    let game = ffi::retro_game_info {
        path: game_path.as_ptr(),
        data: data.as_ref().map_or(std::ptr::null(), |d| d.as_ptr().cast()),
        size: data.as_ref().map_or(0, Vec::len),
        meta: std::ptr::null(),
    };
    // SAFETY: as above; `game` and its bytes outlive the loaded game.
    match unsafe { guard::load(api.load_game, &game) } {
        Ok(true) => {}
        Ok(false) => {
            let _ = unsafe { guard::call(api.deinit) };
            return fail(format!("{core_name} couldn't start this game"));
        }
        Err(why) => {
            let _ = unsafe { guard::call(api.deinit) };
            return fail(format!("{core_name} couldn't start this game: {why}"));
        }
    }
    let mut av = ffi::retro_system_av_info::default();
    // SAFETY: as above.
    unsafe {
        (api.get_system_av_info)(&mut av);
        for port in 0..host.players as u32 {
            (api.set_controller_port_device)(port, ffi::RETRO_DEVICE_JOYPAD);
        }
    }
    {
        // SAFETY: not inside a core call.
        let h = unsafe { &mut *host_ptr };
        h.av = av;
        let g = av.geometry;
        let k = video::factor(g.base_height.max(1), launch.screen_lines);
        h.screen.configure(g.max_width.max(g.base_width), g.max_height.max(g.base_height), k);
        if let Some(hw) = &mut h.hw {
            hw.gl.configure(g.max_width.max(g.base_width), g.max_height.max(g.base_height));
        }
    }
    // A core drawing with OpenGL sets its things up in the framebuffer
    // just made, as libretro has it: after the game's loaded.
    // A core that throws (`guard`) is done with: its game ends, saying
    // what it said, with nothing more kept.
    let mut threw: Option<String> = None;
    // SAFETY: not inside a core call; then the core's own function.
    if let Some(reset) = unsafe { &*host_ptr }.hw.as_ref().and_then(|hw| hw.reset)
        && let Err(why) = unsafe { guard::call(reset) }
    {
        threw = Some(why);
    }
    // Whose the saves of this game's name are: another file's are left
    // as they were, and this one keeps its own (saves.rs).
    let files = crate::saves::Kept::of(
        &launch.game,
        &launch.save_ram,
        &launch.state,
        &launch.picture,
        launch.legacy_key.as_deref(),
    );
    load_save_ram(&api, &files.save_ram_from);
    let mut last_save = save_ram(&api);
    let mut resumed = false;
    if threw.is_none()
        && launch.resume
        && let Ok(bytes) = std::fs::read(&files.state_from)
    {
        // Mupen64Plus-Next creates its emulation coroutine in init, but
        // only starts it in retro_run. Until then retro_unserialize
        // returns false (its `initializing` flag). Finish that startup
        // before restoring; discard the startup frame's audio.
        if core_name == "Mupen64Plus-Next" {
            // SAFETY: as in the frame loop below, with no borrowed host.
            threw = unsafe { guard::call(api.run) }.err();
            unsafe { &mut *host_ptr }.sound.clear();
        }
        // SAFETY: the state's bytes, read whole; unserialize's pointer is
        // a const one, called alike.
        let unserialize: unsafe extern "C" fn(*mut std::ffi::c_void, usize) -> bool =
            unsafe { std::mem::transmute(api.unserialize) };
        if threw.is_none() {
            match unsafe { guard::state(unserialize, bytes.as_ptr().cast_mut().cast(), bytes.len()) } {
                Ok(r) => resumed = r,
                Err(why) => threw = Some(why),
            }
        }
        if !resumed {
            log::warn!("chanoma: {} couldn't carry on from {}", core_name, files.state_from.display());
        }
    }
    let speaker = if launch.silent {
        Speaker::silent()
    } else {
        Speaker::connect(&launch.game.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
            .unwrap_or_else(|e| {
                log::warn!("chanoma: no sound for the game: {e}");
                Speaker::silent()
            })
    };
    let mut resampler = Resampler::new(av.timing.sample_rate.max(1.0));
    events(Event::Started { core: core_name.clone(), aspect: aspect(&av), resumed, whose: files.whose.clone() });

    let mut frame_time = Duration::from_secs_f64(1.0 / av.timing.fps.clamp(1.0, 240.0));
    let mut next = Instant::now();
    let mut paused = false;
    let save_failed = |path: &Path, err: std::io::Error| {
        log::warn!("chanoma: couldn't write {}: {err}", path.display());
        events(Event::SaveFailed(format!("Couldn't save game progress: {err}")));
    };
    let mut save_battery = || {
        if let Err(e) = checkpoint(&files.save_ram, &mut last_save, save_ram(&api)) {
            save_failed(&files.save_ram, e);
        }
    };
    let mut save_check = Instant::now() + Duration::from_secs(30);
    let mut out = Vec::with_capacity(4096);
    let mut keep = true;
    // SAFETY: not inside a core call; discard any startup video time before the loop.
    unsafe { &mut *host_ptr }.video_time = Duration::ZERO;
    while threw.is_none() {
        // What the program asks.
        let ctl = if paused { rx.recv_timeout(Duration::from_millis(250)).ok() } else { rx.try_recv().ok() };
        if let Some(ctl) = ctl {
            match ctl {
                Ctl::Pause(on) => {
                    paused = on;
                    speaker.set_active(!on);
                    live.store(!on, Ordering::Release);
                    if on {
                        // SAFETY: not inside a core call.
                        unsafe { &mut *host_ptr }.still();
                    }
                    next = Instant::now();
                }
                // SAFETY: as above.
                Ctl::Reset => threw = unsafe { guard::call(api.reset) }.err(),
                Ctl::Volume(v) => speaker.set_volume(v),
                Ctl::Stop { keep: k } => {
                    keep = k;
                    break;
                }
            }
            continue;
        }
        if paused {
            continue;
        }
        let since = on_run.is_some().then(Instant::now);
        // SAFETY: as above; `host` isn't borrowed across the call.
        if let Err(why) = unsafe { guard::call(api.run) } {
            threw = Some(why);
            break;
        }
        let elapsed = since.map(|s| s.elapsed());
        // SAFETY: not inside a core call.
        let (timing, shutdown) = {
            let h = unsafe { &mut *host_ptr };
            if h.av_changed {
                h.av_changed = false;
                let g = h.av.geometry;
                let k = video::factor(g.base_height.max(1), launch.screen_lines);
                h.screen.configure(g.max_width.max(g.base_width), g.max_height.max(g.base_height), k);
                if let Some(hw) = &mut h.hw {
                    hw.gl.configure(g.max_width.max(g.base_width), g.max_height.max(g.base_height));
                }
                resampler.set_rate(h.av.timing.sample_rate.max(1.0));
                frame_time = Duration::from_secs_f64(1.0 / h.av.timing.fps.clamp(1.0, 240.0));
                events(Event::Aspect(aspect(&h.av)));
            }
            let timing = elapsed.map(|elapsed| RunTiming {
                elapsed,
                video: std::mem::take(&mut h.video_time),
                audio_frames: h.sound.len() / 2,
                fps: h.av.timing.fps,
                sample_rate: h.av.timing.sample_rate,
            });
            out.clear();
            resampler.run(&h.sound, audio::lean(speaker.buffered()), &mut out);
            h.sound.clear();
            speaker.push(&out);
            (timing, h.shutdown)
        };
        if let (Some(observe), Some(timing)) = (&on_run, timing) {
            observe(timing);
        }
        if shutdown {
            break;
        }
        let now = Instant::now();
        if now >= save_check {
            save_check = now + Duration::from_secs(30);
            save_battery();
        }
        // The clock sets the pace; a machine that fell behind (a stall)
        // starts counting again rather than racing to catch up.
        next += frame_time;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else if now - next > frame_time * 6 {
            next = now;
        }
    }

    speaker.set_active(false);
    // SAFETY: not inside a core call.
    unsafe { &mut *host_ptr }.still();
    // A core that threw may have left its memory half done: the saves
    // kept before stay.
    if threw.is_none() {
        save_battery();
    }
    let mut kept = false;
    if keep
        && threw.is_none()
        && let Some(bytes) = state(&api)
    {
        match crate::store::write_bytes(&files.state, &bytes) {
            Ok(()) => kept = true,
            Err(e) => save_failed(&files.state, e),
        }
        // SAFETY: not inside a core call.
        let h = unsafe { &*host_ptr };
        if let Some((w, hgt, rgba)) = h.last_rgba() {
            let _ = save_picture(&files.picture, w, hgt, &rgba, aspect(&h.av));
        }
    }
    // SAFETY: as above, in libretro's order: a core's OpenGL things go
    // while its context is there, which goes after the core.
    unsafe {
        let destroy = {
            let h = &*host_ptr;
            h.screen.clear();
            h.hw.as_ref().and_then(|hw| hw.destroy)
        };
        for f in destroy.into_iter().chain([api.unload_game, api.deinit]) {
            if let Err(why) = guard::call(f) {
                log::warn!("chanoma: {core_name} threw as it was put away: {why}");
            }
        }
        (*host_ptr).hw = None;
        // What it set going as it was put away.
        (*host_ptr).still();
    }
    Host::unregister();
    drop(host);
    crate::watch::stopped();
    match threw {
        Some(why) => {
            log::warn!("chanoma: {core_name} threw, and its game ended: {why}");
            events(Event::Stopped(format!("{core_name} stopped: {why}")));
        }
        None => events(Event::Ended { kept }),
    }
}

fn info_string(p: *const std::ffi::c_char) -> Option<String> {
    // SAFETY: the core's NUL-terminated string, or null.
    (!p.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

/// The last frame as a PNG, stretched to the shape it's shown in.
fn save_picture(path: &Path, w: u32, h: u32, rgba: &[u8], aspect: f64) -> Result<(), String> {
    let img = image::RgbaImage::from_raw(w, h, rgba.to_vec()).ok_or("a frame of the wrong size")?;
    // Twice the core's height, as wide as the shape says: big enough for a
    // tile, square pixels where the game's weren't.
    let th = h * 2;
    let tw = ((f64::from(th) * aspect).round() as u32).max(1);
    let img = image::imageops::resize(&img, tw, th, image::imageops::FilterType::Nearest);
    let mut bytes = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).map_err(|e| e.to_string())?;
    crate::store::write_bytes(path, &bytes).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_battery_writes_are_retried_with_unchanged_bytes() {
        let dir = std::env::temp_dir().join(format!("chanoma-checkpoint-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("game.srm");
        std::fs::create_dir(&path).unwrap();
        let mut last = Some(vec![1]);
        assert!(checkpoint(&path, &mut last, Some(vec![2])).is_err());
        assert_eq!(last, Some(vec![1]));
        std::fs::remove_dir(&path).unwrap();
        checkpoint(&path, &mut last, Some(vec![2])).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), [2]);
        assert_eq!(last, Some(vec![2]));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_bios_offered_is_linked_in_beside_a_grown_ups_own() {
        let root = std::env::temp_dir().join(format!("chanoma-bios-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (offered, system) = (root.join("offered"), root.join("system"));
        std::fs::create_dir_all(&offered).unwrap();
        std::fs::create_dir_all(&system).unwrap();
        std::fs::write(offered.join("openbios.bin"), b"free").unwrap();
        std::fs::write(offered.join("scph5501.bin"), b"offered").unwrap();
        // A grown-up's own, a link to one offered before and since gone,
        // and a link to elsewhere.
        std::fs::write(system.join("scph5501.bin"), b"their own").unwrap();
        std::os::unix::fs::symlink(root.join("gone.bin"), system.join("gone.bin")).unwrap();
        std::os::unix::fs::symlink(system.join("scph5501.bin"), system.join("openbios.bin")).unwrap();
        offer_bios(std::slice::from_ref(&offered), &system);
        assert_eq!(std::fs::read(system.join("openbios.bin")).unwrap(), b"free");
        assert_eq!(std::fs::read_link(system.join("openbios.bin")).unwrap(), offered.join("openbios.bin"));
        assert_eq!(std::fs::read(system.join("scph5501.bin")).unwrap(), b"their own");
        assert!(std::fs::symlink_metadata(system.join("gone.bin")).is_err());
        // Again: nothing changes.
        offer_bios(std::slice::from_ref(&offered), &system);
        assert_eq!(std::fs::read(system.join("openbios.bin")).unwrap(), b"free");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn observed_runs_report_active_timing_and_audio() {
        use std::ffi::{c_uint, c_void};
        use std::sync::atomic::{AtomicUsize, Ordering};

        static ENV: AtomicUsize = AtomicUsize::new(0);
        static VIDEO: AtomicUsize = AtomicUsize::new(0);
        static BATCH: AtomicUsize = AtomicUsize::new(0);
        static STEP: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn set_env(cb: ffi::retro_environment_t) {
            ENV.store(cb as usize, Ordering::Release);
        }
        unsafe extern "C" fn set_video(cb: ffi::retro_video_refresh_t) {
            VIDEO.store(cb as usize, Ordering::Release);
        }
        unsafe extern "C" fn set_sample(_: ffi::retro_audio_sample_t) {}
        unsafe extern "C" fn set_batch(cb: ffi::retro_audio_sample_batch_t) {
            BATCH.store(cb as usize, Ordering::Release);
        }
        unsafe extern "C" fn set_poll(_: ffi::retro_input_poll_t) {}
        unsafe extern "C" fn set_input(_: ffi::retro_input_state_t) {}
        unsafe extern "C" fn noop() {}
        unsafe extern "C" fn api_version() -> c_uint {
            ffi::RETRO_API_VERSION
        }
        unsafe extern "C" fn sys_info(info: *mut ffi::retro_system_info) {
            // SAFETY: initialized by session::run.
            let info = unsafe { &mut *info };
            info.library_name = c"Timing Test".as_ptr();
            info.library_version = c"1".as_ptr();
            info.valid_extensions = c"bin".as_ptr();
            info.need_fullpath = true;
            info.block_extract = false;
        }
        unsafe extern "C" fn av_info(info: *mut ffi::retro_system_av_info) {
            // SAFETY: initialized by session::run.
            unsafe {
                *info = ffi::retro_system_av_info {
                    geometry: ffi::retro_game_geometry {
                        base_width: 4,
                        base_height: 4,
                        max_width: 4,
                        max_height: 4,
                        aspect_ratio: 1.0,
                    },
                    timing: ffi::retro_system_timing { fps: 50.0, sample_rate: 44_100.0 },
                };
            }
        }
        unsafe extern "C" fn set_device(_: c_uint, _: c_uint) {}
        unsafe extern "C" fn core_run() {
            let n = STEP.fetch_add(1, Ordering::Relaxed);
            if n == 1 {
                let mut next = ffi::retro_system_av_info {
                    geometry: ffi::retro_game_geometry {
                        base_width: 4,
                        base_height: 4,
                        max_width: 4,
                        max_height: 4,
                        aspect_ratio: 1.0,
                    },
                    timing: ffi::retro_system_timing { fps: 60.0, sample_rate: 48_000.0 },
                };
                // SAFETY: registered by Host::connect_environment.
                unsafe {
                    let env: ffi::retro_environment_t = std::mem::transmute(ENV.load(Ordering::Acquire));
                    let _ = env(
                        ffi::RETRO_ENVIRONMENT_SET_SYSTEM_AV_INFO,
                        (&mut next as *mut ffi::retro_system_av_info).cast(),
                    );
                }
            }
            let frames = if n == 0 { 882 } else { 800 };
            let samples = [0i16; 882 * 2];
            let px = [0u16; 16];
            // SAFETY: callbacks registered by Host::connect.
            unsafe {
                let batch: ffi::retro_audio_sample_batch_t = std::mem::transmute(BATCH.load(Ordering::Acquire));
                batch(samples.as_ptr(), frames);
                let video: ffi::retro_video_refresh_t = std::mem::transmute(VIDEO.load(Ordering::Acquire));
                video(px.as_ptr().cast(), 4, 4, 8);
            }
        }
        unsafe extern "C" fn serialize_size() -> usize {
            0
        }
        unsafe extern "C" fn serialize(_: *mut c_void, _: usize) -> bool {
            false
        }
        unsafe extern "C" fn unserialize(_: *const c_void, _: usize) -> bool {
            false
        }
        unsafe extern "C" fn load_game(_: *const ffi::retro_game_info) -> bool {
            true
        }
        unsafe extern "C" fn mem_data(_: c_uint) -> *mut c_void {
            std::ptr::null_mut()
        }
        unsafe extern "C" fn mem_size(_: c_uint) -> usize {
            0
        }

        STEP.store(0, Ordering::Relaxed);
        let api = Api {
            set_environment: set_env,
            set_video_refresh: set_video,
            set_audio_sample: set_sample,
            set_audio_sample_batch: set_batch,
            set_input_poll: set_poll,
            set_input_state: set_input,
            init: noop,
            deinit: noop,
            api_version,
            get_system_info: sys_info,
            get_system_av_info: av_info,
            set_controller_port_device: set_device,
            reset: noop,
            run: core_run,
            serialize_size,
            serialize,
            unserialize,
            load_game,
            unload_game: noop,
            get_memory_data: mem_data,
            get_memory_size: mem_size,
        };
        let root = std::env::temp_dir().join(format!("chanoma-observed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let game = root.join("test.bin");
        std::fs::write(&game, b"ok").unwrap();
        let launch = Launch {
            core: CoreSource::Api(api),
            game,
            save_ram: root.join("game.srm"),
            legacy_key: None,
            state: root.join("game.state"),
            picture: root.join("game.png"),
            resume: false,
            system_dir: root.join("system"),
            bios: Vec::new(),
            found_bios: Vec::new(),
            save_dir: root.join("saves"),
            players: 1,
            prefer: Vec::new(),
            screen_lines: 480,
            silent: true,
            unpack_dir: root.join("unzipped"),
            extensions: &[],
        };
        let (ev_tx, ev_rx) = mpsc::channel();
        let (run_tx, run_rx) = mpsc::channel();
        let session = Session::start_observed(
            launch,
            None,
            Arc::new(Shared::default()),
            None,
            move |e| {
                let _ = ev_tx.send(e);
            },
            move |timing| {
                let _ = run_tx.send(timing);
            },
        );
        assert!(matches!(ev_rx.recv_timeout(Duration::from_secs(5)), Ok(Event::Started { .. })));
        let first = run_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let second = run_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        session.stop(false);
        assert_eq!(first.audio_frames, 882);
        assert_eq!(first.fps, 50.0);
        assert_eq!(first.sample_rate, 44_100.0);
        assert!(first.video <= first.elapsed);
        assert_eq!(second.audio_frames, 800);
        assert_eq!(second.fps, 60.0);
        assert_eq!(second.sample_rate, 48_000.0);
        assert!(second.video <= second.elapsed);
        let _ = std::fs::remove_dir_all(&root);
    }
}

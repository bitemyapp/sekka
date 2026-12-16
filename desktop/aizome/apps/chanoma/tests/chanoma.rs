//! Chanoma in the kit's headless harness: the first setup, Home, the PIN
//! and its lockout, time running out, and a game played start to finish
//! through a libretro core written here (its frames reach the window's
//! video, the controller reaches it, it pauses under the menu and carries
//! on from where it was left).
//!
//! With `CHANOMA_SHOTS=<dir>`, each screen is also saved there as a PNG
//! at 1920 × 1080, to look at.

use std::ffi::{c_uint, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use aizome_chanoma::app::play::{FilmItem, START_WAIT};
use aizome_chanoma::app::state::{Item, Recent, Subtitles as StateSubtitles};
use aizome_chanoma::app::{Input, MenuKind, Modal, Screen};
use aizome_chanoma::clock::ManualClock;
use aizome_chanoma::devtools::{Field, Focused};
use aizome_chanoma::library::{Look, SYSTEMS};
use aizome_chanoma::pad::{Button, Dir, Family, PadEvent, PadInfo};
use aizome_chanoma::retro::ffi::*;
use aizome_chanoma::rules::{PinHash, Settings};
use aizome_chanoma::store::Dirs;
use aizome_chanoma::ui::keyboard::{Key, Shift};
use aizome_chanoma::ui::pinpad::button_of;
use aizome_chanoma::ui::settings::{Do, Value};
use aizome_chanoma::ui::{MARGIN, W};
use aizome_chanoma::{Chanoma, Config, Msg};
use aizome_kit::layout::Point;
use aizome_kit::sidestep_ui::{Modifiers, NamedKey};
use aizome_kit::testing::Harness;
use aizome_kit::theme::{Appearance, Theme, ThemeChoice};
use aizome_kit::{Size, WindowKey};
use aizome_media::CueBody;

// A libretro core: a 160 × 120 picture, blue (green while B is held) with
// a white square that moves right while Right is held; it counts frames,
// keeps the count in its state, and writes it to its save RAM on Start;
// it rumbles while B is held.

static CORE: Mutex<()> = Mutex::new(());
static ENV: Mutex<Option<retro_environment_t>> = Mutex::new(None);
static VIDEO: Mutex<Option<retro_video_refresh_t>> = Mutex::new(None);
static BATCH: Mutex<Option<retro_audio_sample_batch_t>> = Mutex::new(None);
static INPUT: Mutex<Option<retro_input_state_t>> = Mutex::new(None);
static FRAMES: AtomicU64 = AtomicU64::new(0);
static X: AtomicU32 = AtomicU32::new(0);
static HELD_B: AtomicBool = AtomicBool::new(false);
static LOADED: AtomicBool = AtomicBool::new(false);
/// Between `retro_init` and `retro_deinit`: a callback given outside that
/// is lost, as cores that keep their callbacks in what `retro_init` makes
/// (Mesen) lose them, or crash.
static INITED: AtomicBool = AtomicBool::new(false);
static mut SRAM: [u8; 32] = [0; 32];
/// Frames in which Start was held: each wrote the count to the save RAM.
static SAVED: AtomicU64 = AtomicU64::new(0);
static OPTION: Mutex<String> = Mutex::new(String::new());
/// A game whose bytes start `STUCK` or `SLOW` is still loading until the
/// test lets it go: then a stuck one fails, a slow one starts.
static LOADING: AtomicBool = AtomicBool::new(false);
static LET_GO: AtomicBool = AtomicBool::new(false);
/// The host's rumble, asked for as a game loads.
static RUMBLE: Mutex<Option<unsafe extern "C" fn(c_uint, c_uint, u16) -> bool>> = Mutex::new(None);

unsafe extern "C" fn set_environment(cb: retro_environment_t) {
    *ENV.lock().unwrap() = Some(cb);
    let key = c"test_speed";
    let spec = c"Speed; slow|fast";
    let vars = [
        retro_variable { key: key.as_ptr(), value: spec.as_ptr() },
        retro_variable { key: std::ptr::null(), value: std::ptr::null() },
    ];
    unsafe { cb(RETRO_ENVIRONMENT_SET_VARIABLES, vars.as_ptr() as *mut c_void) };
}
unsafe extern "C" fn set_video(cb: retro_video_refresh_t) {
    if INITED.load(Ordering::SeqCst) {
        *VIDEO.lock().unwrap() = Some(cb);
    }
}
unsafe extern "C" fn set_sample(_: retro_audio_sample_t) {}
unsafe extern "C" fn set_batch(cb: retro_audio_sample_batch_t) {
    *BATCH.lock().unwrap() = Some(cb);
}
unsafe extern "C" fn set_poll(_: retro_input_poll_t) {}
unsafe extern "C" fn set_input(cb: retro_input_state_t) {
    *INPUT.lock().unwrap() = Some(cb);
}
unsafe extern "C" fn init() {
    INITED.store(true, Ordering::SeqCst);
    *VIDEO.lock().unwrap() = None;
    FRAMES.store(0, Ordering::SeqCst);
    X.store(0, Ordering::SeqCst);
}
unsafe extern "C" fn deinit() {
    INITED.store(false, Ordering::SeqCst);
}
unsafe extern "C" fn api_version() -> c_uint {
    RETRO_API_VERSION
}
unsafe extern "C" fn system_info(info: *mut retro_system_info) {
    unsafe {
        (*info).library_name = c"Test Core".as_ptr();
        (*info).library_version = c"1".as_ptr();
        (*info).valid_extensions = c"sfc".as_ptr();
        (*info).need_fullpath = false;
        (*info).block_extract = false;
    }
}
unsafe extern "C" fn av_info(info: *mut retro_system_av_info) {
    unsafe {
        *info = retro_system_av_info {
            geometry: retro_game_geometry {
                base_width: 160,
                base_height: 120,
                max_width: 160,
                max_height: 120,
                aspect_ratio: 4.0 / 3.0,
            },
            timing: retro_system_timing { fps: 60.0, sample_rate: 32_000.0 },
        };
    }
}
unsafe extern "C" fn port_device(_: c_uint, _: c_uint) {}
unsafe extern "C" fn reset() {
    FRAMES.store(0, Ordering::SeqCst);
    X.store(0, Ordering::SeqCst);
}
unsafe extern "C" fn run() {
    let input = INPUT.lock().unwrap().unwrap();
    let env = ENV.lock().unwrap().unwrap();
    let mut var = retro_variable { key: c"test_speed".as_ptr(), value: std::ptr::null() };
    if unsafe { env(RETRO_ENVIRONMENT_GET_VARIABLE, (&mut var as *mut retro_variable).cast()) } && !var.value.is_null()
    {
        *OPTION.lock().unwrap() = unsafe { std::ffi::CStr::from_ptr(var.value) }.to_string_lossy().into_owned();
    }
    let bits = unsafe { input(0, RETRO_DEVICE_JOYPAD, 0, RETRO_DEVICE_ID_JOYPAD_MASK) } as u16;
    let b = bits & (1 << RETRO_DEVICE_ID_JOYPAD_B) != 0;
    HELD_B.store(b, Ordering::SeqCst);
    if let Some(rumble) = *RUMBLE.lock().unwrap() {
        unsafe { rumble(0, RETRO_RUMBLE_STRONG, if b { 0xffff } else { 0 }) };
    }
    if bits & (1 << RETRO_DEVICE_ID_JOYPAD_RIGHT) != 0 {
        X.store((X.load(Ordering::SeqCst) + 1) % 150, Ordering::SeqCst);
    }
    let n = FRAMES.fetch_add(1, Ordering::SeqCst) + 1;
    if bits & (1 << RETRO_DEVICE_ID_JOYPAD_START) != 0 {
        let sram = std::ptr::addr_of_mut!(SRAM).cast::<u8>();
        unsafe { std::ptr::copy_nonoverlapping(n.to_le_bytes().as_ptr(), sram, 8) };
        SAVED.fetch_add(1, Ordering::SeqCst);
    }
    let x = X.load(Ordering::SeqCst) as usize;
    let mut px = vec![if b { 0x0030_a050u32 } else { 0x0020_3080 }; 160 * 120];
    for y in 50..60 {
        for xx in x..x + 10 {
            px[y * 160 + xx] = 0x00ff_ffff;
        }
    }
    let video = VIDEO.lock().unwrap().unwrap();
    unsafe { video(px.as_ptr().cast(), 160, 120, 160 * 4) };
    let sound = vec![0i16; 533 * 2];
    let batch = BATCH.lock().unwrap().unwrap();
    unsafe { batch(sound.as_ptr(), 533) };
}
unsafe extern "C" fn serialize_size() -> usize {
    16
}
unsafe extern "C" fn serialize(data: *mut c_void, size: usize) -> bool {
    if size < 16 {
        return false;
    }
    let mut s = FRAMES.load(Ordering::SeqCst).to_le_bytes().to_vec();
    s.extend_from_slice(&u64::from(X.load(Ordering::SeqCst)).to_le_bytes());
    unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), data.cast::<u8>(), 16) };
    true
}
unsafe extern "C" fn unserialize(data: *const c_void, size: usize) -> bool {
    if size < 16 {
        return false;
    }
    let s = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), 16) };
    FRAMES.store(u64::from_le_bytes(s[..8].try_into().unwrap()), Ordering::SeqCst);
    X.store(u64::from_le_bytes(s[8..].try_into().unwrap()) as u32, Ordering::SeqCst);
    true
}
unsafe extern "C" fn load_game(game: *const retro_game_info) -> bool {
    let env = ENV.lock().unwrap().unwrap();
    let mut format = RETRO_PIXEL_FORMAT_XRGB8888;
    unsafe { env(RETRO_ENVIRONMENT_SET_PIXEL_FORMAT, (&mut format as *mut c_uint).cast()) };
    unsafe extern "C" fn none(_: c_uint, _: c_uint, _: u16) -> bool {
        false
    }
    let mut rumble = retro_rumble_interface { set_rumble_state: none };
    let asked =
        unsafe { env(RETRO_ENVIRONMENT_GET_RUMBLE_INTERFACE, (&mut rumble as *mut retro_rumble_interface).cast()) };
    *RUMBLE.lock().unwrap() = asked.then_some(rumble.set_rumble_state);
    let g = unsafe { &*game };
    let data =
        if g.data.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(g.data.cast::<u8>(), g.size) } };
    if data.starts_with(b"STUCK") || data.starts_with(b"SLOW") {
        LOADING.store(true, Ordering::SeqCst);
        while !LET_GO.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        LOADING.store(false, Ordering::SeqCst);
    }
    let ok = data.starts_with(b"CHANOMA") || data.starts_with(b"SLOW");
    LOADED.store(ok, Ordering::SeqCst);
    ok
}
unsafe extern "C" fn unload_game() {
    LOADED.store(false, Ordering::SeqCst);
    *RUMBLE.lock().unwrap() = None;
}
unsafe extern "C" fn memory_data(id: c_uint) -> *mut c_void {
    if id == RETRO_MEMORY_SAVE_RAM { std::ptr::addr_of_mut!(SRAM).cast() } else { std::ptr::null_mut() }
}
unsafe extern "C" fn memory_size(id: c_uint) -> usize {
    if id == RETRO_MEMORY_SAVE_RAM { 32 } else { 0 }
}

fn test_core() -> Api {
    Api {
        set_environment,
        set_video_refresh: set_video,
        set_audio_sample: set_sample,
        set_audio_sample_batch: set_batch,
        set_input_poll: set_poll,
        set_input_state: set_input,
        init,
        deinit,
        api_version,
        get_system_info: system_info,
        get_system_av_info: av_info,
        set_controller_port_device: port_device,
        reset,
        run,
        serialize_size,
        serialize,
        unserialize,
        load_game,
        unload_game,
        get_memory_data: memory_data,
        get_memory_size: memory_size,
    }
}

// The harness.

const PIN: &str = "2468";

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("chanoma-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A household set up with the PIN, a game folder holding one game, and a
/// stand-in core for it.
fn household(name: &str, settings: impl FnOnce(&mut Settings)) -> (Dirs, PathBuf) {
    let root = temp(name);
    let dirs = Dirs::under(&root);
    let games = root.join("Games");
    std::fs::create_dir_all(games.join("snes")).unwrap();
    std::fs::write(games.join("snes/Test Quest (USA).sfc"), b"CHANOMA test game").unwrap();
    let cores = root.join("cores");
    std::fs::create_dir_all(&cores).unwrap();
    std::fs::write(cores.join("snes9x_libretro.so"), b"").unwrap();
    let mut s = Settings {
        pin: Some(PinHash::new(PIN, 10)),
        pin_length: Some(4),
        game_folders: vec![games],
        setup_done: true,
        ..Settings::default()
    };
    s.games_allowed.insert("snes/snes/Test Quest (USA).sfc".into());
    settings(&mut s);
    aizome_chanoma::store::write(&dirs.settings(), &s).unwrap();
    (dirs, cores)
}

fn config(dirs: Dirs, cores: PathBuf, clock: ManualClock) -> Config {
    let root = cores.parent().unwrap().to_path_buf();
    Config {
        dirs,
        clock: Box::new(clock),
        pads: false,
        grab: false,
        silent: true,
        pin_rounds: 10,
        core_dirs: vec![cores],
        metadata: None,
        art_url: None,
        database: None,
        fullscreen: false,
        scan: true,
        core_override: Some(test_core()),
        free_bios: false,
        signals: false,
        account: ("ann".into(), "Ann".into()),
        authenticator: std::sync::Arc::new(aizome_sys::pam::Fixed("hunter2".into())),
        h24: true,
        // Beside the cores: a home and a folder drives appear in, for the
        // folder picker.
        home: root.join("home"),
        mounts: vec![root.join("media")],
        mpris: false,
        drives: false,
        webos: false,
        cec: false,
        tv: false,
        after_crash: None,
        compositor: false,
        // Never in these flows but the screensaver's own.
        saver_after: Duration::from_secs(24 * 3600),
        display_settings: root.join("home/.config/aizome/settings.toml"),
    }
}

fn harness(config: Config) -> Harness<Chanoma> {
    let mut h = Harness::new(Chanoma::new(config));
    let w = h.window();
    h.resize(w, Size::new(1920.0, 1080.0));
    let pad = PadInfo {
        id: 1,
        slot: 0,
        name: "Xbox Wireless Controller".into(),
        family: Family::Xbox,
        bluetooth: true,
        guid: String::new(),
        uniq: String::new(),
        battery: Some((80, false)),
        source: aizome_chanoma::pad::mapping::Source::Database,
        rumble: true,
        buttons: aizome_chanoma::pad::Button::all_bits(),
    };
    h.send(Msg::Pad(PadEvent::Connected(pad)));
    until(&mut h, |a| a.scanned);
    h
}

/// Take the program's messages until `f` holds (threads answer in real
/// time: generous on a loaded machine).
fn until(h: &mut Harness<Chanoma>, f: impl Fn(&Chanoma) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f(h.program()) {
        assert!(Instant::now() < end, "timed out on {:?}", h.program().screen);
        h.settle(Duration::from_millis(20), |a| f(a));
    }
}

fn input(h: &mut Harness<Chanoma>, i: Input) {
    h.send(Msg::Input(i));
}

fn press(h: &mut Harness<Chanoma>, b: Button) {
    for pressed in [true, false] {
        h.send(Msg::Pad(PadEvent::Button { id: 1, slot: 0, button: b, pressed }));
    }
}

fn press_on(h: &mut Harness<Chanoma>, id: u32, b: Button) {
    for pressed in [true, false] {
        h.send(Msg::Pad(PadEvent::Button { id, slot: id as usize - 1, button: b, pressed }));
    }
}

/// Press a PIN on the controller: each digit is the legend's button in
/// that place (1 is Up).
fn type_pin(h: &mut Harness<Chanoma>, pin: &str) {
    for d in pin.bytes() {
        press(h, button_of(d - b'0').expect("a digit"));
    }
}

/// The presses typed on the PIN pad so far.
fn typed(h: &Harness<Chanoma>) -> usize {
    match &h.program().modal {
        Some(Modal::Pin { pin, .. }) => pin.typed.len(),
        _ => panic!("the pad isn't there"),
    }
}

fn shot(h: &mut Harness<Chanoma>, name: &str) {
    let w = h.window();
    shot_of(h, w, name);
}

fn shot_of(h: &mut Harness<Chanoma>, w: WindowKey, name: &str) {
    if let Some(dir) = std::env::var_os("CHANOMA_SHOTS") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        // In Night, and in Day and High contrast beside it: Aizome's apps
        // must look finished in each.
        for (suffix, theme) in
            [("-day", ThemeChoice::Day), ("-hc", ThemeChoice::HighContrast), ("", ThemeChoice::Night)]
        {
            h.set_appearance(Appearance { theme, ..Appearance::default() });
            h.save_png(w, dir.join(format!("{name}{suffix}.png")), 1.0);
        }
    }
}

fn core_lock() -> MutexGuard<'static, ()> {
    CORE.lock().unwrap_or_else(|e| e.into_inner())
}

fn exists(p: &Path) -> bool {
    p.is_file()
}

/// One of the engine's test media (a film with subtitles beside it, say).
fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../crates/aizome-media/tests/fixtures").join(name)
}

#[test]
fn the_first_setup_chooses_a_pin_then_hands_over_to_the_kids() {
    let root = temp("first");
    let dirs = Dirs::under(&root);
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs.clone(), root.join("cores"), clock));
    assert_eq!(h.program().screen, Screen::Welcome);
    shot(&mut h, "01-welcome");
    input(&mut h, Input::Ok);
    assert!(matches!(h.program().modal, Some(Modal::Pin { .. })));
    // Five presses of the legend's buttons, a slip taken back with Delete
    // (B), then Done (A).
    type_pin(&mut h, "1357");
    press(&mut h, Button::Up);
    assert_eq!(typed(&h), 5);
    press(&mut h, Button::East);
    assert_eq!(typed(&h), 4);
    shot(&mut h, "02-choose-pin");
    // The stick, Start and Select aren't a PIN's: nothing's typed.
    h.send(Msg::Pad(PadEvent::Nav { id: 1, slot: 0, dir: Dir::Left, repeat: false }));
    for b in [Button::Start, Button::Select] {
        press(&mut h, b);
    }
    assert_eq!(typed(&h), 4);
    // The right trigger is 0.
    press(&mut h, Button::R2);
    assert_eq!(typed(&h), 5);
    press(&mut h, Button::South);
    // Again on the keyboard (the arrows, Page Up and Down, Tab, Space),
    // but another PIN: they don't match.
    for i in [Input::Dir(Dir::Up), Input::Prev, Input::Next, Input::Alt, Input::Space] {
        input(&mut h, i);
    }
    input(&mut h, Input::Ok);
    let Some(Modal::Pin { pin, .. }) = &h.program().modal else { panic!("the pad went") };
    assert_eq!(pin.error.as_deref(), Some("They didn't match. Try again"));
    type_pin(&mut h, "13570");
    press(&mut h, Button::South);
    type_pin(&mut h, "13570");
    press(&mut h, Button::South);
    until(&mut h, |a| a.screen == Screen::GrownUps);
    assert!(h.program().is_grownup());
    assert_eq!(h.program().settings.pin_length, Some(5));
    shot(&mut h, "03-settings-time");
    // Weekday time: one step right is half an hour.
    input(&mut h, Input::Ok);
    input(&mut h, Input::Dir(Dir::Right));
    assert_eq!(h.program().settings.limits.daily[0], Some(30));
    assert_eq!(h.program().settings.limits.daily[4], Some(30));
    assert_eq!(h.program().settings.limits.daily[5], None);
    // Back, Back: out, and the kids have it.
    input(&mut h, Input::Back);
    input(&mut h, Input::Back);
    assert_eq!(h.program().screen, Screen::Home);
    assert!(!h.program().is_grownup());
    let saved: Settings = aizome_chanoma::store::read(&dirs.settings());
    assert!(saved.setup_done && saved.pin.as_ref().is_some_and(|p| p.verify("13570")));
}

#[test]
fn home_shows_what_kids_may_have_and_grown_ups_see_the_rest() {
    let (dirs, cores) = household("home", |s| {
        s.services = vec!["pbs-kids".into(), "netflix".into()];
    });
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    assert_eq!(h.program().screen, Screen::Home);
    let titles: Vec<String> = h.program().home_view().shelves.iter().map(|s| s.title.clone()).collect();
    assert_eq!(titles, ["Watch", "Games", "More"]);
    let watch: Vec<String> = h.program().home_view().shelves[0].tiles.iter().map(|t| t.label.clone()).collect();
    assert_eq!(watch, ["PBS KIDS", "Netflix"]);
    shot(&mut h, "04-home-kids");
    // The grown-ups' door asks for the PIN.
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    assert!(matches!(h.program().modal, Some(Modal::Pin { .. })));
    shot(&mut h, "05-pin-keyboard");
    // Typed on the keyboard by the legend's numbers, 9 and 0 among them,
    // and Backspace takes them back.
    input(&mut h, Input::Digit(9));
    input(&mut h, Input::Digit(0));
    assert_eq!(typed(&h), 2);
    input(&mut h, Input::Erase);
    input(&mut h, Input::Erase);
    assert_eq!(typed(&h), 0);
    for d in PIN.bytes() {
        input(&mut h, Input::Digit(d - b'0'));
    }
    until(&mut h, |a| a.is_grownup());
    assert!(h.program().modal.is_none());
    let shelves = h.program().home_view().shelves;
    assert!(shelves[0].tiles.len() > 5, "every service shows to a grown-up");
    assert!(shelves[0].tiles.iter().any(|t| t.sub == "Grown-ups only"));
    shot(&mut h, "06-home-grownup");
}

#[test]
fn a_pin_is_the_same_presses_on_any_controller() {
    // The PIN was made on the Xbox controller (Down, Right, RB, X); a
    // Nintendo one, its yes and no the other way round, presses it too.
    let (dirs, cores) = household("pin-pads", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    let switch = PadInfo {
        id: 2,
        slot: 1,
        name: "Nintendo Switch Pro Controller".into(),
        family: Family::Nintendo,
        bluetooth: true,
        guid: String::new(),
        uniq: String::new(),
        battery: None,
        source: aizome_chanoma::pad::mapping::Source::Database,
        rumble: false,
        buttons: aizome_chanoma::pad::Button::all_bits(),
    };
    h.send(Msg::Pad(PadEvent::Connected(switch)));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    // A slip: B, the bottom button, is no on a Nintendo controller, so it
    // takes the press back (A, the right one, would be Done).
    press_on(&mut h, 2, Button::Down);
    press_on(&mut h, 2, Button::Up);
    press_on(&mut h, 2, Button::South);
    assert_eq!(typed(&h), 1);
    assert_eq!(h.program().family, Family::Nintendo, "the legend shows the controller in hand");
    shot(&mut h, "05-pin-nintendo");
    for b in [Button::Right, Button::R1] {
        press_on(&mut h, 2, b);
    }
    // The Xbox controller's X is where the Nintendo one's Y is: the last.
    press_on(&mut h, 1, Button::West);
    until(&mut h, |a| a.is_grownup());
    assert!(h.program().modal.is_none());
}

#[test]
fn a_pad_without_triggers_presses_nine_and_zero_as_chords() {
    // Shaped as Nintendo's Super pad: no triggers, so 9 is Select with
    // the left shoulder and 0 Select with the right, and the legend says
    // so; its other buttons press as any controller's do.
    let (dirs, cores) = household("pin-snes", |s| {
        s.pin = Some(PinHash::new("9015", 10));
        s.pin_length = Some(4);
    });
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    let snes = [
        Button::Up,
        Button::Down,
        Button::Left,
        Button::Right,
        Button::South,
        Button::East,
        Button::West,
        Button::North,
        Button::L1,
        Button::R1,
        Button::Select,
        Button::Start,
    ];
    let pad = PadInfo {
        id: 3,
        slot: 2,
        name: "8BitDo SN30 Modkit".into(),
        family: Family::Nintendo,
        bluetooth: true,
        guid: String::new(),
        uniq: String::new(),
        battery: None,
        source: aizome_chanoma::pad::mapping::Source::Database,
        rumble: false,
        buttons: snes.iter().fold(0, |b, x| b | x.bit()),
    };
    h.send(Msg::Pad(PadEvent::Connected(pad)));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    let held = |h: &mut Harness<Chanoma>, b: Button, pressed: bool| {
        h.send(Msg::Pad(PadEvent::Button { id: 3, slot: 2, button: b, pressed }));
    };
    // The legend's 9 and 0 are chords for this one.
    press_on(&mut h, 3, Button::Up);
    let Some(aizome_chanoma::ui::Overlay::Pin(p)) = h.program().overlay() else { panic!("no pad") };
    use aizome_chanoma::ui::pinpad::{Press, presses};
    assert_eq!(presses(p.have)[8], Some(Press::Chord(Button::Select, Button::L1)));
    press_on(&mut h, 3, Button::South);
    assert_eq!(typed(&h), 0, "B on a Nintendo pad takes the press back");
    held(&mut h, Button::Select, true);
    press_on(&mut h, 3, Button::L1);
    press_on(&mut h, 3, Button::R1);
    held(&mut h, Button::Select, false);
    assert_eq!(typed(&h), 2);
    shot(&mut h, "05-pin-chords");
    // Let go of Select, the shoulder is itself again: 1, then 5.
    press_on(&mut h, 3, Button::Up);
    press_on(&mut h, 3, Button::L1);
    until(&mut h, |a| a.is_grownup());
}

#[test]
fn wrong_pins_wait_longer_each_time() {
    let (dirs, cores) = household("pins", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs.clone(), cores, clock));
    assert_eq!(h.program().screen, Screen::Home);
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    for _ in 0..3 {
        type_pin(&mut h, "1111");
        until(&mut h, |a| matches!(&a.modal, Some(Modal::Pin { pin, .. }) if !pin.checking));
    }
    let now = h.program().now_secs();
    assert_eq!(h.program().lockout.wait(now), Some(30));
    shot(&mut h, "07-pin-locked");
    // While it waits, presses do nothing.
    type_pin(&mut h, PIN);
    assert!(!h.program().is_grownup());
    // The wait survives a restart.
    let saved: aizome_chanoma::rules::Lockout = aizome_chanoma::store::read(&dirs.state.join("lockout.json"));
    assert_eq!(saved.failures, 3);
}

#[test]
fn a_game_plays_pauses_and_carries_on_where_it_was_left() {
    let _core = core_lock();
    let (dirs, cores) = household("game", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs.clone(), cores, clock));
    // Games is the second shelf.
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.screen == Screen::Playing);
    assert!(LOADED.load(Ordering::SeqCst));
    assert_eq!(*OPTION.lock().unwrap(), "slow", "the core's option, at its default");
    let shared = h.program().shared.clone();
    shared.set(0, true, Button::South.bit() | Button::Right.bit(), [0.0; 6]);
    let start = Instant::now();
    while !(HELD_B.load(Ordering::SeqCst) && X.load(Ordering::SeqCst) > 5) {
        assert!(start.elapsed() < Duration::from_secs(10), "the controller didn't reach the game");
        std::thread::sleep(Duration::from_millis(10));
    }
    // Frames reach the window's video.
    let sinks: Vec<u64> = h.platform.video_sinks.values().map(|(_, d)| d.shown()).collect();
    assert!(sinks.iter().any(|n| *n > 5), "frames shown: {sinks:?}");
    let (_, detached) = h.platform.video_sinks.values().next().unwrap();
    assert_eq!(detached.last_size(), Some((160 * 6, 120 * 6)), "enlarged as far as it goes for 1080 lines");
    shared.set(0, true, 0, [0.0; 6]);
    // A keyboard reaches the game's window too (its stage moved when the
    // picture came): F1 is Home, Escape closes the menu again.
    let w = h.window();
    h.named(w, NamedKey::F(1), Modifiers::NONE);
    assert!(matches!(h.program().modal, Some(Modal::Menu { kind: MenuKind::Game, .. })), "F1 opens the menu");
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    assert!(h.program().modal.is_none(), "Escape closes it");
    // Escape alone opens it too, and a click beside it puts it away.
    let game_menu = |h: &Harness<Chanoma>| matches!(h.program().modal, Some(Modal::Menu { kind: MenuKind::Game, .. }));
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    assert!(game_menu(&h), "Escape opens the menu");
    h.click(w, Point::new(40.0, 540.0));
    assert!(h.program().modal.is_none(), "a click beside the menu");
    // The pointer moving brings the bar down; its Home is the menu.
    h.move_to(w, Point::new(960.0, 540.0));
    assert!(h.program().bar_until.is_some(), "the bar comes with the pointer");
    shot(&mut h, "08-game-bar");
    h.click(w, Point::new(200.0, 76.0));
    assert!(game_menu(&h), "the bar's Home");
    assert!(h.program().bar_until.is_none(), "the menu in its place");
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    // A click on the game: the menu.
    h.click(w, Point::new(960.0, 700.0));
    assert!(game_menu(&h), "a click on the picture");
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    assert!(h.program().modal.is_none());
    // Home pauses it under the menu.
    press(&mut h, Button::Guide);
    assert!(matches!(h.program().modal, Some(Modal::Menu { kind: MenuKind::Game, .. })));
    std::thread::sleep(Duration::from_millis(100));
    let paused_at = FRAMES.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(FRAMES.load(Ordering::SeqCst), paused_at, "paused");
    shot(&mut h, "08-game-menu");
    // Stop playing: kept where it was left.
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::Home);
    let file = h.program().library.games.iter().find(|g| g.title == "Test Quest").unwrap().file_key();
    let state = dirs.states().join(format!("{file}.state"));
    assert!(exists(&state), "{}", state.display());
    assert!(exists(&dirs.states().join(format!("{file}.png"))));
    let left_at = FRAMES.load(Ordering::SeqCst);
    // An existing installation has the old flattened filename. It still
    // resumes, and its next save goes to the game's unique filename.
    let legacy = dirs.states().join("snes~snes~Test Quest (USA).sfc.state");
    std::fs::rename(&state, &legacy).unwrap();
    // It leads Home now, and carries on from there.
    let home = h.program().home_view();
    assert_eq!(home.shelves[0].title, "Keep playing");
    assert_eq!(h.program().focus.row, 0, "Home starts at the top again");
    shot(&mut h, "09-home-keep-playing");
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.screen == Screen::Playing);
    let start = Instant::now();
    while FRAMES.load(Ordering::SeqCst) < left_at {
        assert!(start.elapsed() < Duration::from_secs(10), "it didn't carry on");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(FRAMES.load(Ordering::SeqCst) >= left_at);
    assert!(h.program().toast.as_ref().is_some_and(|t| t.0 == "Carrying on where you left off"));
    press(&mut h, Button::Guide);
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    assert!(exists(&state) && exists(&legacy));
}

/// Two different games that go by one name (the same path in two folders
/// added separately) each keep their own saves. Played while the first's
/// drive is away, the second doesn't carry on from the first's place or
/// write over its save, and the first finds its own as it left them.
#[test]
fn two_games_of_one_name_each_keep_their_own_saves() {
    use aizome_chanoma::retro::{CoreSource, Event, Launch, Session};
    use aizome_chanoma::saves::{Print, Whose};
    let _core = core_lock();
    let here = temp("one-name");
    let game = |folder: &str, bytes: &[u8]| {
        let path = here.join(folder).join("gb/Demo.gb");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let first = game("home", b"CHANOMA one game");
    let second = game("stick", b"CHANOMA another game");
    // What the one name gives them both.
    let (ram, state, picture) = (here.join("saves/n.srm"), here.join("states/n.state"), here.join("states/n.png"));
    // Play `game` a moment, saving in it (the test core's Start writes its
    // frame count, which starts over with each game) once it is past frame
    // `past`, and leave it: whether it carried on, and whose saves it had.
    let play = |game: &Path, past: u64| {
        let launch = Launch {
            core: CoreSource::Api(test_core()),
            game: game.to_owned(),
            save_ram: ram.clone(),
            legacy_key: None,
            state: state.clone(),
            picture: picture.clone(),
            resume: true,
            system_dir: here.join("system"),
            bios: Vec::new(),
            found_bios: Vec::new(),
            save_dir: here.join("saves"),
            players: 1,
            prefer: Vec::new(),
            screen_lines: 1080,
            silent: true,
            unpack_dir: here.join("unzipped"),
            extensions: &[],
        };
        let pads = Arc::new(aizome_chanoma::pad::Shared::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let session = Session::start(launch, None, pads.clone(), None, move |e| {
            let _ = tx.send(e);
        });
        let Ok(Event::Started { resumed, whose, .. }) = rx.recv_timeout(Duration::from_secs(10)) else {
            panic!("it didn't start")
        };
        // Held until the game has saved: a press takes a moment to reach it.
        let saved = SAVED.load(Ordering::SeqCst);
        pads.set(0, true, Button::Start.bit(), [0.0; 6]);
        let end = Instant::now() + Duration::from_secs(10);
        while SAVED.load(Ordering::SeqCst) == saved || FRAMES.load(Ordering::SeqCst) <= past {
            assert!(Instant::now() < end, "Start didn't reach the game");
            std::thread::sleep(Duration::from_millis(5));
        }
        pads.set(0, true, 0, [0.0; 6]);
        session.stop(true);
        (resumed, whose)
    };
    let read = |p: &Path| std::fs::read(p).unwrap();

    // The first played has the name's own files.
    assert_eq!(play(&first, 0), (false, Whose::Own));
    assert!(exists(&ram) && exists(&state) && exists(&picture));
    let firsts = (read(&ram), read(&state), read(&picture));
    let saved_at = u64::from_le_bytes(firsts.0[..8].try_into().unwrap());

    // The second, with the first's drive away: not from the first's place,
    // and into files of its own. (It saves later than the first did: a
    // save the same as the one it started from isn't written again.)
    let print = Print::of(&second).unwrap();
    assert_eq!(play(&second, saved_at), (false, Whose::Apart(print.clone())));
    let own = |p: &Path| aizome_chanoma::saves::apart(p, &print);
    for kept in [&ram, &state, &picture] {
        assert!(exists(&own(kept)), "{}", own(kept).display());
    }
    assert_ne!(read(&own(&ram)), firsts.0, "it saved its own progress");
    assert_eq!((read(&ram), read(&state), read(&picture)), firsts, "the first's are as it left them");

    // Each carries on from its own place.
    let seconds = (read(&own(&ram)), read(&own(&state)));
    assert_eq!(play(&first, 0), (true, Whose::Own));
    assert_eq!((read(&own(&ram)), read(&own(&state))), seconds, "the second's are as it left them");
    assert_eq!(play(&second, 0), (true, Whose::Apart(print)));
}

/// A game's file replaced by another of its name isn't carried on from
/// where the first was left: Chanoma finds its saves and its picture
/// beside the first's, which stay.
#[test]
fn a_file_replaced_under_a_games_name_starts_from_its_own_place() {
    use aizome_chanoma::saves::Print;
    let _core = core_lock();
    let (dirs, cores) = household("replaced", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs.clone(), cores, clock));
    let stop = |h: &mut Harness<Chanoma>| {
        press(h, Button::Guide);
        input(h, Input::Dir(Dir::Down));
        input(h, Input::Dir(Dir::Down));
        input(h, Input::Ok);
        assert_eq!(h.program().screen, Screen::Home);
    };
    let carried_on =
        |h: &Harness<Chanoma>| h.program().toast.as_ref().is_some_and(|t| t.0 == "Carrying on where you left off");
    let game = h.program().library.games.iter().find(|g| g.title == "Test Quest").unwrap().clone();
    let file = game.file_key();
    let state = dirs.states().join(format!("{file}.state"));
    let picture = dirs.states().join(format!("{file}.png"));

    // Games is the second shelf.
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.screen == Screen::Playing);
    stop(&mut h);
    assert!(h.program().recent.apart.is_empty());
    assert_eq!(h.program().left_picture(&game), picture);
    let firsts = (std::fs::read(&state).unwrap(), std::fs::read(&picture).unwrap());

    // Another game where the first was. It leads Home as the first did.
    std::fs::write(&game.path, b"CHANOMA another game").unwrap();
    let print = Print::of(&game.path).unwrap();
    assert_eq!(h.program().home_view().shelves[0].title, "Keep playing");
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.screen == Screen::Playing);
    assert!(!carried_on(&h), "not from where the first was left");
    assert_eq!(h.program().recent.apart.get(&game.key), Some(&print));
    stop(&mut h);
    let own = aizome_chanoma::saves::apart(&picture, &print);
    assert!(exists(&own), "{}", own.display());
    assert_eq!(h.program().left_picture(&game), own);
    assert_eq!((std::fs::read(&state).unwrap(), std::fs::read(&picture).unwrap()), firsts);
    // Kept between runs, with what was played.
    let kept = aizome_chanoma::app::state::Recent::load(&dirs);
    assert_eq!(kept.apart.get(&game.key), Some(&print));

    // It carries on from its own place.
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.screen == Screen::Playing);
    assert!(carried_on(&h));
    stop(&mut h);
}

/// Choose the tile called `label` at Home.
fn choose(h: &mut Harness<Chanoma>, label: &str) {
    let home = h.program().home_view();
    let at = home
        .shelves
        .iter()
        .enumerate()
        .find_map(|(row, s)| s.tiles.iter().position(|t| t.label == label).map(|col| (row, col)));
    let Some((row, col)) = at else { panic!("no {label:?} at Home") };
    h.program_mut().focus = aizome_chanoma::ui::Focus { row, col };
    input(h, Input::Ok);
}

/// Wait until a game stuck or slow is in its core's hands.
fn loading() {
    let start = Instant::now();
    while !LOADING.load(Ordering::SeqCst) {
        assert!(start.elapsed() < Duration::from_secs(10), "the game didn't reach its core");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Let a stuck game's core go, and wait until Chanoma has seen it end.
fn let_go(h: &mut Harness<Chanoma>) {
    LET_GO.store(true, Ordering::SeqCst);
    until(h, |a| !a.starts.stuck());
    LET_GO.store(false, Ordering::SeqCst);
}

/// The games in Keep playing, by key.
fn recent_games(h: &Harness<Chanoma>) -> Vec<String> {
    let items = &h.program().recent.items;
    items.iter().filter_map(|i| if let Item::Game { key } = i { Some(key.clone()) } else { None }).collect()
}

/// The question over a game taking long to start: its title.
fn slow_note(h: &Harness<Chanoma>) -> Option<String> {
    match &h.program().modal {
        Some(Modal::Menu { kind: MenuKind::Slow, menu }) => Some(menu.title.clone()),
        _ => None,
    }
}

fn starting(h: &Harness<Chanoma>, title: &str) -> bool {
    matches!(&h.program().screen, Screen::Starting(t) if t == title)
}

#[test]
fn a_game_slow_to_start_is_asked_about_and_back_or_home_always_stops_it() {
    let _core = core_lock();
    let stuck = "snes/snes/Stuck Quest (USA).sfc";
    let slow = "snes/snes/Slow Quest (USA).sfc";
    let test = "snes/snes/Test Quest (USA).sfc";
    let (dirs, cores) = household("slow", |s| {
        s.games_allowed.insert(stuck.into());
        s.games_allowed.insert(slow.into());
    });
    let games = cores.parent().unwrap().join("Games/snes");
    std::fs::write(games.join("Stuck Quest (USA).sfc"), b"STUCK test game").unwrap();
    std::fs::write(games.join("Slow Quest (USA).sfc"), b"SLOW test game").unwrap();
    // The stuck one was played before: it's in Keep playing.
    Recent { items: vec![Item::Game { key: stuck.into() }], ..Recent::default() }.save(&dirs);
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));

    // Back while it starts: called off at once, though its core is stuck.
    // Called off this soon, it keeps its place in Keep playing.
    choose(&mut h, "Stuck Quest");
    assert!(starting(&h, "Stuck Quest"), "{:?}", h.program().screen);
    loading();
    shot(&mut h, "30-game-starting");
    press(&mut h, Button::East);
    assert_eq!(h.program().screen, Screen::Home);
    assert!(h.program().starts.stuck(), "its core hasn't let go");
    assert_eq!(recent_games(&h), [stuck]);

    // Another game waits for that core to let go, and after a while it's
    // asked about. Kept waiting for, it starts once the core lets go.
    choose(&mut h, "Test Quest");
    assert!(starting(&h, "Test Quest") && h.program().starts.behind());
    h.advance(START_WAIT - Duration::from_secs(1));
    assert_eq!(slow_note(&h), None, "not asked yet");
    h.advance(Duration::from_secs(1));
    assert_eq!(slow_note(&h).as_deref(), Some("The game before is stuck"));
    shot(&mut h, "31-game-behind-a-stuck-one");
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    assert!(h.program().modal.is_none() && starting(&h, "Test Quest"), "Keep waiting");
    assert!(h.program().starts.slow());
    LET_GO.store(true, Ordering::SeqCst);
    until(&mut h, |a| a.screen == Screen::Playing);
    LET_GO.store(false, Ordering::SeqCst);
    assert!(LOADED.load(Ordering::SeqCst) && !h.program().starts.stuck());
    press(&mut h, Button::Guide);
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::Home);
    assert_eq!(recent_games(&h), [test, stuck]);

    // Stuck again: after a while, Stop it now. Stopped after taking that
    // long, it leaves Keep playing.
    choose(&mut h, "Stuck Quest");
    loading();
    h.advance(START_WAIT);
    assert_eq!(slow_note(&h).as_deref(), Some("Taking a long time to start"));
    shot(&mut h, "32-game-slow");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::Home);
    assert_eq!(recent_games(&h), [test]);
    let_go(&mut h);

    // Once more: the question put away with Back is waiting on, and Home
    // stops it whenever.
    choose(&mut h, "Stuck Quest");
    loading();
    h.advance(START_WAIT);
    assert!(slow_note(&h).is_some());
    press(&mut h, Button::East);
    assert!(h.program().modal.is_none() && starting(&h, "Stuck Quest"));
    shot(&mut h, "33-game-still-starting");
    press(&mut h, Button::Guide);
    assert_eq!(h.program().screen, Screen::Home);
    let_go(&mut h);

    // A game slow but not stuck: the question goes when it starts.
    choose(&mut h, "Slow Quest");
    loading();
    h.advance(START_WAIT);
    assert!(slow_note(&h).is_some());
    LET_GO.store(true, Ordering::SeqCst);
    until(&mut h, |a| a.screen == Screen::Playing);
    LET_GO.store(false, Ordering::SeqCst);
    assert!(h.program().modal.is_none(), "the question went");
    assert_eq!(recent_games(&h)[0], slow);
    press(&mut h, Button::Guide);
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::Home);
}

#[test]
fn a_film_shows_its_subtitles_and_keeps_the_choice_for_next_time() {
    // The engine's two-second test card, with a SubRip file beside it.
    let videos = std::env::temp_dir().join(format!("chanoma-test-film-{}", std::process::id())).join("Videos");
    let (dirs, cores) = household("film", |s| {
        s.video_folders = vec![videos.clone()];
        s.new_films = aizome_chanoma::rules::NewGames::Allow;
    });
    std::fs::create_dir_all(&videos).unwrap();
    for f in ["clip.mp4", "clip.srt"] {
        std::fs::copy(fixture(f), videos.join(f)).unwrap();
    }
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    let open_film = |h: &mut Harness<Chanoma>| {
        let row = h.program().home_view().shelves.iter().position(|s| s.title == "Films and shows").expect("films");
        while h.program().focus.row < row {
            input(h, Input::Dir(Dir::Down));
        }
        input(h, Input::Ok);
        until(h, |a| a.screen == Screen::Film && a.film.as_ref().is_some_and(|f| f.info.is_some()));
    };
    open_film(&mut h);

    // Its subtitles, found beside it, show as it plays; paused there.
    until(&mut h, |a| a.film_subtitles().is_some());
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.film.as_ref().is_some_and(|f| !f.playing));
    let subs = h.program().film_subtitles().expect("still showing, paused");
    assert!(matches!(&subs.cues[0].body, CueBody::Text { text, italic: true, .. } if text == "First line"));
    shot(&mut h, "16-film-subtitles");

    // The film's menu offers them (one sound track: no language to choose).
    input(&mut h, Input::Back);
    assert!(matches!(h.program().modal, Some(Modal::Menu { kind: MenuKind::Film, .. })));
    let (items, words) = h.program().film_menu();
    assert_eq!(items, [FilmItem::Keep, FilmItem::Subtitles, FilmItem::Stop]);
    assert_eq!(words[1], "Subtitles: Track 1");
    shot(&mut h, "17-film-menu");
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    assert!(matches!(h.program().modal, Some(Modal::Menu { kind: MenuKind::Subtitles, .. })));
    assert_eq!(h.program().modal_focus, 1, "on the track showing");
    shot(&mut h, "18-film-subtitles-menu");
    // Back goes back to the film's menu; there again, Off.
    input(&mut h, Input::Back);
    assert!(matches!(h.program().modal, Some(Modal::Menu { kind: MenuKind::Film, .. })));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    input(&mut h, Input::Dir(Dir::Up));
    input(&mut h, Input::Ok);
    assert!(h.program().modal.is_none());
    until(&mut h, |a| a.film.as_ref().is_some_and(|f| f.subtitles.is_none()) && a.film_subtitles().is_none());
    let kept = h.program().recent.languages.get(&videos.join("clip.mp4").to_string_lossy().into_owned()).cloned();
    assert_eq!(kept.and_then(|l| l.subtitles), Some(StateSubtitles::Off), "kept for the film");

    // The desktop's media controls play and pause it, and stop it.
    h.send(Msg::Mpris(aizome_mpris::Action::Toggle));
    until(&mut h, |a| a.film.as_ref().is_some_and(|f| f.playing));
    h.send(Msg::Mpris(aizome_mpris::Action::Stop));
    assert_eq!(h.program().screen, Screen::Home);

    // Next time, it plays without them.
    open_film(&mut h);
    until(&mut h, |a| a.film.as_ref().is_some_and(|f| f.playing && f.subtitles.is_none()));
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1200) {
        h.settle(Duration::from_millis(20), |_| false);
        assert!(h.program().film_subtitles().is_none(), "subtitles off, as chosen");
    }
}

#[test]
fn a_page_always_has_a_way_home_by_keyboard_and_mouse() {
    // A stand-in for the browser: it stays until it's stopped and shows no
    // window (there's no compositor here), so the page showing is told by
    // hand, as the compositor's word on the Home key is.
    let browser = std::env::temp_dir().join(format!("chanoma-test-page-{}", std::process::id())).join("browser");
    let (dirs, cores) = household("page", |s| {
        s.services = vec!["pbs-kids".into()];
        s.browser = Some(browser.display().to_string());
    });
    std::fs::write(&browser, "#!/bin/sh\nexec sleep 60\n").unwrap();
    std::fs::set_permissions(&browser, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    let page_menu = |h: &Harness<Chanoma>| matches!(h.program().modal, Some(Modal::Menu { kind: MenuKind::Page, .. }));
    // PBS KIDS, the first tile.
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::Watching);
    shot(&mut h, "10-page-opening");

    // Chanoma's own screen, till the page shows: its Home hint is a
    // button for the mouse, and Escape is the menu too.
    let w = h.window();
    h.click(w, Point::new(110.0, 1016.0));
    assert!(page_menu(&h), "the Home hint, clicked");
    h.click(w, Point::new(40.0, 540.0));
    assert!(h.program().modal.is_none(), "a click beside the menu");
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    assert!(page_menu(&h), "Escape");
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    assert!(h.program().modal.is_none());

    // The page shows: how to come back is said over it, and a strip along
    // the top waits for the pointer.
    h.send(Msg::Browser(h.program().page_serial, aizome_chanoma::browser::Event::Shown(7)));
    assert_eq!(h.program().toast.as_ref().map(|t| t.0.as_str()), Some("Press Home on the controller to come back"));
    // Kept to the service in kids' mode: a link elsewhere stays, said so.
    assert!(h.program().page.as_ref().is_some_and(|p| p.browser.is_kept()));
    h.send(Msg::Browser(h.program().page_serial, aizome_chanoma::browser::Event::Outside("www.example.com".into())));
    assert_eq!(h.program().toast.as_ref().map(|t| t.0.as_str()), Some("That's outside PBS KIDS Video"));
    assert_eq!(h.program().screen, Screen::Watching);
    let edge = h.program().edge.expect("the strip along the top");
    h.resize(edge, Size::new(1920.0, 2.0));
    let over = |h: &mut Harness<Chanoma>| {
        let hud = h.program().hud.expect("the overlay");
        h.resize(hud, Size::new(1920.0, 1080.0));
        hud
    };
    // The pointer pushed up to the top brings the bar down; its Home is
    // the menu, which has the keyboard.
    h.move_to(edge, Point::new(900.0, 1.0));
    assert!(h.program().bar_until.is_some(), "the bar");
    let hud = over(&mut h);
    shot_of(&mut h, hud, "11-page-bar");
    h.click(hud, Point::new(200.0, 76.0));
    assert!(page_menu(&h), "the bar's Home");
    assert!(h.program().hud_menu, "the menu has the keys");
    let hud = over(&mut h);
    h.named(hud, NamedKey::Escape, Modifiers::NONE);
    assert!(h.program().modal.is_none(), "Escape in the menu over the page");
    assert!(!h.program().hud_menu, "and the page has the keys again");
    // Down from the bar to the page, the bar goes.
    h.move_to(edge, Point::new(900.0, 1.0));
    let hud = over(&mut h);
    h.move_to(hud, Point::new(900.0, 600.0));
    assert!(h.program().bar_until.is_none(), "the pointer back on the page");

    // Home on the keyboard over the page, which the compositor keeps for
    // Chanoma: the menu; Down and Return go home.
    h.send(Msg::Browser(h.program().page_serial, aizome_chanoma::browser::Event::Home));
    assert!(page_menu(&h), "Home on the keyboard");
    let hud = over(&mut h);
    shot_of(&mut h, hud, "12-page-menu");
    h.named(hud, NamedKey::ArrowDown, Modifiers::NONE);
    h.named(hud, NamedKey::Enter, Modifiers::NONE);
    assert_eq!(h.program().screen, Screen::Home);
    let a = h.program();
    assert!(a.page.is_none() && a.edge.is_none() && a.hud.is_none(), "the page and what was over it, gone");

    // A late event from the previous browser leaves the new page open.
    // Losing the current window also stops and reaps its process.
    let old = h.program().page_serial;
    input(&mut h, Input::Ok);
    let pid = h.program().page.as_ref().unwrap().browser.pid;
    h.send(Msg::Browser(old, aizome_chanoma::browser::Event::Gone));
    assert_eq!(h.program().page.as_ref().unwrap().browser.pid, pid);
    h.send(Msg::Browser(h.program().page_serial, aizome_chanoma::browser::Event::Gone));
    assert_eq!(h.program().screen, Screen::Home);
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let end = Instant::now() + Duration::from_secs(10);
    while proc.exists() {
        assert!(Instant::now() < end, "the browser child was left running");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Again from Keep playing, in a browser that can't be kept to the
    // service: it's ended, and the screen says why.
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::Watching);
    h.send(Msg::Browser(h.program().page_serial, aizome_chanoma::browser::Event::Unkept));
    assert!(h.program().page.is_none());
    assert!(matches!(&h.program().screen, Screen::Problem(t, _) if t == "PBS KIDS Video didn't open"));
}

#[test]
fn a_service_that_protects_its_shows_needs_google_chrome() {
    // Stand-ins named as the browsers are, that stay till they're stopped.
    let dir = std::env::temp_dir().join(format!("chanoma-test-browsers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let stand_in = |name: &str| {
        let p = dir.join(name);
        std::fs::write(&p, "#!/bin/sh\nexec sleep 60\n").unwrap();
        std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        p.display().to_string()
    };
    let (chromium, chrome) = (stand_in("chromium"), stand_in("google-chrome-stable"));
    let (dirs, cores) = household("drm", |s| {
        s.services = vec!["netflix".into(), "pbs-kids".into()];
        s.browser = Some(chromium.clone());
    });
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    let go_home = |h: &mut Harness<Chanoma>| {
        press(h, Button::Guide);
        input(h, Input::Dir(Dir::Down));
        input(h, Input::Ok);
        assert_eq!(h.program().screen, Screen::Home);
    };

    // In Chromium, Netflix says what it needs rather than open.
    choose(&mut h, "Netflix");
    assert!(
        matches!(&h.program().screen, Screen::Problem(t, _) if t == "Netflix needs Google Chrome"),
        "{:?}",
        h.program().screen
    );
    assert!(h.program().page.is_none(), "nothing opened");
    shot(&mut h, "13-needs-chrome");
    input(&mut h, Input::Ok);
    // PBS KIDS doesn't protect its shows: Chromium opens it.
    choose(&mut h, "PBS KIDS");
    assert_eq!(h.program().screen, Screen::Watching);
    go_home(&mut h);
    // In Google Chrome, Netflix opens.
    h.program_mut().settings.browser = Some(chrome);
    choose(&mut h, "Netflix");
    assert_eq!(h.program().screen, Screen::Watching);
    go_home(&mut h);
}

#[test]
fn every_system_tab_stays_in_sight_and_all_games_comes_first() {
    // A game for each system Chanoma plays, each with its core: more tabs
    // than fit across the screen.
    let (dirs, cores) = household("tabs", |s| {
        for sys in SYSTEMS {
            let file = format!("{} Quest (USA).{}", sys.short, sys.extensions[0]);
            s.games_allowed.insert(format!("{}/{}/{file}", sys.id, sys.folders[0]));
        }
    });
    let games = cores.parent().unwrap().join("Games");
    for sys in SYSTEMS {
        std::fs::create_dir_all(games.join(sys.folders[0])).unwrap();
        let file = format!("{} Quest (USA).{}", sys.short, sys.extensions[0]);
        std::fs::write(games.join(sys.folders[0]).join(file), b"CHANOMA").unwrap();
        std::fs::write(cores.join(format!("{}_libretro.so", sys.cores[0])), b"").unwrap();
    }
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));

    // On Home, the way to all of them leads the games' shelf.
    let home = h.program().home_view();
    let shelf = home.shelves.iter().find(|s| s.title == "Games").expect("the games' shelf");
    assert_eq!(shelf.tiles[0].label, "All games");
    choose(&mut h, "All games");
    assert_eq!(h.program().screen, Screen::Games);

    // Along every tab with RB: the chosen one whole on the screen, and
    // named beside the title.
    let theme = Theme::night();
    let n = h.program().games_view().tabs.len();
    assert!(n > 12, "more systems than fit across: {n}");
    for i in 0..n {
        let g = h.program().games_view();
        assert_eq!(g.tab, i);
        let r = g.tab_rects(&theme)[i];
        assert!(r.x0 >= MARGIN - 0.5 && r.x1 <= W - MARGIN + 0.5, "{} at {r:?}", g.tabs[i]);
        if i > 0 {
            assert!(g.subtitle.starts_with(&g.tabs[i]), "{}", g.subtitle);
        }
        if g.tabs[i] == "PlayStation" {
            shot(&mut h, "14-games-playstation");
        }
        input(&mut h, Input::Next);
    }
    // Round to the first again; LB from there is the last, in sight too.
    assert_eq!(h.program().games_view().tab, 0);
    input(&mut h, Input::Prev);
    assert_eq!(h.program().games_view().tab, n - 1);
    shot(&mut h, "14-games-last-system");
    // A click on a tab chooses it.
    let rects = h.program().games_view().tab_rects(&theme);
    let w = h.window();
    h.click(w, rects[n - 2].center());
    assert_eq!(h.program().games_view().tab, n - 2);
}

#[test]
fn look_again_recovers_a_game_missing_from_an_unchanged_directory_listing() {
    let (dirs, cores) = household("look-again", |_| {});
    let folder = cores.parent().unwrap().join("Games/snes");
    let dir = std::fs::File::open(&folder).unwrap();
    let stamp = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    dir.set_modified(stamp).unwrap();
    let mut h = harness(config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0)));
    assert_eq!(h.program().library.games.len(), 1);

    std::fs::write(folder.join("Recovered.sfc"), b"game").unwrap();
    dir.set_modified(stamp).unwrap();
    into_settings(&mut h);
    to_section(&mut h, aizome_chanoma::app::grownups::FOLDERS);
    to_row(&mut h, "Look again");
    input(&mut h, Input::Ok);
    until(&mut h, |app| app.library.games.iter().any(|game| game.key == "snes/snes/Recovered.sfc"));
}

#[test]
fn checking_a_folder_shows_quietly_on_home_how_far_it_got_then_what_it_found() {
    let (dirs, cores) = household("reading", |_| {});
    let games = cores.parent().unwrap().join("Games");
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    let generation = h.program().scan_generation;
    let activity = |h: &Harness<Chanoma>| h.program().chrome(Vec::new()).activity;
    assert_eq!(activity(&h), None, "nothing going on");
    let look = |folders, files, parts, over| Look { folder: Some(games.clone()), folders, files, parts, over };
    // A look the index answers at once (its only word is that it's over)
    // isn't shown.
    h.send(Msg::Looking(generation, look(3, 40, Some((2, 2)), true)));
    assert_eq!(activity(&h), None);
    // One that goes on: which folder, how far through its own folders, and
    // how many files so far.
    h.send(Msg::Looking(generation, look(212, 4812, Some((12, 31)), false)));
    let a = activity(&h).expect("shown");
    // Every start looks: it says why.
    assert_eq!(a.label, "Checking Games for new games");
    assert_eq!((a.step.as_str(), a.count.as_str()), ("12 of 31 folders", "4,812 files"));
    assert_eq!(a.progress, Some(387));
    shot(&mut h, "15-home-reading");
    // Then the games recognised, then what it found for a while (longer
    // than the toast that may hide it): here, nothing new.
    h.send(Msg::Looking(generation, Look::default()));
    assert_eq!(activity(&h).map(|a| a.label).as_deref(), Some("Recognising the games"));
    let library = h.program().library.clone();
    h.send(Msg::Scanned(generation, library.clone(), true));
    let a = activity(&h).expect("what it found");
    assert_eq!((a.label.as_str(), a.count.as_str(), a.progress), ("Checked Games", "Nothing new", Some(1000)));
    shot(&mut h, "15-home-checked");
    h.advance(aizome_chanoma::app::LOOK_SAID);
    assert_eq!(activity(&h), None);
    // Another look, finding a game more: it says so.
    h.send(Msg::Looking(generation, look(212, 4813, Some((30, 31)), false)));
    let mut more = (*library).clone();
    let mut game = more.games[0].clone();
    game.key.push_str(" II");
    more.games.push(game);
    let latest = Arc::new(more);
    h.send(Msg::Scanned(generation, latest.clone(), true));
    h.send(Msg::Looking(generation - 1, Look::default()));
    h.send(Msg::Scanned(generation - 1, library.clone(), false));
    h.send(Msg::Scanned(generation - 1, library, true));
    assert!(Arc::ptr_eq(&h.program().library, &latest), "a superseded scan cannot restore the old collection");
    assert!(h.program().looking.is_none(), "a superseded scan's progress is ignored too");
    assert_eq!(activity(&h).map(|a| a.count).as_deref(), Some("1 new game"));
}

#[test]
fn incomplete_controller_setup_keeps_the_previous_layout() {
    use aizome_chanoma::app::state::{load_layouts, save_layouts};
    use aizome_chanoma::pad::mapping::{Input as PadInput, Mapping, Output, Source};
    let (dirs, cores) = household("incomplete-pad", |_| {});
    let buttons = [Button::South, Button::East, Button::Up, Button::Down, Button::Left, Button::Right];
    let original = Mapping {
        binds: buttons.into_iter().enumerate().map(|(i, b)| (PadInput::Key(i as u16), Output::Button(b))).collect(),
        source: Source::SetUp,
    };
    let layouts = [(String::new(), original)].into_iter().collect();
    save_layouts(&dirs, &layouts);
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs.clone(), cores, clock));
    into_settings(&mut h);
    to_section(&mut h, 5);
    // Choosing a connected controller opens its dedicated settings sub-page,
    // NOT button remapping directly.
    to_row(&mut h, "Player 1: Xbox Wireless Controller");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::GrownUps);
    assert_eq!(h.program().grownups_page().title, "Controllers › Xbox Wireless Controller");

    // Enter the clearly labeled Remap buttons… entry.
    to_row(&mut h, "Remap buttons…");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::SetUpPad);
    assert!(h.program().setup_message().countdown.is_some(), "countdown ring is shown while waiting");

    // Idle timeout opens the controller-navigable Cancel / Skip modal,
    // defaulting to "Cancel remapping" when nothing has been mapped yet.
    h.program_mut().setup.as_mut().unwrap().since = Instant::now() - Duration::from_secs(7);
    h.send(Msg::Tick);
    assert!(matches!(h.program().modal, Some(Modal::Menu { kind: MenuKind::SetupPause, .. })));
    // The controller being remapped itself can press OK on the modal to cancel.
    press_on(&mut h, 1, Button::South);
    assert_eq!(h.program().screen, Screen::GrownUps);
    assert!(h.program().setup.is_none());
    assert_eq!(h.program().grownups_page().title, "Controllers › Xbox Wireless Controller");
    assert_eq!(h.program().layouts, layouts);

    // Skipping all 19 steps via the idle modal still keeps the previous layout.
    to_row(&mut h, "Remap buttons…");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::SetUpPad);
    for _ in 0..19 {
        h.program_mut().setup.as_mut().unwrap().since = Instant::now() - Duration::from_secs(7);
        h.send(Msg::Tick);
        assert!(matches!(h.program().modal, Some(Modal::Menu { kind: MenuKind::SetupPause, .. })));
        // When binds is empty, 0 = Cancel remapping, 1 = Skip this button.
        h.send(Msg::Pad(PadEvent::Nav { id: 1, slot: 0, dir: Dir::Down, repeat: false }));
        press_on(&mut h, 1, Button::South);
    }
    assert_eq!(h.program().screen, Screen::GrownUps);
    assert_eq!(h.program().layouts, layouts);
    assert_eq!(load_layouts(&dirs), layouts);

    // Disconnecting mid-remap cancels cleanly and keeps the saved layout.
    to_row(&mut h, "Remap buttons…");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::SetUpPad);
    h.send(Msg::Pad(PadEvent::Disconnected { id: 1, slot: 0 }));
    assert_eq!(h.program().screen, Screen::GrownUps);
    assert!(h.program().setup.is_none());
    assert_eq!(load_layouts(&dirs), layouts);
}

/// Settings › Display: the size of things applies at once and is kept in
/// Aizome's settings. A new resolution asks to be kept, and unanswered (a
/// television gone dark), or answered with Back, goes back by itself.
#[test]
fn display_settings_go_back_unless_a_new_resolution_is_kept() {
    use aizome_chanoma::app::grownups::DISPLAY;
    use aizome_chanoma::app::{MenuKind, Modal};
    use aizome_ipc::{Mode, OutputInfo, Request};
    let mode = |width, height, hz: i32, preferred| Mode { width, height, refresh: hz * 1000, preferred };
    let tv = OutputInfo {
        name: "HDMI-A-1".into(),
        make: "GSM".into(),
        model: "LG TV SSCR2".into(),
        enabled: true,
        current_mode: Some(mode(3840, 2160, 60, true)),
        modes: vec![mode(3840, 2160, 60, true), mode(3840, 2160, 120, false), mode(1920, 1080, 60, false)],
        scale: 2.0,
        ..OutputInfo::default()
    };
    let (dirs, cores) = household("display", |_| {});
    let cfg = config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0));
    let file = cfg.display_settings.clone();
    let mut h = harness(cfg);
    h.send(Msg::Displays(Ok(vec![tv])));
    into_settings(&mut h);
    to_section(&mut h, DISPLAY);
    let value = |h: &Harness<Chanoma>, label: &str| {
        let page = h.program().grownups_page();
        let row = page.rows.iter().find(|r| r.label == label).unwrap_or_else(|| panic!("no row {label}"));
        format!("{:?}", row.value)
    };
    let asked = |h: &Harness<Chanoma>| h.program().displays.asked.last().cloned();
    let saved = |file: &std::path::Path| {
        aizome_config::Settings::load_from(file).unwrap().outputs.first().map(|e| (e.mode.clone(), e.scale))
    };
    let keeping =
        |h: &Harness<Chanoma>| matches!(h.program().modal, Some(Modal::Menu { kind: MenuKind::KeepDisplay, .. }));
    assert!(h.program().grownups_page().rows.iter().any(|r| r.heading && r.label == "LG TV SSCR2"));
    assert!(value(&h, "Size of things").contains("2× · as 1920 × 1080"));
    assert!(value(&h, "Resolution").contains("3840 × 2160 · its own"));
    assert!(value(&h, "Refresh rate").contains("60 Hz"));

    // Things larger: at once, and kept.
    to_row(&mut h, "Size of things");
    input(&mut h, Input::Dir(Dir::Right));
    assert!(matches!(asked(&h), Some(Request::OutputConfig { scale: Some(2.5), mode: None, .. })), "{:?}", asked(&h));
    assert!(!keeping(&h));
    assert_eq!(saved(&file), Some((Some("3840x2160@60".into()), Some(2.5))));
    input(&mut h, Input::Dir(Dir::Left));
    assert_eq!(saved(&file), Some((Some("3840x2160@60".into()), Some(2.0))));

    // A smaller resolution, things as big: asked to be kept, and unanswered, back.
    to_row(&mut h, "Resolution");
    input(&mut h, Input::Dir(Dir::Left));
    assert!(
        matches!(asked(&h), Some(Request::OutputConfig { mode: Some(m), scale: Some(1.0), .. }) if m == "1920x1080@60"),
        "{:?}",
        asked(&h)
    );
    assert!(keeping(&h));
    assert!(value(&h, "Resolution").contains("1920 × 1080"));
    input(&mut h, Input::Dir(Dir::Right));
    assert!(keeping(&h), "the question stays");
    h.program_mut().displays.keep.as_mut().unwrap().since -= Duration::from_secs(16);
    h.send(Msg::Tick);
    assert!(!keeping(&h));
    assert!(
        matches!(asked(&h), Some(Request::OutputConfig { mode: Some(m), scale: Some(2.0), .. }) if m == "3840x2160@60")
    );
    assert!(value(&h, "Resolution").contains("3840 × 2160"));
    assert_eq!(saved(&file), Some((Some("3840x2160@60".into()), Some(2.0))), "never kept: the settings say as before");

    // Back is going back too.
    input(&mut h, Input::Dir(Dir::Left));
    assert!(keeping(&h));
    input(&mut h, Input::Back);
    assert!(!keeping(&h));
    assert!(value(&h, "Resolution").contains("3840 × 2160"));

    // Kept: in the settings.
    to_row(&mut h, "Refresh rate");
    input(&mut h, Input::Dir(Dir::Right));
    assert!(keeping(&h));
    assert_eq!(h.program().modal_focus, 0, "going back comes first");
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    assert!(!keeping(&h));
    assert!(h.program().displays.keep.is_none());
    assert!(value(&h, "Refresh rate").contains("120 Hz"));
    assert_eq!(saved(&file), Some((Some("3840x2160@120".into()), Some(2.0))));
}

/// If rolling back a display change fails because the previous mode is
/// transiently missing, Chanoma keeps the recovery record and restores it
/// once the mode returns.
#[test]
fn a_failed_display_restore_keeps_trying_until_the_previous_mode_returns() {
    use aizome_chanoma::app::grownups::DISPLAY;
    use aizome_ipc::{Mode, OutputInfo};
    let mode = |width, height, hz: i32, preferred| Mode { width, height, refresh: hz * 1000, preferred };
    let full_modes = vec![mode(3840, 2160, 60, true), mode(1920, 1080, 60, false)];
    let tv = OutputInfo {
        name: "HDMI-A-1".into(),
        make: "GSM".into(),
        model: "LG TV SSCR2".into(),
        enabled: true,
        current_mode: Some(mode(3840, 2160, 60, true)),
        modes: full_modes.clone(),
        scale: 2.0,
        ..OutputInfo::default()
    };
    let (dirs, cores) = household("display-restore-retry", |_| {});
    let mut h = harness(config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0)));
    h.send(Msg::Displays(Ok(vec![tv])));
    into_settings(&mut h);
    to_section(&mut h, DISPLAY);
    to_row(&mut h, "Resolution");
    // Switch from 2160p to 1080p.
    input(&mut h, Input::Dir(Dir::Left));
    assert!(h.program().displays.keep.is_some());
    // Temporarily remove 2160p from advertised modes and press Back.
    if let Some(Ok(list)) = &mut h.program_mut().displays.listed {
        list[0].modes.retain(|m| m.height != 2160);
    }
    let asks_before = h.program().displays.asked.len();
    input(&mut h, Input::Back);
    assert_eq!(h.program().displays.asked.len(), asks_before + 1);
    assert!(
        h.program().displays.keep.as_ref().is_some_and(|k| k.restoring),
        "failed restore must keep its recovery record"
    );
    // Restore 2160p to the advertised modes and advance ticks: rollback succeeds.
    if let Some(Ok(list)) = &mut h.program_mut().displays.listed {
        list[0].modes = full_modes;
    }
    h.send(Msg::Tick);
    assert!(h.program().displays.keep.is_none(), "recovery record clears once restored");
    let current = h.program().display("HDMI-A-1").and_then(|o| o.current_mode.as_ref()).unwrap();
    assert_eq!((current.width, current.height), (3840, 2160));
    assert!((h.program().display("HDMI-A-1").unwrap().scale - 2.0).abs() < 1e-3);
}

/// A new resolution the compositor made, its list of displays lost after:
/// the display still goes back as it was.
#[test]
fn a_display_change_whose_answer_is_lost_still_goes_back() {
    use aizome_chanoma::app::grownups::DISPLAY;
    use aizome_ipc::{Mode, OutputInfo, Request, Response};
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    // A compositor of the test's own, at a socket of the test's own.
    let ours = |p: &std::ffi::OsStr| p.to_string_lossy().contains("chanoma-ipc-");
    if !std::env::var_os("AIZOME_SOCKET").is_some_and(|p| ours(&p)) {
        let socket = std::env::temp_dir().join(format!("chanoma-ipc-{}.sock", std::process::id()));
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_display_change_whose_answer_is_lost_still_goes_back"])
            .env("AIZOME_SOCKET", &socket)
            .status()
            .unwrap();
        let _ = std::fs::remove_file(&socket);
        assert!(status.success());
        return;
    }
    let socket = PathBuf::from(std::env::var_os("AIZOME_SOCKET").unwrap());
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).unwrap();
    let mode = |width, height, hz: i32, preferred| Mode { width, height, refresh: hz * 1000, preferred };
    let tv = OutputInfo {
        name: "HDMI-A-1".into(),
        make: "GSM".into(),
        model: "LG TV SSCR2".into(),
        enabled: true,
        current_mode: Some(mode(3840, 2160, 60, true)),
        modes: vec![mode(3840, 2160, 60, true), mode(3840, 2160, 120, false), mode(1920, 1080, 60, false)],
        scale: 2.0,
        ..OutputInfo::default()
    };
    // The display as the compositor has it, the changes it was asked for
    // (a mode and a scale each), and whether it has lost a list yet (the
    // first after a change).
    type Asked = (Option<String>, Option<f64>);
    let shown = Arc::new(Mutex::new(tv));
    let changes: Arc<Mutex<Vec<Asked>>> = Arc::default();
    let lost = Arc::new(AtomicBool::new(false));
    {
        let (shown, changes, lost) = (shown.clone(), changes.clone(), lost.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let (shown, changes, lost) = (shown.clone(), changes.clone(), lost.clone());
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    let mut changed = false;
                    for line in BufReader::new(stream).lines() {
                        let Ok(line) = line else { return };
                        let answer = match serde_json::from_str::<Request>(&line) {
                            Ok(Request::Outputs) if changed && !lost.swap(true, Ordering::SeqCst) => return,
                            Ok(Request::Outputs) => Response::Outputs { outputs: vec![shown.lock().unwrap().clone()] },
                            Ok(Request::OutputConfig { mode: m, scale, .. }) => {
                                let mut o = shown.lock().unwrap();
                                if let Some(m) = &m {
                                    let (w, h, r) = aizome_config::parse_mode(m).unwrap();
                                    let found = o.modes.iter().find(|x| {
                                        (x.width, x.height) == (w, h) && r.is_none_or(|r| (x.refresh - r).abs() < 10)
                                    });
                                    o.current_mode = found.cloned();
                                }
                                if let Some(s) = scale {
                                    o.scale = s;
                                }
                                changes.lock().unwrap().push((m, scale));
                                changed = true;
                                Response::Ok
                            }
                            _ => Response::Ok,
                        };
                        let text = serde_json::to_string(&answer).unwrap() + "\n";
                        if out.write_all(text.as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
    }
    let (dirs, cores) = household("display-lost", |_| {});
    let mut cfg = config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0));
    cfg.compositor = true;
    let mut h = harness(cfg);
    into_settings(&mut h);
    until(&mut h, |a| a.display("HDMI-A-1").is_some());
    to_section(&mut h, DISPLAY);
    to_row(&mut h, "Resolution");
    input(&mut h, Input::Dir(Dir::Left));
    until(&mut h, |a| !a.displays.busy);
    assert_eq!(changes.lock().unwrap().first(), Some(&(Some("1920x1080@60".into()), Some(1.0))));
    assert!(lost.load(Ordering::SeqCst), "the list after the change was lost");
    // Unanswered as long as a change is kept for, if it hasn't gone back already.
    if let Some(k) = h.program_mut().displays.keep.as_mut() {
        k.since -= Duration::from_secs(16);
    }
    h.send(Msg::Tick);
    let back = |c: &[Asked]| c.last() == Some(&(Some("3840x2160@60".into()), Some(2.0)));
    let end = Instant::now() + Duration::from_secs(10);
    while !back(&changes.lock().unwrap()) && Instant::now() < end {
        h.settle(Duration::from_millis(20), |_| false);
    }
    let changes = changes.lock().unwrap().clone();
    eprintln!("asked of the compositor: {changes:?}; keep {:?}", h.program().displays.keep);
    assert!(back(&changes), "gone back to 3840 × 2160 at 2×: {changes:?}");
    until(&mut h, |a| !a.displays.busy);
    assert_eq!(h.program().display("HDMI-A-1").and_then(|o| o.current_mode.clone()), Some(mode(3840, 2160, 60, true)));
    assert!(h.program().displays.keep.is_none());
}

/// Holding Home is how a controller switches off: Chanoma stays where it
/// was. Home pressed and let go goes home.
#[test]
fn home_held_to_switch_a_controller_off_leaves_chanoma_where_it_was() {
    let (dirs, cores) = household("home-held", |_| {});
    let mut h = harness(config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0)));
    into_settings(&mut h);
    let home = |h: &mut Harness<Chanoma>, pressed| {
        h.send(Msg::Pad(PadEvent::Button { id: 1, slot: 0, button: Button::Guide, pressed }));
    };
    // Held, and it switches off: never let go.
    home(&mut h, true);
    assert_eq!(h.program().screen, Screen::GrownUps, "Home acts as it's let go");
    h.send(Msg::Pad(PadEvent::Disconnected { id: 1, slot: 0 }));
    assert_eq!(h.program().screen, Screen::GrownUps);
    assert!(h.program().home_down.is_none());
    // Held as long as switching off takes, and let go.
    home(&mut h, true);
    h.program_mut().home_down.as_mut().unwrap().1 -= Duration::from_secs(3);
    home(&mut h, false);
    assert_eq!(h.program().screen, Screen::GrownUps, "a long hold isn't Home");
    // Let go without a press seen (pressed to wake the screen, say).
    home(&mut h, false);
    assert_eq!(h.program().screen, Screen::GrownUps);
    // Pressed and let go: home.
    press(&mut h, Button::Guide);
    assert_eq!(h.program().screen, Screen::Home);
}

#[test]
fn controller_submenu_overrides_button_labels_and_keeps_confirm_consistent() {
    let (dirs, cores) = household("pad-labels", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    let sn30 = PadInfo {
        id: 2,
        slot: 1,
        name: "8Bitdo SN30 Pro".into(),
        family: Family::Nintendo,
        bluetooth: true,
        guid: "050000005e040000e002000003090000".into(),
        uniq: "e4:17:d8:99:a6:15".into(),
        battery: Some((52, false)),
        source: aizome_chanoma::pad::mapping::Source::Database,
        rumble: true,
        buttons: aizome_chanoma::pad::Button::all_bits(),
    };
    h.send(Msg::Pad(PadEvent::Connected(sn30)));
    // Out of the box ("As printed"), the SN30 Pro confirms on East (A) and cancels on South (B).
    assert_eq!(h.program().family, Family::Nintendo);
    assert_eq!(h.program().ok_button(h.program().family), Button::East);
    assert_eq!(h.program().back_button(h.program().family), Button::South);

    into_settings(&mut h);
    to_section(&mut h, 5);
    to_row(&mut h, "Player 2: 8Bitdo SN30 Pro");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::GrownUps);
    assert_eq!(h.program().grownups_page().title, "Controllers › 8Bitdo SN30 Pro");
    to_row(&mut h, "Button labels");
    // Use the SN30 Pro itself (id 2) to cycle Auto -> Nintendo -> Xbox; confirm & glyphs follow immediately.
    h.send(Msg::Pad(PadEvent::Nav { id: 2, slot: 1, dir: Dir::Right, repeat: false }));
    assert_eq!(h.program().family, Family::Nintendo);
    h.send(Msg::Pad(PadEvent::Nav { id: 2, slot: 1, dir: Dir::Right, repeat: false }));
    assert_eq!(h.program().family, Family::Xbox);
    assert_eq!(h.program().ok_button(h.program().family), Button::South);
    // Back to Auto (Nintendo) via Left twice.
    h.send(Msg::Pad(PadEvent::Nav { id: 2, slot: 1, dir: Dir::Left, repeat: false }));
    h.send(Msg::Pad(PadEvent::Nav { id: 2, slot: 1, dir: Dir::Left, repeat: false }));
    assert_eq!(h.program().family, Family::Nintendo);
    assert_eq!(h.program().ok_button(h.program().family), Button::East);
}

#[test]
fn idle_relock_ends_controller_pairing_and_discards_its_replies() {
    // Run the real pairing screen without access to the workstation's Bluetooth.
    const NO_BUS: &str = "unix:path=/dev/null";
    if std::env::var("DBUS_SYSTEM_BUS_ADDRESS").as_deref() != Ok(NO_BUS) {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "idle_relock_ends_controller_pairing_and_discards_its_replies"])
            .env("DBUS_SYSTEM_BUS_ADDRESS", NO_BUS)
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let (dirs, cores) = household("pairing-relock", |_| {});
    let mut h = harness(config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0)));
    let open = |h: &mut Harness<Chanoma>| {
        into_settings(h);
        to_section(h, 5);
        to_row(h, "Pair a controller…");
        input(h, Input::Ok);
        assert_eq!(h.program().screen, Screen::Pairing);
    };
    let device = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF";
    let pair_op = aizome_chanoma::app::grownups::PairOp::Pair;
    let done = |session| Msg::BluetoothDone {
        session,
        device: device.into(),
        name: "Controller".into(),
        op: pair_op,
        result: Ok(()),
    };
    open(&mut h);
    h.program_mut().pairing.as_mut().unwrap().busy = Some((device.into(), pair_op));
    h.program_mut().grownup = Some(Instant::now() - Duration::from_secs(16 * 60));
    h.send(Msg::Tick);
    assert_eq!(h.program().screen, Screen::Home);
    assert!(h.program().pairing.is_none(), "the old pairing screen and its requests are closed");
    h.send(Msg::Bluetooth(1));
    h.send(done(1));
    assert!(h.program().pairing.is_none());

    // A late reply for the same device cannot finish a later session's request.
    open(&mut h);
    h.program_mut().pairing.as_mut().unwrap().busy = Some((device.into(), pair_op));
    h.send(done(1));
    assert_eq!(h.program().pairing.as_ref().unwrap().busy, Some((device.into(), pair_op)));
    h.send(done(2));
    assert!(h.program().pairing.as_ref().unwrap().busy.is_none());
}

/// A BlueZ of the test's own, on a bus of the test's own: one adapter that
/// is off, and switches on only when the test says so, as one behind a
/// radio switch or a slow one does. It refuses to look while it is off, as
/// BlueZ does.
mod bluez {
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Waker};

    pub const ADAPTER: &str = "/org/bluez/hci0";

    /// A dbus-daemon of the test's own.
    pub struct TestBus {
        child: Child,
        pub address: String,
        dir: std::path::PathBuf,
    }

    impl TestBus {
        pub fn start(tag: &str) -> Option<TestBus> {
            let dir = std::env::temp_dir().join(format!("chanoma-bus-{}-{tag}", std::process::id()));
            std::fs::create_dir_all(&dir).ok()?;
            let config = dir.join("bus.conf");
            std::fs::write(
                &config,
                format!(
                    r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy>
</busconfig>"#,
                    dir.display()
                ),
            )
            .ok()?;
            let mut child = match Command::new("dbus-daemon")
                .arg(format!("--config-file={}", config.display()))
                .args(["--print-address", "--nofork"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("skipping: no dbus-daemon ({e})");
                    return None;
                }
            };
            let mut line = String::new();
            BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
            Some(TestBus { child, address: line.trim().to_owned(), dir })
        }
    }

    impl Drop for TestBus {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Give only this test a private system bus. The parent keeps it alive.
    pub fn private_bus(tag: &str) -> Option<String> {
        const MARK: &str = "CHANOMA_TEST_BLUEZ_CASE";
        if std::env::var(MARK).as_deref() == Ok(tag) {
            return Some(std::env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap());
        }
        let bus = TestBus::start(tag)?;
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap(), "--nocapture"])
            .env("DBUS_SYSTEM_BUS_ADDRESS", &bus.address)
            .env(MARK, tag)
            .status()
            .unwrap();
        assert!(status.success());
        None
    }

    /// Hold a single reply until the test releases it. Other D-Bus requests
    /// can still arrive, as they do while BlueZ waits for the radio.
    #[derive(Default)]
    pub enum Reply {
        #[default]
        Ready,
        Hold,
        Waiting(Waker),
    }

    impl Reply {
        fn poll(&mut self, cx: &Context<'_>) -> Poll<()> {
            if matches!(self, Self::Ready) {
                return Poll::Ready(());
            }
            *self = Self::Waiting(cx.waker().clone());
            Poll::Pending
        }

        pub fn waiting(&self) -> bool {
            matches!(self, Self::Waiting(_))
        }

        pub fn release(&mut self) {
            let Self::Waiting(waker) = std::mem::take(self) else { panic!("no reply pending") };
            waker.wake();
        }
    }

    /// What the adapter and agent manager were asked.
    #[derive(Default)]
    pub struct Asked {
        pub switch_on: bool,
        /// Searches refused because it was off.
        pub refused: u32,
        pub looking: bool,
        pub delay_discovering_signal: bool,
        pub stop_count: u32,
        pub stops: Reply,
        pub overlapping_starts: u32,
        pub removed: Vec<String>,
        pub agent: Option<(String, zbus::zvariant::OwnedObjectPath, String)>,
        pub registration: Reply,
        pub refuse_registration: bool,
        pub registrations: u32,
        pub default_agent: bool,
        pub trusted_before_pair: bool,
        pub paused_before_pair: bool,
        pub fail_connect: bool,
        pub confirmed_via_agent: bool,
        pub services: Reply,
        pub connects: Vec<String>,
    }

    pub struct AgentManager {
        pub asked: Arc<Mutex<Asked>>,
    }

    #[zbus::interface(name = "org.bluez.AgentManager1")]
    impl AgentManager {
        async fn register_agent(
            &self,
            agent: zbus::zvariant::OwnedObjectPath,
            capability: String,
            #[zbus(header)] header: zbus::message::Header<'_>,
        ) -> Result<(), Error> {
            std::future::poll_fn(|cx| self.asked.lock().unwrap().registration.poll(cx)).await;
            let mut asked = self.asked.lock().unwrap();
            asked.registrations += 1;
            if asked.refuse_registration {
                return Err(Error::NotReady("Agent manager not ready".into()));
            }
            let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
            asked.agent = Some((sender, agent, capability));
            Ok(())
        }
        fn request_default_agent(&self, _agent: zbus::zvariant::OwnedObjectPath) {
            self.asked.lock().unwrap().default_agent = true;
        }
        fn unregister_agent(&self, _agent: zbus::zvariant::OwnedObjectPath) {
            self.asked.lock().unwrap().agent = None;
        }
    }

    pub struct Adapter {
        pub powered: bool,
        pub pairable: bool,
        pub asked: Arc<Mutex<Asked>>,
    }

    #[derive(Debug, zbus::DBusError)]
    #[zbus(prefix = "org.bluez.Error")]
    pub enum Error {
        NotReady(String),
        InProgress(String),
        AuthenticationRejected(String),
    }

    #[zbus::interface(name = "org.bluez.Adapter1")]
    impl Adapter {
        #[zbus(property)]
        fn address(&self) -> String {
            "00:00:00:00:00:01".into()
        }
        #[zbus(property)]
        pub fn powered(&self) -> bool {
            self.powered
        }
        /// Asked to switch on, it is still off until the test switches it.
        #[zbus(property)]
        fn set_powered(&mut self, on: bool) {
            self.asked.lock().unwrap().switch_on |= on;
        }
        #[zbus(property)]
        fn pairable(&self) -> bool {
            self.pairable
        }
        #[zbus(property)]
        fn set_pairable(&mut self, on: bool) {
            self.pairable = on;
        }
        #[zbus(property)]
        fn power_state(&self) -> String {
            if self.powered { "on" } else { "off" }.into()
        }
        #[zbus(property)]
        fn discovering(&self) -> bool {
            self.asked.lock().unwrap().looking
        }
        async fn start_discovery(
            &self,
            #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
        ) -> Result<(), Error> {
            {
                let mut asked = self.asked.lock().unwrap();
                if !self.powered {
                    asked.refused += 1;
                    return Err(Error::NotReady("Resource Not Ready".into()));
                }
                if asked.looking {
                    asked.overlapping_starts += 1;
                    return Err(Error::InProgress("Already discovering".into()));
                }
                asked.looking = true;
                if asked.delay_discovering_signal {
                    return Ok(());
                }
            }
            let _ = self.discovering_changed(&emitter).await;
            Ok(())
        }
        async fn stop_discovery(&self, #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>) {
            std::future::poll_fn(|cx| self.asked.lock().unwrap().stops.poll(cx)).await;
            {
                let mut asked = self.asked.lock().unwrap();
                asked.looking = false;
                asked.stop_count += 1;
            }
            let _ = self.discovering_changed(&emitter).await;
        }
        async fn remove_device(
            &self,
            device: zbus::zvariant::OwnedObjectPath,
            #[zbus(object_server)] server: &zbus::object_server::ObjectServer,
        ) {
            self.asked.lock().unwrap().removed.push(device.to_string());
            let _ = server.remove::<Device, _>(device.as_str()).await;
        }
    }

    pub struct Device {
        pub address: String,
        pub name: String,
        pub icon: String,
        pub class: u32,
        pub paired: AtomicBool,
        pub trusted: bool,
        pub connected: bool,
        pub asked: Arc<Mutex<Asked>>,
    }

    #[zbus::interface(name = "org.bluez.Device1")]
    impl Device {
        #[zbus(property)]
        fn address(&self) -> String {
            self.address.clone()
        }
        #[zbus(property)]
        fn name(&self) -> String {
            self.name.clone()
        }
        #[zbus(property)]
        fn alias(&self) -> String {
            self.name.clone()
        }
        #[zbus(property)]
        fn icon(&self) -> String {
            self.icon.clone()
        }
        #[zbus(property)]
        fn class(&self) -> u32 {
            self.class
        }
        #[zbus(property)]
        fn adapter(&self) -> zbus::zvariant::OwnedObjectPath {
            zbus::zvariant::OwnedObjectPath::try_from(ADAPTER).unwrap()
        }
        #[zbus(property)]
        fn paired(&self) -> bool {
            self.paired.load(Ordering::SeqCst)
        }
        #[zbus(property)]
        fn trusted(&self) -> bool {
            self.trusted
        }
        #[zbus(property)]
        fn set_trusted(&mut self, on: bool) {
            self.trusted = on;
        }
        #[zbus(property)]
        fn connected(&self) -> bool {
            self.connected
        }
        #[zbus(property)]
        async fn services_resolved(&self) -> bool {
            if self.paired() {
                std::future::poll_fn(|cx| self.asked.lock().unwrap().services.poll(cx)).await;
            }
            true
        }
        // The agent asks for the device's Alias during Pair, so keep the
        // device readable for the duration of the call.
        async fn pair(
            &self,
            #[zbus(connection)] conn: &zbus::Connection,
            #[zbus(header)] header: zbus::message::Header<'_>,
            #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
        ) -> Result<(), Error> {
            let agent = {
                let mut asked = self.asked.lock().unwrap();
                asked.trusted_before_pair = self.trusted;
                asked.paused_before_pair = !asked.looking;
                asked.agent.clone()
            };
            let Some((sender, path, _)) = agent else {
                return Err(Error::AuthenticationRejected("no agent".into()));
            };
            let me = header.path().map(|p| p.to_owned()).unwrap();
            let reply = conn
                .call_method(
                    Some(sender.as_str()),
                    path.as_str(),
                    Some("org.bluez.Agent1"),
                    "RequestConfirmation",
                    &(me, 123456u32),
                )
                .await;
            if reply.is_err() {
                return Err(Error::AuthenticationRejected("rejected".into()));
            }
            self.asked.lock().unwrap().confirmed_via_agent = true;
            self.paired.store(true, Ordering::SeqCst);
            let _ = self.paired_changed(&emitter).await;
            Ok(())
        }
        async fn connect(
            &mut self,
            #[zbus(header)] header: zbus::message::Header<'_>,
            #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
        ) -> Result<(), Error> {
            if self.asked.lock().unwrap().fail_connect {
                return Err(Error::AuthenticationRejected("could not connect".into()));
            }
            if let Some(p) = header.path() {
                self.asked.lock().unwrap().connects.push(p.to_string());
            }
            self.connected = true;
            let _ = self.connected_changed(&emitter).await;
            Ok(())
        }
        async fn disconnect(&mut self, #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>) {
            self.connected = false;
            let _ = self.connected_changed(&emitter).await;
        }
    }

    pub struct Battery {
        pub percentage: u8,
    }

    #[zbus::interface(name = "org.bluez.Battery1")]
    impl Battery {
        #[zbus(property)]
        fn percentage(&self) -> u8 {
            self.percentage
        }
    }

    /// Serve it on the bus at `address`.
    pub fn serve(address: &str) -> (zbus::blocking::Connection, Arc<Mutex<Asked>>) {
        serve_with(address, false, Vec::new())
    }

    pub fn serve_with(
        address: &str,
        powered: bool,
        devices: Vec<(&str, &str, &str, &str, u32, bool)>,
    ) -> (zbus::blocking::Connection, Arc<Mutex<Asked>>) {
        let asked = Arc::new(Mutex::new(Asked::default()));
        let mut builder = zbus::blocking::connection::Builder::address(address)
            .unwrap()
            .name("org.bluez")
            .unwrap()
            .serve_at("/", zbus::fdo::ObjectManager)
            .unwrap()
            .serve_at("/org/bluez", AgentManager { asked: asked.clone() })
            .unwrap()
            .serve_at(ADAPTER, Adapter { powered, pairable: true, asked: asked.clone() })
            .unwrap();
        for (path, addr, name, icon, class, paired) in devices {
            builder = builder
                .serve_at(
                    path,
                    Device {
                        address: addr.into(),
                        name: name.into(),
                        icon: icon.into(),
                        class,
                        paired: paired.into(),
                        trusted: paired,
                        connected: false,
                        asked: asked.clone(),
                    },
                )
                .unwrap();
        }
        (builder.build().unwrap(), asked)
    }

    /// The adapter is on now, and says so.
    pub fn switch_on(conn: &zbus::blocking::Connection) {
        let iface = conn.object_server().interface::<_, Adapter>(ADAPTER).unwrap();
        let mut adapter = iface.get_mut();
        adapter.powered = true;
        zbus::block_on(adapter.powered_changed(iface.signal_emitter())).unwrap();
    }

    /// Simulate an inbound ACL connection from a paired controller (setting
    /// `Connected = true` on BlueZ without an evdev device yet).
    pub fn set_connected(conn: &zbus::blocking::Connection, path: &str, connected: bool) {
        let iface = conn.object_server().interface::<_, Device>(path).unwrap();
        let mut dev = iface.get_mut();
        dev.connected = connected;
        zbus::block_on(dev.connected_changed(iface.signal_emitter())).unwrap();
    }

    /// Expose or update a GATT `org.bluez.Battery1` percentage on a device.
    pub fn set_battery(conn: &zbus::blocking::Connection, path: &str, percentage: u8) {
        if let Ok(iface) = conn.object_server().interface::<_, Battery>(path) {
            let mut b = iface.get_mut();
            b.percentage = percentage;
            zbus::block_on(b.percentage_changed(iface.signal_emitter())).unwrap();
        } else {
            conn.object_server().at(path, Battery { percentage }).unwrap();
        }
    }

    /// Announce a live RSSI for a device via BlueZ's `PropertiesChanged` signal,
    /// as BlueZ leaves cached on paired devices during discovery.
    pub fn announce_rssi(conn: &zbus::blocking::Connection, path: &str, rssi: i16) {
        let mut changed: std::collections::HashMap<&str, zbus::zvariant::Value<'_>> = std::collections::HashMap::new();
        changed.insert("RSSI", zbus::zvariant::Value::I16(rssi));
        let invalidated: Vec<&str> = Vec::new();
        conn.emit_signal(
            None::<&str>,
            path,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &("org.bluez.Device1", changed, invalidated),
        )
        .unwrap();
    }
}

fn open_pairing() -> Harness<Chanoma> {
    let (dirs, cores) = household("pairing", |_| {});
    let mut h = harness(config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0)));
    into_settings(&mut h);
    to_section(&mut h, 5);
    to_row(&mut h, "Pair a controller…");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::Pairing);
    h
}

fn pairing_shows(a: &Chanoma, label: &str) -> bool {
    a.pairing_page().rows.iter().any(|r| r.label == label)
}

fn to_pairing_row(h: &mut Harness<Chanoma>, label: &str) {
    let rows = h.program().pairing_page().rows;
    let target = rows.iter().position(|r| r.label == label).unwrap_or_else(|| panic!("missing {label}"));
    for _ in 0..=rows.len() {
        let focused = h.program().focus.row;
        if focused == target {
            return;
        }
        input(h, Input::Dir(if focused < target { Dir::Down } else { Dir::Up }));
    }
    panic!("D-pad couldn't reach {label}");
}

const SN30: &str = "/org/bluez/hci0/dev_E4_17_D8_01_02_03";
const XBOX: &str = "/org/bluez/hci0/dev_C8_3F_26_AA_BB_CC";

fn nearby_pads(address: &str) -> (zbus::blocking::Connection, Arc<Mutex<bluez::Asked>>) {
    bluez::serve_with(
        address,
        true,
        vec![
            (SN30, "E4:17:D8:01:02:03", "8BitDo SN30 Pro", "", 0x002540, false),
            (XBOX, "C8:3F:26:AA:BB:CC", "Xbox Wireless Controller", "input-gaming", 0x002508, false),
        ],
    )
}

#[test]
fn pairing_shows_gamepads_with_a_bluez_mouse_icon() {
    let Some(address) = bluez::private_bus("icon") else { return };
    let (_fake, _) = bluez::serve_with(
        &address,
        true,
        vec![(XBOX, "C8:3F:26:AA:BB:CC", "Wireless Controller", "input-mouse", 0x002588, false)],
    );
    let mut h = open_pairing();
    until(&mut h, |a| pairing_shows(a, "Look again"));
    assert!(pairing_shows(h.program(), "Wireless Controller"));
}

#[test]
fn pairing_explains_a_failed_connection_after_removing_the_fresh_bond() {
    let Some(address) = bluez::private_bus("notice") else { return };
    let (_fake, asked) = nearby_pads(&address);
    asked.lock().unwrap().fail_connect = true;
    let mut h = open_pairing();
    until(&mut h, |a| pairing_shows(a, "8BitDo SN30 Pro"));
    input(&mut h, Input::Ok);
    until(&mut h, |a| {
        a.pairing.as_ref().is_some_and(|p| p.busy.is_none() && p.bt.snapshot().device(SN30).is_none())
            && pairing_shows(a, "Look again")
    });
    assert!(asked.lock().unwrap().removed.iter().any(|d| d == SN30));
    assert!(!pairing_shows(h.program(), "8BitDo SN30 Pro"));
    let message = toast(&h).expect("removing the row must leave a failure notice");
    assert!(message.contains("Couldn't") && message.contains("8BitDo SN30 Pro"), "{message}");
}

#[test]
fn pairing_keeps_a_profile_error_until_the_controller_is_ready() {
    let Some(address) = bluez::private_bus("profile") else { return };
    let (fake, asked) = nearby_pads(&address);
    // The temporary Bluetooth link is up, but opening HID still fails.
    bluez::set_connected(&fake, SN30, true);
    asked.lock().unwrap().fail_connect = true;
    let mut h = open_pairing();
    until(&mut h, |a| pairing_shows(a, "8BitDo SN30 Pro"));
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.pairing.as_ref().unwrap().busy.is_none() && pairing_shows(a, "Look again"));
    let detail = |a: &Chanoma| a.pairing_page().rows.into_iter().find(|r| r.label == "8BitDo SN30 Pro").unwrap().detail;
    assert!(detail(h.program()).contains("Couldn't connect"));
    let mut info = h.program().controllers[0].clone();
    info.id = 2;
    info.slot = 1;
    info.uniq = "e4:17:d8:01:02:03".into();
    h.send(Msg::Pad(PadEvent::Connected(info)));
    assert!(detail(h.program()).contains("Working as Player 2"));
}

#[test]
fn pairing_keeps_the_selected_device_when_signal_strength_changes() {
    let Some(address) = bluez::private_bus("signal") else { return };
    let (fake, asked) = nearby_pads(&address);
    let mut h = open_pairing();
    until(&mut h, |a| pairing_shows(a, "Xbox Wireless Controller"));
    to_pairing_row(&mut h, "Xbox Wireless Controller");

    // The Xbox moves ahead of the 8BitDo while the user is deciding.
    bluez::announce_rssi(&fake, XBOX, -25);
    until(&mut h, |a| {
        a.pairing_page().rows.iter().find(|r| !r.heading).is_some_and(|r| r.label == "Xbox Wireless Controller")
    });
    assert_eq!(h.program().pairing_page().rows[h.program().focus.row].label, "Xbox Wireless Controller");
    input(&mut h, Input::Ok);
    until(&mut h, |_| !asked.lock().unwrap().connects.is_empty());
    assert_eq!(asked.lock().unwrap().connects, [XBOX]);
}

#[test]
fn pairing_wont_accept_a_replacement_when_the_selected_controller_vanishes() {
    let Some(address) = bluez::private_bus("vanish") else { return };
    let (fake, _) = nearby_pads(&address);
    let mut h = open_pairing();
    until(&mut h, |a| pairing_shows(a, "8BitDo SN30 Pro"));
    to_pairing_row(&mut h, "8BitDo SN30 Pro");
    fake.object_server().remove::<bluez::Device, _>(SN30).unwrap();
    until(&mut h, |a| !pairing_shows(a, "8BitDo SN30 Pro") && pairing_shows(a, "Xbox Wireless Controller"));
    input(&mut h, Input::Ok);
    assert!(h.program().pairing.as_ref().unwrap().busy.is_none(), "the Xbox needs its own selection");
}

#[test]
fn pairing_dpad_can_pass_an_empty_other_devices_section() {
    let Some(address) = bluez::private_bus("dpad") else { return };
    let (_fake, _) = nearby_pads(&address);
    let mut h = open_pairing();
    until(&mut h, |a| pairing_shows(a, "8BitDo SN30 Pro"));
    to_pairing_row(&mut h, "Show other Bluetooth devices");
    input(&mut h, Input::Ok);
    assert!(pairing_shows(h.program(), "None found yet"));
    to_pairing_row(&mut h, "Xbox Wireless Controller");
    to_pairing_row(&mut h, "Look again");
    to_pairing_row(&mut h, "Show other Bluetooth devices");
    input(&mut h, Input::Ok);
    assert!(!pairing_shows(h.program(), "None found yet"));
}

#[test]
fn pairing_waits_for_agent_registration_before_offering_controllers() {
    use aizome_chanoma::app::grownups::Search;
    let Some(address) = bluez::private_bus("wait-agent") else { return };
    let (_fake, asked) = nearby_pads(&address);
    asked.lock().unwrap().registration = bluez::Reply::Hold;
    let mut h = open_pairing();
    until(&mut h, |a| {
        a.pairing.as_ref().unwrap().search == Search::Looking && asked.lock().unwrap().registration.waiting()
    });
    assert!(!pairing_shows(h.program(), "8BitDo SN30 Pro"));
    input(&mut h, Input::Ok);
    assert!(h.program().pairing.as_ref().unwrap().busy.is_none(), "OK cannot pair without an agent");
    asked.lock().unwrap().registration.release();
    until(&mut h, |a| pairing_shows(a, "8BitDo SN30 Pro"));
    input(&mut h, Input::Ok);
    until(&mut h, |_| asked.lock().unwrap().confirmed_via_agent);
    assert_eq!(asked.lock().unwrap().registrations, 1);
}

#[test]
fn pairing_pauses_a_scan_even_before_its_discovering_signal_arrives() {
    let Some(address) = bluez::private_bus("pending-signal") else { return };
    let (_fake, asked) = nearby_pads(&address);
    asked.lock().unwrap().delay_discovering_signal = true;
    let mut h = open_pairing();
    until(&mut h, |a| pairing_shows(a, "8BitDo SN30 Pro"));
    assert!(asked.lock().unwrap().looking);
    input(&mut h, Input::Ok);
    until(&mut h, |_| asked.lock().unwrap().confirmed_via_agent);
    assert!(asked.lock().unwrap().paused_before_pair);
}

#[test]
fn pairing_can_retry_a_refused_agent_registration() {
    let Some(address) = bluez::private_bus("retry-agent") else { return };
    let (_fake, asked) = nearby_pads(&address);
    asked.lock().unwrap().refuse_registration = true;
    let mut h = open_pairing();
    until(&mut h, |a| pairing_shows(a, "Couldn't set up pairing"));
    assert!(!pairing_shows(h.program(), "8BitDo SN30 Pro"));
    asked.lock().unwrap().refuse_registration = false;
    input(&mut h, Input::Ok);
    until(&mut h, |a| pairing_shows(a, "8BitDo SN30 Pro"));
    assert_eq!(asked.lock().unwrap().registrations, 2);
    assert!(asked.lock().unwrap().default_agent);
}

#[test]
fn pairing_back_during_service_resolution_prevents_a_late_connect() {
    let Some(address) = bluez::private_bus("back") else { return };
    let (fake, asked) = nearby_pads(&address);
    let mut h = open_pairing();
    until(&mut h, |a| pairing_shows(a, "8BitDo SN30 Pro"));
    let owner = asked.lock().unwrap().agent.as_ref().unwrap().0.clone();
    asked.lock().unwrap().services = bluez::Reply::Hold;
    input(&mut h, Input::Ok);
    until(&mut h, |_| asked.lock().unwrap().services.waiting());
    assert!(asked.lock().unwrap().confirmed_via_agent);
    assert_eq!(h.program().pairing_page().rows[h.program().focus.row].label, "8BitDo SN30 Pro");
    input(&mut h, Input::Back);
    assert_eq!(h.program().screen, Screen::GrownUps);
    asked.lock().unwrap().services.release();

    // The private connection lives until the worker has finished. Wait for
    // it to close before asserting that no further operations were issued.
    let dbus = zbus::blocking::fdo::DBusProxy::new(&fake).unwrap();
    assert!(eventually(|| !dbus.name_has_owner(owner.as_str().try_into().unwrap()).unwrap()));
    let a = asked.lock().unwrap();
    assert!(a.connects.is_empty());
    assert!(a.removed.is_empty());
}

/// Exercise a slow StopDiscovery. BlueZ reports InProgress to a second start
/// from the same client while it is waiting for that stop to finish.
fn restart_discovery(h: &mut Harness<Chanoma>, asked: &Mutex<bluez::Asked>) {
    use aizome_chanoma::app::grownups::Search;
    let stops = asked.lock().unwrap().stop_count;
    asked.lock().unwrap().stops = bluez::Reply::Hold;
    input(h, Input::Ok);
    until(h, |_| asked.lock().unwrap().stops.waiting());
    assert_eq!(h.program().pairing.as_ref().unwrap().search, Search::Stopping);
    asked.lock().unwrap().stops.release();
    until(h, |a| a.pairing.as_ref().unwrap().search == Search::Looking && asked.lock().unwrap().looking);
    let a = asked.lock().unwrap();
    assert_eq!(a.stop_count, stops + 1);
    assert_eq!(a.overlapping_starts, 0);
}

#[test]
fn pairing_look_again_waits_for_the_previous_scan_to_stop() {
    let Some(address) = bluez::private_bus("look-again") else { return };
    let (_fake, asked) = nearby_pads(&address);
    let mut h = open_pairing();
    until(&mut h, |a| pairing_shows(a, "8BitDo SN30 Pro"));
    to_pairing_row(&mut h, "Look again");
    restart_discovery(&mut h, &asked);
    assert_eq!(h.program().pairing_page().rows[h.program().focus.row].label, "Look again");
}

#[test]
fn pairing_click_uses_the_device_in_the_displayed_row() {
    let Some(address) = bluez::private_bus("click") else { return };
    let (_fake, asked) = nearby_pads(&address);
    let mut h = open_pairing();
    until(&mut h, |a| pairing_shows(a, "Xbox Wireless Controller"));
    // The first pad is focused. Click the second instead.
    let w = h.window();
    h.click(w, Point::new(960.0, 405.0));
    until(&mut h, |_| !asked.lock().unwrap().connects.is_empty());
    assert_eq!(asked.lock().unwrap().connects, [XBOX]);
}

/// With Bluetooth off, the pairing screen switches it on and looks for
/// controllers once it is on. Asked to look while still off, BlueZ refuses,
/// and the screen said "Looking…" over an adapter that never looked.
#[test]
fn pairing_waits_for_bluetooth_to_be_on_before_it_looks() {
    use aizome_chanoma::app::grownups::Search;
    let Some(address) = bluez::private_bus("pairing-off") else { return };
    let (fake, asked) = bluez::serve(&address);
    let mut h = open_pairing();
    let search = |a: &Chanoma| a.pairing.as_ref().map(|p| p.search);
    let labels = |h: &Harness<Chanoma>| {
        h.program().pairing_page().rows.into_iter().filter(|r| !r.heading).map(|r| r.label).collect::<Vec<_>>()
    };

    // Found off: asked to switch on, and nothing else while it is off.
    until(&mut h, |a| search(a) == Some(Search::SwitchingOn));
    assert!(eventually(|| asked.lock().unwrap().switch_on), "the adapter is asked to switch on");
    h.settle(Duration::from_millis(300), |_| false);
    assert_eq!(search(h.program()), Some(Search::SwitchingOn));
    assert_eq!(asked.lock().unwrap().refused, 0, "an adapter that is off is not asked to look");
    assert_eq!(labels(&h), ["Switching Bluetooth on…"]);

    // On: now it looks, and says so.
    bluez::switch_on(&fake);
    until(&mut h, |a| search(a) == Some(Search::Looking) && pairing_shows(a, "Looking for controllers…"));
    assert!(asked.lock().unwrap().looking, "the adapter is looking");
    assert_eq!(asked.lock().unwrap().refused, 0);
    assert!(labels(&h).iter().any(|l| l == "Looking for controllers…"), "{:?}", labels(&h));
}

/// The pairing screen registers a `KeyboardDisplay` agent, surfaces controllers
/// even when they advertise a keyboard class (8BitDo), pauses discovery while
/// pairing, trusts before pairing, auto-confirms via its agent, and can forget
/// stale paired controllers to pair them fresh.
#[test]
fn pairing_registers_agent_pairs_8bitdo_and_forgets_stale_xbox() {
    use aizome_chanoma::app::grownups::Search;
    let Some(address) = bluez::private_bus("pairing-flow") else { return };
    let speaker = "/org/bluez/hci0/dev_11_22_33_44_55_66";
    let (_fake, asked) = bluez::serve_with(
        &address,
        true,
        vec![
            // 8BitDo SN30 Pro advertising a keyboard class (0x002540) and no icon.
            (SN30, "E4:17:D8:01:02:03", "8BitDo SN30 Pro", "", 0x002540, false),
            // Already-paired Xbox controller with a stale bond.
            (XBOX, "C8:3F:26:AA:BB:CC", "Xbox Wireless Controller", "input-gaming", 0x002508, true),
            // Unrelated speaker, hidden unless "Show other Bluetooth devices" is on.
            (speaker, "11:22:33:44:55:66", "Living Room Speaker", "audio-speakers", 0x240414, false),
        ],
    );
    let mut h = open_pairing();
    until(&mut h, |a| pairing_shows(a, "8BitDo SN30 Pro"));
    assert!(eventually(|| asked.lock().unwrap().agent.as_ref().is_some_and(|a| a.2 == "KeyboardDisplay")));
    assert!(asked.lock().unwrap().default_agent);

    let rows = |h: &Harness<Chanoma>| h.program().pairing_page().rows;
    // SN30 Pro is discovered and auto-focused despite Class 0x002540; speaker is hidden.
    assert!(rows(&h).iter().any(|r| r.label == "8BitDo SN30 Pro"));
    assert!(rows(&h).iter().any(|r| r.label == "Xbox Wireless Controller"));
    assert!(!rows(&h).iter().any(|r| r.label == "Living Room Speaker"));
    let focused = h.program().focus.row;
    assert_eq!(rows(&h)[focused].label, "8BitDo SN30 Pro");

    // One press pairs, trusts before Pair, pauses discovery, confirms through the agent, and connects.
    input(&mut h, Input::Ok);
    until(&mut h, |a| {
        a.pairing.as_ref().is_some_and(|p| {
            p.busy.is_none() && p.bt.snapshot().device(SN30).is_some_and(|d| d.paired && d.trusted && d.connected)
        })
    });
    {
        let a = asked.lock().unwrap();
        assert!(a.trusted_before_pair, "controller must be trusted before Pair()");
        assert!(a.paused_before_pair, "discovery must pause while Pair() runs");
        assert!(a.confirmed_via_agent, "pairing must confirm through Chanoma's agent");
    }
    // Discovery resumes after pairing finishes.
    until(&mut h, |a| a.pairing.as_ref().is_some_and(|p| p.search == Search::Looking));

    // Selecting the stale paired Xbox controller opens its menu;
    // 0 = Connect, 1 = Forget and pair again, 2 = Forget controller (trusted paired entry).
    to_pairing_row(&mut h, "Xbox Wireless Controller");
    input(&mut h, Input::Ok);
    assert!(matches!(h.program().modal, Some(Modal::Menu { kind: MenuKind::BluetoothDevice, .. })));
    input(&mut h, Input::Dir(Dir::Down));
    restart_discovery(&mut h, &asked);
    until(&mut h, |a| a.pairing.as_ref().is_some_and(|p| p.busy.is_none() && p.bt.snapshot().device(XBOX).is_none()));
    assert!(asked.lock().unwrap().removed.iter().any(|r| r == XBOX));

    // Toggling "Show other Bluetooth devices" reveals the speaker.
    to_pairing_row(&mut h, "Show other Bluetooth devices");
    input(&mut h, Input::Ok);
    assert!(rows(&h).iter().any(|r| r.label == "Living Room Speaker"));

    // Leaving the pairing screen unregisters the agent.
    input(&mut h, Input::Back);
    assert_eq!(h.program().screen, Screen::GrownUps);
    assert!(eventually(|| asked.lock().unwrap().agent.is_none()));
}

/// Stale RSSI on disconnected paired controllers must NEVER trigger outbound
/// `Device1.Connect()` calls (which collide with inbound Classic HID reconnects
/// via `EINPROGRESS (114)` and stall the UI in `Connecting…`). Meanwhile, if a
/// paired controller's ACL connects (`Connected = true`) without an evdev pad
/// appearing, the passive couch watcher kicks HID open exactly once.
#[test]
fn couch_watcher_never_blocks_inbound_reconnect_and_kicks_stuck_acl_once() {
    use aizome_chanoma::app::grownups::Search;
    const MARK: &str = "CHANOMA_TEST_BLUEZ_COUCH";
    if std::env::var_os(MARK).is_none() {
        let Some(bus) = bluez::TestBus::start("pairing-couch") else { return };
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "couch_watcher_never_blocks_inbound_reconnect_and_kicks_stuck_acl_once", "--nocapture"])
            .env("DBUS_SYSTEM_BUS_ADDRESS", &bus.address)
            .env(MARK, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let sn30 = "/org/bluez/hci0/dev_E4_17_D8_99_A6_15";
    let (fake, asked) = bluez::serve_with(
        &std::env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap(),
        true,
        vec![(sn30, "E4:17:D8:99:A6:15", "8Bitdo SN30 Pro", "input-gaming", 0x002508, true)],
    );
    let (dirs, cores) = household("pairing-couch", |_| {});
    let mut h = harness(config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0)));
    assert_eq!(h.program().screen, Screen::Home);
    h.program_mut().start_bt_watch();

    // Cached/stale RSSI on a disconnected controller must NEVER trigger
    // outbound Connect() from CouchBt on Home.
    h.settle(Duration::from_millis(150), |_| false);
    bluez::announce_rssi(&fake, sn30, -98);
    h.settle(Duration::from_millis(250), |_| false);
    h.send(Msg::Tick);
    assert!(asked.lock().unwrap().connects.is_empty(), "stale RSSI must never trigger outbound Connect()");
    assert!(!asked.lock().unwrap().looking, "passive couch watcher never runs discovery");

    // Same on Pair a controller…: stale RSSI must never loop Connecting…
    into_settings(&mut h);
    to_section(&mut h, 5);
    to_row(&mut h, "Pair a controller…");
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.pairing.as_ref().is_some_and(|p| p.search == Search::Looking));
    bluez::announce_rssi(&fake, sn30, -95);
    h.settle(Duration::from_millis(250), |_| false);
    assert!(h.program().pairing.as_ref().unwrap().busy.is_none());
    assert!(asked.lock().unwrap().connects.is_empty());

    // Leave back to Home and simulate an inbound ACL link stuck without evdev.
    input(&mut h, Input::Back);
    input(&mut h, Input::Back);
    input(&mut h, Input::Back);
    assert_eq!(h.program().screen, Screen::Home);
    bluez::set_connected(&fake, sn30, true);
    until(&mut h, |a| a.bt_watch.as_ref().is_some_and(|w| w.pending_acl.contains_key(sn30)));
    assert!(asked.lock().unwrap().connects.is_empty(), "waits before kicking ACL");

    // Once ACL_STUCK_WAIT elapses with still no evdev pad, CouchBt kicks
    // Connect() once — and does NOT loop on subsequent ticks.
    h.program_mut().bt_watch.as_mut().unwrap().pending_acl.insert(sn30.into(), Instant::now() - Duration::from_secs(5));
    h.send(Msg::Tick);
    until(&mut h, |_| asked.lock().unwrap().connects.len() == 1);
    for _ in 0..3 {
        h.send(Msg::Tick);
        h.settle(Duration::from_millis(100), |_| false);
    }
    assert_eq!(asked.lock().unwrap().connects.len(), 1, "ACL kick must fire at most once per connection");
}

/// BLE HOGP controllers whose kernel evdev reports the generic fallback
/// `bluez-hog-device` (and no sysfs `power_supply`) pick up their real name
/// and GATT `Battery1` percentage from BlueZ D-Bus, while kernel sysfs battery
/// readings still win when present.
#[test]
fn bluez_enriches_hogp_controller_name_and_gatt_battery() {
    const MARK: &str = "CHANOMA_TEST_BLUEZ_HOGP";
    if std::env::var_os(MARK).is_none() {
        let Some(bus) = bluez::TestBus::start("pairing-hogp") else { return };
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "bluez_enriches_hogp_controller_name_and_gatt_battery", "--nocapture"])
            .env("DBUS_SYSTEM_BUS_ADDRESS", &bus.address)
            .env(MARK, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let xbox = "/org/bluez/hci0/dev_AC_8E_BD_64_65_93";
    let ble_8bitdo = "/org/bluez/hci0/dev_E4_17_D8_22_33_44";
    let wireless = "/org/bluez/hci0/dev_E4_17_D8_22_33_45";
    let (fake, _asked) = bluez::serve_with(
        &std::env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap(),
        true,
        vec![
            (xbox, "AC:8E:BD:64:65:93", "Xbox Wireless Controller", "input-gaming", 0, true),
            (ble_8bitdo, "E4:17:D8:22:33:44", "8BitDo SN30 Pro", "input-gaming", 0, true),
            (wireless, "E4:17:D8:22:33:45", "8BitDo Ultimate 2C Wireless", "input-gaming", 0, true),
        ],
    );
    bluez::set_battery(&fake, xbox, 76);

    let (dirs, cores) = household("pairing-hogp", |_| {});
    let mut h = harness(config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0)));
    h.program_mut().start_bt_watch();
    until(&mut h, |a| {
        a.bt_watch.as_ref().is_some_and(|w| w.bt.snapshot().device(xbox).is_some_and(|d| d.battery == Some(76)))
    });

    // Xbox Series BLE HOGP arrives with kernel fallback "bluez-hog-device" and no sysfs battery.
    h.send(Msg::Pad(PadEvent::Connected(PadInfo {
        id: 2,
        slot: 1,
        name: "bluez-hog-device".into(),
        family: Family::Xbox,
        bluetooth: true,
        guid: "050000005e040000130b000023050000".into(),
        uniq: "ac:8e:bd:64:65:93".into(),
        battery: None,
        source: aizome_chanoma::pad::mapping::Source::Database,
        rumble: true,
        buttons: aizome_chanoma::pad::Button::all_bits(),
    })));
    let pad = h.program().controllers.iter().find(|p| p.id == 2).unwrap();
    assert_eq!(pad.name, "Xbox Wireless Controller");
    assert_eq!(pad.family, Family::Xbox);
    assert_eq!(pad.battery, Some((76, false)));
    assert_eq!(h.program().chrome(Vec::new()).pads[1].battery, Some((76, false)));

    // Live GATT Battery1 change propagates into controllers and the header badge.
    bluez::set_battery(&fake, xbox, 42);
    until(&mut h, |a| a.controllers.iter().find(|p| p.id == 2).is_some_and(|p| p.battery == Some((42, false))));
    assert_eq!(h.program().chrome(Vec::new()).pads[1].battery, Some((42, false)));

    // Kernel sysfs battery (with charging state) takes precedence over BlueZ Battery1.
    h.send(Msg::Pad(PadEvent::Battery { id: 2, battery: Some((88, true)) }));
    assert_eq!(h.program().controllers.iter().find(|p| p.id == 2).unwrap().battery, Some((88, true)));

    // A layout refresh has no new sysfs reading. Only an explicit Battery
    // update should clear the cached reading and fall back to GATT.
    let mut refresh = h.program().controllers[1].clone();
    refresh.battery = None;
    h.send(Msg::Pad(PadEvent::Connected(refresh)));
    assert_eq!(h.program().chrome(Vec::new()).pads[1].battery, Some((88, true)));
    h.send(Msg::Pad(PadEvent::Battery { id: 2, battery: None }));
    assert_eq!(h.program().chrome(Vec::new()).pads[1].battery, Some((42, false)));

    // An 8BitDo BLE HOGP pad spoofing Microsoft's VID with "bluez-hog-device"
    // upgrades its family to Nintendo once BlueZ provides its real name.
    h.send(Msg::Pad(PadEvent::Connected(PadInfo {
        id: 3,
        slot: 2,
        name: "bluez-hog-device".into(),
        family: Family::Xbox,
        bluetooth: true,
        guid: "050000005e040000e002000003090000".into(),
        uniq: "e4:17:d8:22:33:44".into(),
        battery: None,
        source: aizome_chanoma::pad::mapping::Source::Database,
        rumble: true,
        buttons: aizome_chanoma::pad::Button::all_bits(),
    })));
    let pad3 = h.program().controllers.iter().find(|p| p.id == 3).unwrap();
    assert_eq!(pad3.name, "8BitDo SN30 Pro");
    assert_eq!(pad3.family, Family::Nintendo);
    assert_eq!(h.program().family, Family::Nintendo);

    // An Ultimate 2C Wireless has A on the bottom even after BlueZ
    // supplies its name. The 8BitDo brand alone cannot decide the layout.
    let mut pad4 = pad3.clone();
    pad4.id = 4;
    pad4.slot = 3;
    pad4.uniq = "e4:17:d8:22:33:45".into();
    pad4.guid = "05000000c82d00001b30000001000000".into();
    pad4.name = "bluez-hog-device".into();
    pad4.family = Family::Xbox;
    h.send(Msg::Pad(PadEvent::Connected(pad4)));
    let app = h.program();
    assert_eq!(app.controllers[3].name, "8BitDo Ultimate 2C Wireless");
    assert_eq!(app.family, Family::Xbox);
    assert_eq!(app.ok_button(app.family), Button::South);
    assert_eq!(app.back_button(app.family), Button::East);
}

#[test]
fn swapping_player_numbers_preserves_each_battery_and_the_controller_in_hand() {
    let (dirs, cores) = household("slot-battery", |_| {});
    let mut h = harness(config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0)));
    let mut one = h.program().controllers[0].clone();
    one.battery = None;
    let mut two = one.clone();
    two.id = 2;
    two.slot = 1;
    h.send(Msg::Pad(PadEvent::Connected(two.clone())));
    h.send(Msg::Pad(PadEvent::Battery { id: 1, battery: Some((88, true)) }));
    h.send(Msg::Pad(PadEvent::Battery { id: 2, battery: Some((35, false)) }));
    // The worker re-emits Connected for both slots, without a battery sample.
    two.slot = 0;
    one.slot = 1;
    h.send(Msg::Pad(PadEvent::Connected(two)));
    h.send(Msg::Pad(PadEvent::Connected(one.clone())));
    let chrome = h.program().chrome(Vec::new());
    assert_eq!(chrome.pads[0].battery, Some((35, false)));
    assert_eq!(chrome.pads[1].battery, Some((88, true)));
    assert_eq!(h.program().in_hand, Some(2));
    h.send(Msg::Pad(PadEvent::Disconnected { id: 1, slot: 1 }));
    h.send(Msg::Pad(PadEvent::Connected(one)));
    assert_eq!(h.program().controllers[1].battery, None);
}

#[test]
fn multi_controller_in_hand_buzz_and_make_player_one() {
    let (dirs, cores) = household("multi-pad", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    // Replace the default single Xbox pad with two identically named 8BitDo SN30 Pros.
    h.send(Msg::Pad(PadEvent::Disconnected { id: 1, slot: 0 }));
    let sn30 = |id: u32, slot: usize, uniq: &str| PadInfo {
        id,
        slot,
        name: "8Bitdo SN30 Pro".into(),
        family: Family::Nintendo,
        bluetooth: true,
        guid: "050000005e040000e002000003090000".into(),
        uniq: uniq.into(),
        battery: Some((80, false)),
        source: aizome_chanoma::pad::mapping::Source::Database,
        rumble: true,
        buttons: aizome_chanoma::pad::Button::all_bits(),
    };
    h.send(Msg::Pad(PadEvent::Connected(sn30(10, 0, "e4:17:d8:99:a6:15"))));
    h.send(Msg::Pad(PadEvent::Connected(sn30(11, 1, "e4:17:d8:b7:90:00"))));

    into_settings(&mut h);
    to_section(&mut h, 5);

    // Multi-controller hint heading and short Bluetooth MAC suffixes distinguish identical pads.
    let page = h.program().grownups_page();
    assert!(
        page.rows.iter().any(|r| r.heading && r.label.contains("press any button")),
        "multi-controller hint heading shown"
    );
    assert!(page.rows.iter().any(|r| r.label == "Player 1: 8Bitdo SN30 Pro (A6:15)"));
    assert!(page.rows.iter().any(|r| r.label == "Player 2: 8Bitdo SN30 Pro (90:00)"));

    // Pressing a button on Player 2 marks Player 2 "In hand" and highlights its header pill.
    h.send(Msg::Pad(PadEvent::Nav { id: 11, slot: 1, dir: Dir::Down, repeat: false }));
    let page = h.program().grownups_page();
    let p1 = page.rows.iter().find(|r| r.label.contains("A6:15")).unwrap();
    let p2 = page.rows.iter().find(|r| r.label.contains("90:00")).unwrap();
    assert_eq!(p1.badge.as_deref(), None);
    assert_eq!(p2.badge.as_deref(), Some("In hand"));
    let chrome = h.program().chrome(Vec::new());
    assert!(!chrome.pads[0].active);
    assert!(chrome.pads[1].active);

    // Focusing a rumble-capable controller row exposes the Buzz hint and buzzes on Alt (North).
    to_row(&mut h, "Player 2: 8Bitdo SN30 Pro (90:00)");
    assert!(
        h.program().grownups_hints().iter().any(|(b, w)| *b == Button::North && w == "Buzz"),
        "Buzz footer hint shown on controller row"
    );
    input(&mut h, Input::Alt);
    assert_eq!(toast(&h), Some("Buzzed Player 2: 8Bitdo SN30 Pro"));

    // Opening Player 2's sub-page offers "Player slot", letting you swap it to Player 1.
    input(&mut h, Input::Ok);
    assert_eq!(h.program().grownups_page().title, "Controllers › 8Bitdo SN30 Pro");
    to_row(&mut h, "Player slot");
    assert_eq!(row_on(&h).value, Value::Choice("Player 2".into()));
    input(&mut h, Input::Dir(Dir::Left));
    assert_eq!(toast(&h), Some("Player 1 is now 8Bitdo SN30 Pro"));
    assert_eq!(h.program().controllers[0].id, 11);
    assert_eq!(h.program().controllers[0].slot, 0);
    assert_eq!(h.program().controllers[1].id, 10);
    assert_eq!(h.program().controllers[1].slot, 1);
    assert_eq!(row_on(&h).value, Value::Choice("Player 1".into()));

    // Add a third controller and test reordering all players on the Player order page.
    let xbox = PadInfo {
        id: 12,
        slot: 2,
        name: "Xbox Wireless Controller".into(),
        family: Family::Xbox,
        bluetooth: true,
        guid: "050000005e040000130b000000050000".into(),
        uniq: "ac:8e:bd:64:65:93".into(),
        battery: Some((90, false)),
        source: aizome_chanoma::pad::mapping::Source::Database,
        rumble: true,
        buttons: aizome_chanoma::pad::Button::all_bits(),
    };
    h.send(Msg::Pad(PadEvent::Connected(xbox)));
    input(&mut h, Input::Back);
    to_row(&mut h, "Player order");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().grownups_page().title, "Controllers › Player order");

    // Walk Player 3 (Xbox) left twice: Player 3 -> Player 2 -> Player 1, focus follows it.
    to_row(&mut h, "Xbox Wireless Controller");
    assert_eq!(row_on(&h).value, Value::Choice("Player 3".into()));
    assert!(
        h.program().grownups_hints().iter().any(|(b, w)| *b == Button::North && w == "Buzz"),
        "Buzz hint shown on Player order page"
    );
    input(&mut h, Input::Alt);
    assert_eq!(toast(&h), Some("Buzzed Player 3: Xbox Wireless Controller"));
    input(&mut h, Input::Dir(Dir::Left));
    assert_eq!(toast(&h), Some("Player 2 is now Xbox Wireless Controller"));
    assert_eq!(row_on(&h).label, "Xbox Wireless Controller");
    assert_eq!(row_on(&h).value, Value::Choice("Player 2".into()));
    assert_eq!(
        h.program().controllers.iter().map(|c| (c.id, c.slot)).collect::<Vec<_>>(),
        vec![(11, 0), (12, 1), (10, 2)]
    );
    input(&mut h, Input::Dir(Dir::Left));
    assert_eq!(toast(&h), Some("Player 1 is now Xbox Wireless Controller"));
    assert_eq!(row_on(&h).label, "Xbox Wireless Controller");
    assert_eq!(row_on(&h).value, Value::Choice("Player 1".into()));
    assert_eq!(
        h.program().controllers.iter().map(|c| (c.id, c.slot)).collect::<Vec<_>>(),
        vec![(12, 0), (11, 1), (10, 2)]
    );

    // Disconnecting the in-hand Player 1 clears in_hand; when only 1 controller
    // remains, Player order closes back to Controllers and the promoted Player 1
    // updates the active prompt family.
    h.send(Msg::Pad(PadEvent::Nav { id: 12, slot: 0, dir: Dir::Down, repeat: false }));
    assert_eq!(h.program().in_hand, Some(12));
    assert_eq!(h.program().family, Family::Xbox);
    h.send(Msg::Pad(PadEvent::Disconnected { id: 12, slot: 0 }));
    assert_eq!(h.program().in_hand, None);
    let mut promoted = sn30(11, 0, "e4:17:d8:b7:90:00");
    promoted.battery = None;
    h.send(Msg::Pad(PadEvent::Connected(promoted)));
    assert_eq!(h.program().family, Family::Nintendo);
    assert_eq!(h.program().grownups_page().title, "Controllers › Player order");
    h.send(Msg::Pad(PadEvent::Disconnected { id: 10, slot: 1 }));
    assert_eq!(h.program().grownups_page().title, "Settings");
    assert!(
        !h.program().grownups_page().rows.iter().any(|r| r.label == "Player order"),
        "Player order row hides when only one controller is connected"
    );
}

#[test]
fn player_one_disconnect_keeps_playing_when_another_pad_promotes() {
    let _core = core_lock();
    let (dirs, cores) = household("pad-promote-play", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    let mut second = PadInfo {
        id: 2,
        slot: 1,
        name: "8Bitdo SN30 Pro".into(),
        family: Family::Nintendo,
        bluetooth: true,
        guid: "050000005e040000e002000003090000".into(),
        uniq: "e4:17:d8:b7:90:00".into(),
        battery: Some((70, false)),
        source: aizome_chanoma::pad::mapping::Source::Database,
        rumble: true,
        buttons: aizome_chanoma::pad::Button::all_bits(),
    };
    h.send(Msg::Pad(PadEvent::Connected(second.clone())));
    // Start a game from the Games shelf.
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.screen == Screen::Playing);

    // Player 1 disconnects while Player 2 is still connected and promotes to slot 0:
    // the game keeps playing without popping the "no controller" pause modal.
    h.send(Msg::Pad(PadEvent::Disconnected { id: 1, slot: 0 }));
    assert!(h.program().modal.is_none());
    second.slot = 0;
    h.send(Msg::Pad(PadEvent::Connected(second.clone())));
    assert!(h.program().modal.is_none());
    assert_eq!(h.program().controllers.len(), 1);
    assert_eq!(h.program().controllers[0].id, 2);
    assert_eq!(h.program().controllers[0].slot, 0);

    // When the last remaining controller disconnects, NoController pauses the game
    // and resumes automatically once a controller reconnects as Player 1.
    h.send(Msg::Pad(PadEvent::Disconnected { id: 2, slot: 0 }));
    assert!(matches!(h.program().modal, Some(Modal::Menu { kind: MenuKind::NoController, .. })));
    h.send(Msg::Pad(PadEvent::Connected(second)));
    assert!(h.program().modal.is_none());
}

/// Wait up to 20 seconds for `condition` (another process answers in real
/// time: generous on a loaded machine).
fn eventually(condition: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    condition()
}

/// A controller told to rumble does until it's told to stop: a game paused
/// or ended stops it, whatever its core asked last.
#[test]
fn a_games_rumble_stops_when_it_pauses_and_when_it_ends() {
    use aizome_chanoma::retro::{CoreSource, Event, Launch, Session};
    let _core = core_lock();
    let here = temp("rumble");
    let game = here.join("Test Quest (USA).sfc");
    std::fs::write(&game, b"CHANOMA test game").unwrap();
    let launch = Launch {
        core: CoreSource::Api(test_core()),
        game,
        save_ram: here.join("game.srm"),
        legacy_key: None,
        state: here.join("game.state"),
        picture: here.join("game.png"),
        resume: false,
        system_dir: here.join("system"),
        bios: Vec::new(),
        found_bios: Vec::new(),
        save_dir: here.join("saves"),
        players: 1,
        prefer: Vec::new(),
        screen_lines: 1080,
        silent: true,
        unpack_dir: here.join("unzipped"),
        extensions: &[],
    };
    let told = Arc::new(Mutex::new(Vec::new()));
    let t = told.clone();
    let rumble: aizome_chanoma::retro::Rumble =
        Box::new(move |slot, strong, weak| t.lock().unwrap().push((slot, strong, weak)));
    let pads = Arc::new(aizome_chanoma::pad::Shared::default());
    let (tx, rx) = std::sync::mpsc::channel();
    let session = Session::start(launch, None, pads.clone(), Some(rumble), move |e| {
        let _ = tx.send(e);
    });
    assert!(matches!(rx.recv_timeout(Duration::from_secs(10)), Ok(Event::Started { .. })));
    let last = || told.lock().unwrap().last().copied();
    let wait_for = |want: (usize, u16, u16)| {
        let end = Instant::now() + Duration::from_secs(10);
        while last() != Some(want) {
            assert!(Instant::now() < end, "rumbling {:?}, not {want:?}", last());
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    pads.set(0, true, Button::South.bit(), [0.0; 6]);
    wait_for((0, 0xffff, 0));
    // Paused under the menu, B still held: it stops, and starts again as
    // the game carries on.
    session.pause(true);
    wait_for((0, 0, 0));
    session.pause(false);
    wait_for((0, 0xffff, 0));
    session.stop(false);
    assert_eq!(last(), Some((0, 0, 0)), "still rumbling after the game");
}

fn hold(h: &mut Harness<Chanoma>, b: Button, pressed: bool) {
    h.send(Msg::Pad(PadEvent::Button { id: 1, slot: 0, button: b, pressed }));
}

fn typing(h: &Harness<Chanoma>) -> Option<&aizome_chanoma::app::typing::Typing> {
    h.program().page.as_ref().and_then(|p| p.typing.as_ref())
}

fn focused(h: &mut Harness<Chanoma>, f: Focused) {
    h.send(Msg::Browser(h.program().page_serial, aizome_chanoma::browser::Event::Focused(f)));
}

fn search_box(text: &str) -> Focused {
    Focused::Field(Field {
        label: "Search".into(),
        text: text.into(),
        length: text.chars().count(),
        caret: text.chars().count(),
        secret: false,
    })
}

#[test]
fn a_box_chosen_on_a_page_brings_chanomas_keyboard_but_not_on_youtube() {
    let browser = std::env::temp_dir().join(format!("chanoma-test-typing-{}", std::process::id())).join("browser");
    let (dirs, cores) = household("typing", |s| {
        s.services = vec!["pbs-kids".into(), "youtube".into()];
        s.browser = Some(browser.display().to_string());
    });
    std::fs::write(&browser, "#!/bin/sh\nexec sleep 60\n").unwrap();
    std::fs::set_permissions(&browser, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    input(&mut h, Input::Ok);
    h.send(Msg::Browser(h.program().page_serial, aizome_chanoma::browser::Event::Shown(7)));
    assert!(h.program().page.as_ref().is_some_and(|p| p.keyboard));

    // A click (A) on the page lands on a search box, the page says: the
    // keyboard comes up, the sticks Chanoma's.
    press(&mut h, Button::South);
    focused(&mut h, search_box(""));
    assert!(typing(&h).is_some(), "the keyboard over the page");
    let hud = h.program().hud.expect("the overlay");
    h.resize(hud, Size::new(1920.0, 1080.0));
    assert!(!h.program().hud_menu, "the page keeps the keyboard's typing");
    // The arrows (or the stick) between the keys; LT for capitals.
    h.send(Msg::Pad(PadEvent::Nav { id: 1, slot: 0, dir: Dir::Right, repeat: false }));
    assert_eq!(typing(&h).unwrap().keys.key(), Key::Char('w'));
    press(&mut h, Button::L2);
    assert_eq!(typing(&h).unwrap().keys.shift, Shift::Once);
    press(&mut h, Button::South);
    assert_eq!(typing(&h).unwrap().keys.shift, Shift::Off, "a capital, then small letters");
    focused(&mut h, search_box("W"));
    assert_eq!(typing(&h).unwrap().keys.field.as_ref().map(|f| f.text.as_str()), Some("W"));
    shot_of(&mut h, hud, "13-page-keyboard");
    // A key clicked with a mouse types too.
    let k = typing(&h).unwrap().keys.clone();
    h.click(hud, k.rect(2, 0).center());
    assert_eq!(typing(&h).unwrap().keys.key(), Key::Char('a'));
    // B puts it away.
    press(&mut h, Button::East);
    assert!(typing(&h).is_none());

    // Select (alone) brings it up by hand; with no box yet it stays, till
    // a box has had the keyboard and lets it go (the search sent).
    press(&mut h, Button::Select);
    assert!(typing(&h).is_some_and(|t| t.by_hand));
    focused(&mut h, Focused::Elsewhere);
    assert!(typing(&h).is_some());
    focused(&mut h, search_box("cats"));
    focused(&mut h, Focused::Elsewhere);
    assert!(typing(&h).is_none(), "the box let it go");
    // Select and Start held together are Home: neither the keyboard nor
    // Enter.
    hold(&mut h, Button::Select, true);
    hold(&mut h, Button::Start, true);
    hold(&mut h, Button::Start, false);
    hold(&mut h, Button::Select, false);
    assert!(typing(&h).is_none());
    // Start alone over the keyboard is Enter, and it goes.
    press(&mut h, Button::Select);
    press(&mut h, Button::Start);
    assert!(typing(&h).is_none(), "Enter sends it");

    // Moved to a box with RB, as a keyboard's Tab: A brings the keyboard
    // rather than Return.
    press(&mut h, Button::R1);
    focused(&mut h, search_box(""));
    assert!(typing(&h).is_none());
    press(&mut h, Button::South);
    assert!(typing(&h).is_some(), "A on the box moved to");
    // Home: the page's menu, the keyboard put away.
    press(&mut h, Button::Guide);
    assert!(matches!(h.program().modal, Some(Modal::Menu { kind: MenuKind::Page, .. })));
    assert!(typing(&h).is_none());
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::Home);

    // YouTube's television interface has a keyboard of its own: Chanoma's
    // doesn't come.
    let shelves = h.program().home_view().shelves;
    let (row, col) = shelves
        .iter()
        .enumerate()
        .find_map(|(r, s)| s.tiles.iter().position(|t| t.label == "YouTube").map(|c| (r, c)))
        .expect("YouTube on Home");
    h.send(Msg::Click(aizome_chanoma::ui::Target::Tile(row, col)));
    assert_eq!(h.program().page.as_ref().map(|p| p.name.as_str()), Some("YouTube"));
    h.send(Msg::Browser(h.program().page_serial, aizome_chanoma::browser::Event::Shown(8)));
    press(&mut h, Button::South);
    focused(&mut h, search_box(""));
    press(&mut h, Button::Select);
    assert!(typing(&h).is_none());
}

#[test]
fn when_time_runs_out_the_game_is_kept_and_a_grown_up_can_give_more() {
    let _core = core_lock();
    // Saturday: an hour.
    let (dirs, cores) = household("time", |s| {
        s.limits.daily[5] = Some(60);
    });
    let clock = ManualClock::at(2026, 10, 31, 15, 0);
    let mut h = harness(config(dirs.clone(), cores, clock));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.screen == Screen::Playing);
    // Most of the hour gone: a warning.
    h.program_mut().usage.used = 56 * 60;
    h.send(Msg::Tick);
    assert_eq!(h.program().toast.as_ref().map(|t| t.0.as_str()), Some("Five minutes left"));
    shot(&mut h, "10-five-minutes");
    h.program_mut().usage.used = 60 * 60;
    h.send(Msg::Tick);
    assert_eq!(h.program().screen, Screen::Closed);
    assert!(h.program().game.is_none());
    let file = h.program().library.games.iter().find(|g| g.title == "Test Quest").unwrap().file_key();
    assert!(exists(&dirs.states().join(format!("{file}.state"))), "kept where it was left");
    shot(&mut h, "11-times-up");
    // Kids can't start anything now.
    input(&mut h, Input::Home);
    assert_eq!(h.program().screen, Screen::Closed);
    // A grown-up gives a quarter of an hour.
    input(&mut h, Input::Ok);
    type_pin(&mut h, PIN);
    until(&mut h, |a| matches!(a.modal, Some(Modal::Menu { kind: MenuKind::Time, .. })));
    shot(&mut h, "12-more-time");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::Home);
    assert!(!h.program().is_grownup(), "back to the kids");
    assert!(matches!(h.program().gate, aizome_chanoma::rules::Gate::Open { left: Some(900) }));
}

#[test]
fn bedtime_closes_up_for_the_night() {
    let (dirs, cores) = household("bedtime", |s| {
        s.limits.bedtime = Some(aizome_chanoma::rules::Bedtime { from: 19 * 60 + 30, until: 7 * 60 });
    });
    let clock = ManualClock::at(2026, 10, 31, 20, 15);
    let mut h = harness(config(dirs, cores, clock));
    assert_eq!(h.program().screen, Screen::Closed);
    shot(&mut h, "13-bedtime");
}

/// The settings' row labelled `label`, moved to with the arrows.
fn to_row(h: &mut Harness<Chanoma>, label: &str) {
    let page = h.program().grownups_page();
    let Some(target) = page.rows.iter().position(|r| !r.heading && r.label == label) else {
        panic!("no row {label:?} in {:?}", page.rows.iter().map(|r| &r.label).collect::<Vec<_>>());
    };
    for _ in 0..60 {
        let row = h.program().grownups.row;
        if row == target {
            return;
        }
        input(h, Input::Dir(if row < target { Dir::Down } else { Dir::Up }));
    }
    panic!("couldn't reach {label:?}");
}

/// The games that show, by key.
fn shown(h: &Harness<Chanoma>) -> Vec<String> {
    let mut v: Vec<String> = h.program().shown_games().map(|g| g.key.clone()).collect();
    v.sort();
    v
}

#[test]
fn a_big_collection_is_managed_a_system_at_a_time_and_found_on_a_drive() {
    let (dirs, cores) = household("collection", |_| {});
    let root = cores.parent().unwrap().to_path_buf();
    // A set as No-Intro names it: regions, a revision, a beta, a BIOS.
    for f in [
        "snes/Kirby (USA).sfc",
        "snes/Kirby (Europe).sfc",
        "snes/Kirby (Japan) (Rev 1).sfc",
        "snes/Kirby (USA) (Beta).sfc",
        "snes/[BIOS] Super Famicom (Japan).sfc",
        "gb/Tetris (World).gb",
    ] {
        std::fs::write(root.join("Games").join(f).tap_parent(), b"x").unwrap();
    }
    std::fs::write(cores.join("gambatte_libretro.so"), b"").unwrap();
    // A drive plugged in, with a collection on it and a backup beside it.
    let stick = root.join("media/Stick");
    for f in ["roms/snes/Zelda (USA).sfc", "roms/snes/Zelda (Europe).sfc", "backup/firmware.bin"] {
        std::fs::write(stick.join(f).tap_parent(), b"x").unwrap();
    }
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    // One of each game, no beta, no BIOS.
    assert_eq!(shown(&h), ["gb/gb/Tetris (World).gb", "snes/snes/Kirby (USA).sfc", "snes/snes/Test Quest (USA).sfc"]);

    // In: the PIN, Settings, Games.
    let shelves = h.program().home_view().shelves.len();
    for _ in 1..shelves {
        input(&mut h, Input::Dir(Dir::Down));
    }
    input(&mut h, Input::Ok);
    type_pin(&mut h, PIN);
    until(&mut h, |a| a.is_grownup());
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::GrownUps);
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Dir(Dir::Right));

    // A whole system off, with one switch.
    to_row(&mut h, "Systems");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().grownups_page().title, "Games › Systems");
    to_row(&mut h, "Game Boy");
    input(&mut h, Input::Ok);
    assert!(!shown(&h).iter().any(|k| k.starts_with("gb/")));
    shot(&mut h, "16-systems");
    input(&mut h, Input::Back);
    assert_eq!(h.program().grownups_page().rows[h.program().grownups.row].label, "Systems");

    // Every region, then the beta too; then one of each again.
    to_row(&mut h, "One of each game");
    input(&mut h, Input::Ok);
    assert_eq!(shown(&h).iter().filter(|k| k.contains("Kirby")).count(), 3);
    to_row(&mut h, "Hide demos, betas and prototypes");
    input(&mut h, Input::Ok);
    assert_eq!(shown(&h).iter().filter(|k| k.contains("Kirby")).count(), 4);
    assert!(!shown(&h).iter().any(|k| k.contains("BIOS")), "a BIOS is never a game");
    input(&mut h, Input::Ok);
    to_row(&mut h, "One of each game");
    input(&mut h, Input::Ok);

    // A system's games for kids: all, none, and down the list a letter at
    // a time.
    to_row(&mut h, "Super Nintendo");
    input(&mut h, Input::Ok);
    to_row(&mut h, "Let kids play all 2");
    input(&mut h, Input::Ok);
    let allowed = |h: &Harness<Chanoma>, key: &str| h.program().settings.game_allowed(key);
    assert!(allowed(&h, "snes/snes/Kirby (USA).sfc") && allowed(&h, "snes/snes/Test Quest (USA).sfc"));
    shot(&mut h, "17-system-games");
    to_row(&mut h, "Keep all 2 from kids");
    input(&mut h, Input::Ok);
    assert!(!allowed(&h, "snes/snes/Kirby (USA).sfc") && !allowed(&h, "snes/snes/Test Quest (USA).sfc"));
    to_row(&mut h, "Kirby");
    input(&mut h, Input::Next);
    assert_eq!(h.program().grownups_page().rows[h.program().grownups.row].label, "Test Quest");
    input(&mut h, Input::Prev);
    assert_eq!(h.program().grownups_page().rows[h.program().grownups.row].label, "Kirby");
    input(&mut h, Input::Back);

    // Over to Folders; every drive searched for games: its SNES folder,
    // counted where it's named, and not the backup's stray .bin; switched
    // on, its games join.
    to_row(&mut h, "Your folders");
    input(&mut h, Input::Ok);
    to_row(&mut h, "Search every drive for games");
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.finding.as_ref().is_some_and(|f| !f.running));
    let page = h.program().grownups_page();
    assert_eq!(page.title, "Folders › Games on your drives");
    let stick_row = page.rows.iter().position(|r| r.heading && r.label == "Stick").expect("the drive");
    let snes = &page.rows[stick_row + 1];
    assert_eq!((snes.label.as_str(), snes.detail.as_str()), ("Super Nintendo", "2 games in roms › snes"));
    assert_eq!(page.rows.iter().filter(|r| !r.heading).count(), 1, "{:?}", page.rows);
    shot(&mut h, "18-found-on-drives");
    to_row(&mut h, "Super Nintendo");
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.shown_games().any(|g| g.title == "Zelda"));
    assert_eq!(h.program().shown_games().filter(|g| g.title == "Zelda").count(), 1, "one of each");
}

#[test]
fn starting_shows_chanomas_name_until_home_has_its_games() {
    let (dirs, cores) = household("splash", |_| {});
    // The SNES's games' database a pipe: the look at the folders waits to
    // read it, holding the start where the test can see it.
    let metadata = cores.parent().unwrap().join("metadata");
    std::fs::create_dir_all(&metadata).unwrap();
    let pipe = metadata.join("Nintendo - Super Nintendo Entertainment System.rdb");
    let c = std::ffi::CString::new(pipe.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "a pipe");
    // A start like every one after the first: the index knows the games.
    let games = cores.parent().unwrap().join("Games");
    dirs.open_index().refresh(&games, &aizome_index::Refresh::default()).unwrap();
    let mut config = config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0));
    config.metadata = Some(metadata);
    let mut h = Harness::new(Chanoma::new(config));
    let w = h.window();
    h.resize(w, Size::new(1920.0, 1080.0));

    // The name from the first frame, and nothing to press yet.
    assert!(h.program().splash.is_some());
    assert_eq!(h.program().splash_message().body, "Getting your games ready");
    let focus = h.program().focus;
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    assert_eq!((h.program().screen.clone(), h.program().focus), (Screen::Home, focus));
    assert!(h.program().splash.is_some());
    shot(&mut h, "38-starting");

    // The database read (an empty one): the games, and Home.
    std::fs::write(&pipe, b"").unwrap();
    until(&mut h, |a| a.splash.is_none());
    assert!(h.program().shown_games().any(|g| g.title == "Test Quest"));
    assert_eq!(h.program().screen, Screen::Home);
}

/// The confirm button's word on the settings' hints, when it has one.
fn ok_hint(h: &Harness<Chanoma>) -> Option<String> {
    let mut hints = h.program().grownups_hints();
    (hints.len() == 2).then(|| hints.remove(0).1)
}

/// Into a section's rows, from wherever the settings' focus is.
fn to_section(h: &mut Harness<Chanoma>, s: usize) {
    while h.program().grownups.in_list {
        input(h, Input::Back);
    }
    while h.program().grownups.section != s {
        input(h, Input::Dir(if h.program().grownups.section < s { Dir::Down } else { Dir::Up }));
    }
    input(h, Input::Dir(Dir::Right));
}

/// The row the settings' focus is on.
fn row_on(h: &Harness<Chanoma>) -> aizome_chanoma::ui::settings::Row {
    h.program().grownups_page().rows[h.program().grownups.row].clone()
}

#[test]
fn every_settings_row_says_what_pressing_it_does() {
    use aizome_chanoma::app::grownups::{FOLDERS, SECTIONS};
    let (dirs, cores) = household("rows", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    into_settings(&mut h);
    assert_eq!(ok_hint(&h).as_deref(), Some("Choose"));
    // Down the sections: building each one's rows checks that a chevron
    // opens a page and nothing else has one.
    for s in 1..SECTIONS.len() {
        input(&mut h, Input::Dir(Dir::Down));
        assert_eq!(h.program().grownups.section, s);
    }

    // Time: a choice is changed, more time is added.
    to_section(&mut h, 0);
    to_row(&mut h, "Monday to Friday");
    assert_eq!(ok_hint(&h).as_deref(), Some("Change"));
    to_row(&mut h, "15 more minutes today");
    assert_eq!(row_on(&h).value, Value::Do(Do::Add));
    assert_eq!(ok_hint(&h).as_deref(), Some("Add"));
    to_row(&mut h, "Watched and played");
    assert_eq!(ok_hint(&h), None, "a note does nothing");
    shot(&mut h, "34-rows-time");

    // Watch: a service that needs an account says what it has for kids.
    // Live television has no kids' profile to choose, so it doesn't say
    // to choose one.
    to_section(&mut h, 1);
    to_row(&mut h, "Peacock");
    assert_eq!(row_on(&h).detail, "Needs an account; choose a kids' profile in it");
    to_row(&mut h, "YouTube TV");
    assert_eq!(row_on(&h).detail, "Needs an account; set its ratings filter in it, on this computer");
    to_row(&mut h, "Fubo");
    assert_eq!(row_on(&h).detail, "Needs an account; has no kids' profile, so kids see all of it");
    shot(&mut h, "34-rows-watch");

    // Games: a page opened with right, the way its chevron points, and
    // left back to its row.
    to_section(&mut h, 2);
    to_row(&mut h, "Systems");
    assert_eq!(row_on(&h).value, Value::Open("1 of 1".into()));
    assert_eq!(ok_hint(&h).as_deref(), Some("Open"));
    shot(&mut h, "35-rows-games");
    input(&mut h, Input::Dir(Dir::Right));
    assert_eq!(h.program().grownups_page().title, "Games › Systems");
    input(&mut h, Input::Dir(Dir::Left));
    assert_eq!(row_on(&h).label, "Systems");
    to_row(&mut h, "Look again");
    assert_eq!(row_on(&h).value, Value::Do(Do::LookAgain));
    assert_eq!(ok_hint(&h).as_deref(), Some("Look again"));
    // An action isn't done by right: only the confirm button does it.
    to_row(&mut h, "Super Nintendo");
    input(&mut h, Input::Dir(Dir::Right));
    assert_eq!(h.program().grownups_page().title, "Games › Super NES");
    to_row(&mut h, "Keep all 1 from kids");
    assert_eq!(row_on(&h).value, Value::Do(Do::KeepFromKids));
    assert_eq!(ok_hint(&h).as_deref(), Some("Keep from kids"));
    input(&mut h, Input::Dir(Dir::Right));
    assert!(h.program().settings.game_allowed("snes/snes/Test Quest (USA).sfc"), "not kept from kids by right");
    assert_eq!(row_on(&h).label, "Keep all 1 from kids");
    to_row(&mut h, "Test Quest");
    assert_eq!(ok_hint(&h).as_deref(), Some("Turn off"));
    to_row(&mut h, "Let kids play all 1");
    assert_eq!(ok_hint(&h).as_deref(), Some("Allow"));
    shot(&mut h, "36-rows-system");
    input(&mut h, Input::Back);

    // Over to Folders from Games' row, and Back back to it.
    to_row(&mut h, "Your folders");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().grownups.section, FOLDERS);
    assert!(h.program().grownups.in_list);
    to_row(&mut h, "Add a folder…");
    assert_eq!(row_on(&h).value, Value::Do(Do::Add));
    to_row(&mut h, "Search every drive for games");
    assert_eq!(row_on(&h).value, Value::Open(String::new()));
    shot(&mut h, "37-rows-folders");
    input(&mut h, Input::Back);
    assert_eq!((h.program().grownups.section, row_on(&h).label.as_str()), (2, "Your folders"));
    assert!(h.program().grownups.in_list);
    // From there Back goes out to the sections, as it does from any list.
    input(&mut h, Input::Back);
    assert!(!h.program().grownups.in_list);

    // Chanoma: LG TV (LAN) opens its sub-page; the way out says so; HDMI-CEC
    // toggle switches; the version is only a note.
    to_section(&mut h, SECTIONS.len() - 1);
    to_row(&mut h, "LG TV (LAN)");
    assert_eq!(row_on(&h).value, Value::Open("Not set up".into()));
    assert_eq!(ok_hint(&h).as_deref(), Some("Open"));
    input(&mut h, Input::Dir(Dir::Right));
    assert_eq!(h.program().grownups_page().title, "Chanoma › LG TV (LAN)");
    to_row(&mut h, "Find LG TV on network");
    assert_eq!(row_on(&h).value, Value::Do(Do::FindTv));
    assert_eq!(ok_hint(&h).as_deref(), Some("Find"));
    to_row(&mut h, "Enter TV IP address…");
    assert_eq!(row_on(&h).value, Value::Do(Do::EnterIp));
    assert_eq!(ok_hint(&h).as_deref(), Some("Enter"));
    input(&mut h, Input::Dir(Dir::Left));
    assert_eq!(row_on(&h).label, "LG TV (LAN)");
    to_row(&mut h, "Leave Chanoma");
    assert_eq!(ok_hint(&h).as_deref(), Some("Leave"));
    to_row(&mut h, "Wake TV with HDMI-CEC");
    assert_eq!(ok_hint(&h).as_deref(), Some("Turn off"));
    to_row(&mut h, "Version");
    assert_eq!(ok_hint(&h), None);
}

/// A file's folder made, for writing it.
trait TapParent {
    fn tap_parent(self) -> Self;
}

impl TapParent for PathBuf {
    fn tap_parent(self) -> PathBuf {
        std::fs::create_dir_all(self.parent().unwrap()).unwrap();
        self
    }
}

/// A zip of `files`, stored, as a ROM set's are (deflated ones are tested
/// beside the reader).
fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let (mut out, mut dir) = (Vec::new(), Vec::new());
    for (name, data) in files {
        let crc = crc32fast::hash(data);
        let (n, len) = (name.len() as u16, data.len() as u32);
        let offset = out.len() as u32;
        out.extend(0x0403_4b50u32.to_le_bytes());
        out.extend([20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        out.extend(crc.to_le_bytes());
        out.extend(len.to_le_bytes());
        out.extend(len.to_le_bytes());
        out.extend(n.to_le_bytes());
        out.extend([0, 0]);
        out.extend(name.as_bytes());
        out.extend(*data);
        dir.extend(0x0201_4b50u32.to_le_bytes());
        dir.extend([20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        dir.extend(crc.to_le_bytes());
        dir.extend(len.to_le_bytes());
        dir.extend(len.to_le_bytes());
        dir.extend(n.to_le_bytes());
        dir.extend([0; 12]);
        dir.extend(offset.to_le_bytes());
        dir.extend(name.as_bytes());
    }
    let (at, count) = (out.len() as u32, files.len() as u16);
    out.extend(&dir);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0; 4]);
    out.extend(count.to_le_bytes());
    out.extend(count.to_le_bytes());
    out.extend((dir.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0, 0]);
    out
}

/// A RetroArch database of games: each a name, a year, a genre, how many
/// play, and a CRC.
fn database(games: &[(&str, u16, &str, u8, u32)]) -> Vec<u8> {
    let mut out = b"RARCHDB\0".to_vec();
    out.extend([0; 8]);
    let text = |out: &mut Vec<u8>, s: &[u8], tag: u8| {
        out.extend([tag, s.len() as u8]);
        out.extend(s);
    };
    for (name, year, genre, users, crc) in games {
        out.push(0x85);
        text(&mut out, b"name", 0xd9);
        text(&mut out, name.as_bytes(), 0xd9);
        text(&mut out, b"releaseyear", 0xd9);
        out.push(0xcd);
        out.extend(year.to_be_bytes());
        text(&mut out, b"genre", 0xd9);
        text(&mut out, genre.as_bytes(), 0xd9);
        text(&mut out, b"users", 0xd9);
        out.push(*users);
        text(&mut out, b"crc", 0xd9);
        text(&mut out, &crc.to_be_bytes(), 0xc4);
    }
    out.push(0xc0);
    out
}

#[test]
fn games_say_what_the_databases_know_and_two_controllers_bring_their_games() {
    let _core = core_lock();
    // Beside Test Quest: a zipped game, as sets come, and a file renamed
    // out of the set's naming, found by its CRC.
    let (dirs, cores) = household("known", |s| {
        s.games_allowed.insert("snes/snes/Contra III - The Alien Wars (USA).zip".into());
        s.games_allowed.insert("snes/snes/mystery.sfc".into());
    });
    let root = cores.parent().unwrap().to_path_buf();
    let snes = root.join("Games/snes");
    let contra: &[u8] = b"CHANOMA contra";
    std::fs::write(
        snes.join("Contra III - The Alien Wars (USA).zip"),
        zip_of(&[("readme.txt", b"hi"), ("Contra III - The Alien Wars (USA).sfc", contra)]),
    )
    .unwrap();
    let mario: &[u8] = b"CHANOMA mario";
    std::fs::write(snes.join("mystery.sfc"), mario).unwrap();
    let metadata = root.join("metadata");
    std::fs::create_dir_all(&metadata).unwrap();
    std::fs::write(
        metadata.join("Nintendo - Super Nintendo Entertainment System.rdb"),
        database(&[
            ("Test Quest (USA)", 1994, "Action", 1, 1),
            ("Contra III - The Alien Wars (USA)", 1992, "Shooter", 2, crc32fast::hash(contra)),
            ("Super Mario World (USA)", 1990, "Platform", 2, crc32fast::hash(mario)),
        ]),
    )
    .unwrap();
    let mut config = config(dirs.clone(), cores, ManualClock::at(2026, 11, 2, 17, 0));
    config.metadata = Some(metadata);
    let mut h = harness(config);
    let info = |h: &Harness<Chanoma>, title: &str| {
        let g = h.program().library.games.iter().find(|g| g.title == title).unwrap_or_else(|| panic!("{title}"));
        g.info.as_ref().map(aizome_chanoma::metadata::Info::summary).unwrap_or_default()
    };
    // By name, zipped or not; renamed, by what's in it.
    assert_eq!(info(&h, "Test Quest"), "1994 · Action · 1 player");
    assert_eq!(info(&h, "Contra III - The Alien Wars"), "1992 · Shooter · 2 players");
    assert_eq!(info(&h, "mystery"), "1990 · Platform · 2 players");
    let titles = |h: &Harness<Chanoma>| -> Vec<String> {
        h.program().home_view().shelves.into_iter().map(|s| s.title).collect::<Vec<_>>()
    };
    assert!(!titles(&h).iter().any(|t| t.starts_with("For ")), "{:?}", titles(&h));
    // On Games, a second controller: the games for two come before it,
    // and the focus stays on Games.
    input(&mut h, Input::Dir(Dir::Down));
    let on = |h: &Harness<Chanoma>| titles(h)[h.program().focus.row].clone();
    assert_eq!(on(&h), "Games");
    let second = PadInfo {
        id: 2,
        slot: 1,
        name: "Pro Controller".into(),
        family: Family::Nintendo,
        bluetooth: true,
        guid: String::new(),
        uniq: String::new(),
        battery: Some((60, false)),
        source: aizome_chanoma::pad::mapping::Source::Database,
        rumble: true,
        buttons: aizome_chanoma::pad::Button::all_bits(),
    };
    h.send(Msg::Pad(PadEvent::Connected(second)));
    assert_eq!(on(&h), "Games", "{:?}", titles(&h));
    let home = h.program().home_view();
    let together = home.shelves.iter().find(|s| s.title == "For 2 players").expect("the games for two");
    let names: Vec<&str> = together.tiles.iter().map(|t| t.label.as_str()).collect();
    assert_eq!(names, ["Contra III - The Alien Wars", "mystery"]);
    assert_eq!(together.tiles[0].more, "1992 · Shooter · 2 players");
    input(&mut h, Input::Dir(Dir::Up));
    shot(&mut h, "19-for-two-players");
    // The zipped game plays: unpacked for the core, which gets its bytes.
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.screen == Screen::Playing);
    let start = Instant::now();
    while !LOADED.load(Ordering::SeqCst) {
        assert!(start.elapsed() < Duration::from_secs(10), "the zipped game didn't load");
        std::thread::sleep(Duration::from_millis(10));
    }
    let unpacked = dirs.unzipped().join(format!("{:08x}", crc32fast::hash(contra)));
    assert_eq!(std::fs::read(unpacked.join("Contra III - The Alien Wars (USA).sfc")).unwrap(), contra);
    press(&mut h, Button::Guide);
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::Home);
    // The second controller gone: so is the shelf, and the focus stays.
    h.send(Msg::Pad(PadEvent::Disconnected { id: 2, slot: 1 }));
    assert!(!titles(&h).iter().any(|t| t.starts_with("For ")), "{:?}", titles(&h));
}

#[test]
fn a_folder_is_added_with_the_controller_alone() {
    use aizome_chanoma::ui::picker::{Body, Choice};
    let (dirs, cores) = household("picker", |_| {});
    let root = cores.parent().unwrap().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(home.join("ROMs/Super Nintendo")).unwrap();
    std::fs::write(home.join("ROMs/Super Nintendo/Pocket Quest (USA).sfc"), b"CHANOMA test game").unwrap();
    std::fs::create_dir_all(home.join("ROMs/.cache")).unwrap();
    std::fs::create_dir_all(home.join("Videos")).unwrap();
    // A drive with a collection (a game's clip beside it, and a film) and
    // a backup.
    let stick = root.join("media/STICK");
    for f in [
        "roms/snes/Stick Game.sfc",
        "roms/snes/videos/Stick Game.mp4",
        "roms/gba/Pocket.gba",
        "roms/Holiday.mp4",
        "backup/old/notes.txt",
    ] {
        std::fs::write(stick.join(f).tap_parent(), b"CHANOMA test game").unwrap();
    }
    // Its pictures, as Batocera's scraper keeps them and its list says.
    image::RgbaImage::new(2, 2).save(stick.join("roms/snes/images/Stick Game-thumb.png").tap_parent()).unwrap();
    std::fs::write(
        stick.join("roms/snes/gamelist.xml"),
        "<gameList><game><path>./Stick Game.sfc</path><thumbnail>./images/Stick Game-thumb.png</thumbnail></game></gameList>",
    )
    .unwrap();
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));

    // In: the grown-ups' door, the PIN, then Settings.
    let shelves = h.program().home_view().shelves.len();
    for _ in 1..shelves {
        input(&mut h, Input::Dir(Dir::Down));
    }
    input(&mut h, Input::Ok);
    type_pin(&mut h, PIN);
    until(&mut h, |a| a.is_grownup());
    let f = h.program().focus;
    assert_eq!(h.program().home_view().shelves[f.row].tiles[f.col].label, "Settings");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::GrownUps);
    // Folders, into its rows: the household's folder, then adding one.
    for _ in 0..4 {
        input(&mut h, Input::Dir(Dir::Down));
    }
    input(&mut h, Input::Dir(Dir::Right));
    let focused = |a: &Chanoma| a.grownups_page().rows[a.grownups.row].label.clone();
    assert_eq!(focused(h.program()), "Games");
    to_row(&mut h, "Add a folder…");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::Folders);

    // It opens on what looks like a collection, found from two levels of
    // home and the drive: the stick's roms first (more systems).
    until(&mut h, |a| a.picker.as_ref().is_some_and(|p| p.suggested.is_some()));
    let view = h.program().picker_view();
    let places: Vec<&str> = view.places.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(places, ["Suggested", "Home", "ROMs", "Videos", "STICK", "This computer"]);
    let Body::Suggested(rows) = &view.body else { panic!("{:?}", view.body) };
    let rows: Vec<(&str, &str)> = rows.iter().map(|(n, w)| (n.as_str(), w.as_str())).collect();
    assert_eq!(
        rows,
        [
            ("roms", "On STICK · Folders for 2 systems: Game Boy Advance, Super NES · 1 video"),
            ("ROMs", "In your home folder · A folder for Super NES"),
        ]
    );
    assert_eq!(h.program().focus, aizome_chanoma::ui::Focus { row: 0, col: 1 });
    shot(&mut h, "14-add-a-folder");

    // One press adds it, back where it was opened; then it's looked
    // through: its games and its film, not its game's clip.
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::GrownUps);
    assert!(h.program().settings.folders.contains(&stick.join("roms")));
    assert_eq!(focused(h.program()), "Add a folder…", "back where it was, not on the folder added");
    until(&mut h, |a| a.library.held.iter().any(|x| x.folder == stick.join("roms") && x.films == 1));
    let stick_game = h.program().library.games.iter().find(|g| g.title == "Stick Game").cloned().expect("its game");
    assert!(
        stick_game.art.as_ref().is_some_and(|a| a.ends_with("images/Stick Game-thumb.png")),
        "{:?}",
        stick_game.art
    );
    assert!(!h.program().library.shelves.iter().any(|s| s.title == "Stick Game"), "a game's clip isn't a film");
    let page = h.program().grownups_page();
    let row = page.rows.iter().find(|r| r.label == "roms").expect("the folder's row");
    assert_eq!(row.detail, "On STICK · 1 game for 1 system, and 1 without a game player here · 1 film");
    shot(&mut h, "15-folders");

    // Again: the stick's roms isn't suggested now. Over to the places,
    // home, and into ROMs: what's in each folder, from one listing.
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.picker.as_ref().is_some_and(|p| p.suggested.is_some()));
    let Body::Suggested(rows) = h.program().picker_view().body else { panic!() };
    assert_eq!(rows.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["ROMs"]);
    let read = |a: &Chanoma| a.picker.as_ref().is_some_and(|p| p.listing.is_some() && p.inside.is_some());
    input(&mut h, Input::Dir(Dir::Left));
    input(&mut h, Input::Dir(Dir::Down));
    until(&mut h, read);
    let view = h.program().picker_view();
    assert_eq!(view.crumbs, ["Home"]);
    let Body::Folders(rows) = &view.body else { panic!("{:?}", view.body) };
    assert_eq!(rows.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["ROMs", "Videos"]);
    assert_eq!(rows[0].1, "A folder for Super NES");
    input(&mut h, Input::Dir(Dir::Right));
    assert_eq!(h.program().focus, aizome_chanoma::ui::Focus { row: 1, col: 1 });
    input(&mut h, Input::Ok);
    until(&mut h, read);
    let view = h.program().picker_view();
    assert_eq!(view.crumbs, ["Home", "ROMs"]);
    assert_eq!(
        (view.choice.clone(), view.found.clone()),
        (Choice::Add, Some(("A folder for Super NES".to_owned(), true)))
    );
    let Body::Folders(rows) = &view.body else { panic!("{:?}", view.body) };
    assert_eq!(rows, &[("Super Nintendo".to_owned(), "1 game".to_owned())], "the hidden folder isn't shown");
    shot(&mut h, "14b-add-a-folder-browsing");

    // Back goes up, the focus on the folder left.
    input(&mut h, Input::Back);
    until(&mut h, read);
    let p = h.program().picker.as_ref().unwrap();
    assert_eq!((p.dir.clone(), p.row), (home.clone(), 1));

    // The stick: its roms is one of the folders, and its snes part of it,
    // so neither is added again.
    input(&mut h, Input::Dir(Dir::Left));
    for _ in 0..3 {
        input(&mut h, Input::Dir(Dir::Down));
    }
    until(&mut h, read);
    let view = h.program().picker_view();
    assert_eq!(view.crumbs, ["STICK"]);
    let Body::Folders(rows) = &view.body else { panic!("{:?}", view.body) };
    assert!(rows[1].1.starts_with("Added · "), "{rows:?}");
    input(&mut h, Input::Dir(Dir::Right));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    until(&mut h, read);
    assert_eq!(h.program().picker_view().choice, Choice::Already);
    press(&mut h, Button::North);
    assert_eq!(h.program().screen, Screen::Folders, "nothing to add: the picker stays");
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    until(&mut h, read);
    assert_eq!(h.program().picker_view().crumbs, ["STICK", "roms", "snes"]);
    assert_eq!(h.program().picker_view().choice, Choice::Inside("roms".into()));

    // Put away: nothing more added.
    input(&mut h, Input::Dir(Dir::Left));
    input(&mut h, Input::Back);
    assert_eq!(h.program().screen, Screen::GrownUps);
    assert_eq!(h.program().settings.folders.len(), 2);

    // A folder's page: removing it asks first, keeping it ready to press.
    to_row(&mut h, "roms");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().grownups_page().title, "Folders › roms");
    to_row(&mut h, "Remove roms");
    input(&mut h, Input::Ok);
    let Some(Modal::Menu { menu, kind: MenuKind::Remove(_) }) = &h.program().modal else { panic!("no question") };
    assert_eq!(
        (menu.title.as_str(), menu.items.clone()),
        ("Remove roms?", vec!["Keep it".to_owned(), "Remove it from Chanoma".to_owned()])
    );
    shot(&mut h, "15b-remove-a-folder");
    input(&mut h, Input::Ok);
    assert!(h.program().modal.is_none());
    assert_eq!(h.program().settings.folders.len(), 2, "kept");
    input(&mut h, Input::Ok);
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    assert_eq!(h.program().settings.folders.len(), 1, "removed");
    assert!(!h.program().settings.folders.contains(&stick.join("roms")));
}

/// From Home, the grown-ups' door and the PIN, to Settings.
fn into_settings(h: &mut Harness<Chanoma>) {
    let shelves = h.program().home_view().shelves.len();
    for _ in 1..shelves {
        input(h, Input::Dir(Dir::Down));
    }
    input(h, Input::Ok);
    type_pin(h, PIN);
    until(h, |a| a.is_grownup());
    input(h, Input::Ok);
    assert_eq!(h.program().screen, Screen::GrownUps);
}

#[test]
fn a_forgotten_pin_is_chosen_again_with_the_accounts_password() {
    let (dirs, cores) = household("forgot", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    // The grown-ups' door: the PIN pad offers *Forgot it?* on Start.
    let shelves = h.program().home_view().shelves.len();
    for _ in 1..shelves {
        input(&mut h, Input::Dir(Dir::Down));
    }
    input(&mut h, Input::Ok);
    assert!(matches!(h.program().modal, Some(Modal::Pin { .. })));
    press(&mut h, Button::Start);
    assert_eq!(h.program().screen, Screen::Reset);
    let view = h.program().reset_view();
    assert_eq!(view.title, "Forgot the PIN?");
    assert!(view.lines[0].contains("Ann (ann)"), "{:?}", view.lines);
    let k = h.program().reset_keyboard().expect("the keyboard");
    assert!(k.field.as_ref().is_some_and(|f| f.secret), "dots, not letters");

    // A wrong password: said so, and counted with wrong PINs.
    for c in "nope".chars() {
        input(&mut h, Input::Typed(c));
    }
    press(&mut h, Button::Start);
    until(&mut h, |a| a.reset.as_ref().is_some_and(|r| !r.checking));
    assert_eq!(h.program().reset_view().error.as_deref(), Some("That's not the password"));
    assert_eq!(h.program().reset.as_ref().unwrap().password, "", "not kept");
    // Typed on a real keyboard, a slip taken back with X.
    input(&mut h, Input::Typed('h'));
    input(&mut h, Input::Typed('x'));
    press(&mut h, Button::West);
    for c in "unter2".chars() {
        input(&mut h, Input::Typed(c));
    }
    assert_eq!(h.program().reset.as_ref().unwrap().password, "hunter2");
    shot(&mut h, "22-forgot-the-pin");
    press(&mut h, Button::Start);

    // Right: grown-up mode, and a new PIN to choose.
    until(&mut h, |a| matches!(&a.modal, Some(Modal::Pin { pin, .. }) if pin.new));
    assert!(h.program().is_grownup());
    for _ in 0..2 {
        type_pin(&mut h, "1357");
        press(&mut h, Button::South);
    }
    until(&mut h, |a| a.settings.pin.as_ref().is_some_and(|p| p.verify("1357")));
    assert_eq!(h.program().screen, Screen::Home);
}

#[test]
fn films_and_shows_are_kept_from_kids_one_by_one() {
    let videos = temp("films-kids-videos");
    for f in ["Bluey/Bluey S01E01.mkv", "Bluey/Bluey S01E02.mkv", "Totoro (1988).mp4"] {
        std::fs::write(videos.join(f).tap_parent(), b"x").unwrap();
    }
    let (dirs, cores) = household("films-kids", |s| s.video_folders = vec![videos.clone()]);
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    let titles = |a: &Chanoma| a.watchable().iter().map(|i| a.library.shelves[*i].title.clone()).collect::<Vec<_>>();
    assert!(titles(h.program()).is_empty(), "films and shows wait for approval, as games do");

    // Films and shows: approve Bluey, keep Totoro from kids.
    into_settings(&mut h);
    for _ in 0..3 {
        input(&mut h, Input::Dir(Dir::Down));
    }
    input(&mut h, Input::Dir(Dir::Right));
    to_row(&mut h, "Bluey");
    input(&mut h, Input::Ok);
    to_row(&mut h, "Totoro");
    input(&mut h, Input::Ok);
    input(&mut h, Input::Ok);
    let page = h.program().grownups_page();
    let row = page.rows.iter().find(|r| r.label == "Totoro").unwrap();
    assert_eq!(
        (row.value.clone(), row.detail.as_str()),
        (aizome_chanoma::ui::settings::Value::Switch(false), "A film")
    );
    let bluey = page.rows.iter().find(|r| r.label == "Bluey").unwrap();
    assert_eq!(bluey.detail, "A show of 2 episodes");
    // Allowing new ones and returning to approval must not silently
    // approve films that happened to be present. Explicit choices stay.
    to_row(&mut h, "New films and shows");
    input(&mut h, Input::Dir(Dir::Right));
    assert_eq!(h.program().settings.new_films, aizome_chanoma::rules::NewGames::Allow);
    std::fs::write(videos.join("Unreviewed.mp4"), b"x").unwrap();
    to_row(&mut h, "Look again");
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.library.shelves.iter().any(|s| s.title == "Unreviewed"));
    to_row(&mut h, "New films and shows");
    input(&mut h, Input::Dir(Dir::Right));
    assert_eq!(h.program().settings.new_films, aizome_chanoma::rules::NewGames::Ask);
    std::fs::write(videos.join("Up (2009).mp4"), b"x").unwrap();
    to_row(&mut h, "Look again");
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.library.shelves.iter().any(|s| s.title == "Up"));
    let page = h.program().grownups_page();
    let up = page.rows.iter().find(|r| r.label == "Up").unwrap();
    assert_eq!(up.badge.as_deref(), Some("New"));
    shot(&mut h, "23-films-for-kids");

    // The kids: Bluey, and nothing else; on Home too.
    h.program_mut().grownup = None;
    assert_eq!(titles(h.program()), ["Bluey"]);
    let home = h.program().home_view();
    let films = home.shelves.iter().find(|s| s.title == "Films and shows").expect("the shelf");
    assert_eq!(films.tiles.iter().map(|t| t.label.as_str()).collect::<Vec<_>>(), ["Bluey"]);
}

#[test]
fn films_cannot_be_opened_from_stale_episode_lists_after_locking() {
    let videos = temp("films-lock-videos");
    for f in ["Show/Show S01E01.mp4", "Show/Show S01E02.mp4"] {
        std::fs::copy(fixture("clip.mp4"), videos.join(f).tap_parent()).unwrap();
    }
    let (dirs, cores) = household("films-lock", |s| s.video_folders = vec![videos]);
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    until(&mut h, |a| a.library.shelves.len() == 1);
    h.program_mut().grownup = Some(Instant::now());
    let row = h.program().home_view().shelves.iter().position(|s| s.title == "Films and shows").unwrap();
    h.program_mut().focus.row = row;
    h.program_mut().focus.col = 0;
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::Episodes(0));

    // Idle relocking on the episodes screen returns to kids' Home.
    h.program_mut().grownup = Some(Instant::now() - Duration::from_secs(16 * 60));
    h.send(Msg::Tick);
    assert!(!h.program().is_grownup());
    assert_eq!(h.program().screen, Screen::Home);

    // Even a stale episode action cannot start playback. Approving its
    // show allows exactly the same action, through the real player.
    h.program_mut().screen = Screen::Episodes(0);
    h.program_mut().focus.col = 0;
    input(&mut h, Input::Ok);
    assert!(h.program().film.is_none());
    let key = h.program().library.shelves[0].key.clone();
    h.program_mut().settings.films_allowed.insert(key);
    input(&mut h, Input::Ok);
    until(&mut h, |a| a.screen == Screen::Film && a.film.as_ref().is_some_and(|f| f.info.is_some()));
    h.program_mut().shutdown();
}

#[test]
fn drive_changes_keep_episode_pages_search_and_playback_on_the_same_show() {
    let videos = temp("shelf-reconnect-videos");
    for name in ["A", "B", "C"] {
        for episode in ["S01E01", "S01E02"] {
            std::fs::copy(fixture("clip.mp4"), videos.join(format!("{name}/{name} {episode}.mp4")).tap_parent())
                .unwrap();
        }
    }
    let (dirs, cores) = household("shelf-reconnect", |s| s.video_folders = vec![videos]);
    let mut h = harness(config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0)));
    let all = h.program().library.clone();
    assert_eq!(all.shelves.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["A", "B", "C"]);
    h.program_mut().settings.films_allowed.insert(all.shelves[1].key.clone());
    let generation = h.program().scan_generation;
    let mut without_a = all.clone();
    Arc::make_mut(&mut without_a).shelves.remove(0);
    let mut only_c = without_a.clone();
    Arc::make_mut(&mut only_c).shelves.remove(0);

    h.program_mut().screen = Screen::Episodes(1);
    h.send(Msg::Scanned(generation, without_a.clone(), true));
    assert_eq!(h.program().screen, Screen::Episodes(0), "B moved; C is off limits");
    input(&mut h, Input::Alt);
    h.send(Msg::Scanned(generation, all.clone(), true));
    input(&mut h, Input::Back);
    assert_eq!(h.program().screen, Screen::Episodes(1), "search returns to B");
    h.send(Msg::Scanned(generation, only_c.clone(), true));
    assert_eq!(h.program().screen, Screen::Episodes(usize::MAX), "B is gone");
    assert!(h.program().episodes_view(usize::MAX).tiles.is_empty());

    h.send(Msg::Scanned(generation, all.clone(), true));
    h.program_mut().screen = Screen::Episodes(1);
    input(&mut h, Input::Ok);
    assert_eq!(h.program().film.as_ref().unwrap().shelf, Some(1));
    h.send(Msg::Scanned(generation, without_a, true));
    assert_eq!(h.program().film.as_ref().unwrap().shelf, Some(0), "Next still follows the playing episode");
    h.send(Msg::Scanned(generation, only_c, true));
    assert_eq!(h.program().film.as_ref().unwrap().shelf, None);
    h.program_mut().shutdown();
}

#[test]
fn search_finds_what_names_start_with_and_only_what_kids_may_open() {
    let (dirs, cores) = household("search", |_| {});
    let root = cores.parent().unwrap().to_path_buf();
    std::fs::write(root.join("Games/snes/Kirby Super Star (USA).sfc"), b"x").unwrap();
    std::fs::write(root.join("Games/n64/Kirby 64 - The Crystal Shards (USA).z64").tap_parent(), b"x").unwrap();
    std::fs::write(cores.join("mupen64plus_next_libretro.so"), b"").unwrap();
    let videos = root.join("Videos");
    std::fs::write(videos.join("Kirby Right Back at Ya (2001).mp4").tap_parent(), b"x").unwrap();
    let settings = dirs.settings();
    let mut s: Settings = aizome_chanoma::store::read(&settings);
    s.video_folders = vec![videos];
    s.new_films = aizome_chanoma::rules::NewGames::Allow;
    aizome_chanoma::store::write(&settings, &s).unwrap();
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    until(&mut h, |a| a.library.shelves.len() == 1);
    let hits = |a: &Chanoma| a.search_view().tiles.iter().map(|t| t.label.clone()).collect::<Vec<_>>();

    // A kid types on a keyboard at Home: search, with what's typed.
    input(&mut h, Input::Typed('k'));
    assert_eq!(h.program().screen, Screen::Search);
    input(&mut h, Input::Typed('i'));
    assert_eq!(hits(h.program()), ["Kirby Right Back at Ya"], "Kirby Super Star isn't theirs");
    // Back puts the keyboard away; Back again goes home.
    input(&mut h, Input::Back);
    assert!(h.program().search.as_ref().is_some_and(|s| s.keys.is_none()));
    input(&mut h, Input::Back);
    assert_eq!(h.program().screen, Screen::Home);

    // A grown-up, with the controller: Y opens it, the keyboard's keys
    // type (from its first letter, q), X takes one back.
    h.program_mut().grownup = Some(Instant::now());
    press(&mut h, Button::North);
    assert_eq!(h.program().screen, Screen::Search);
    press(&mut h, Button::South);
    assert_eq!(h.program().search.as_ref().unwrap().query, "q");
    press(&mut h, Button::West);
    for c in "super st".chars() {
        input(&mut h, Input::Typed(c));
    }
    assert_eq!(hits(h.program()), ["Kirby Super Star"]);
    input(&mut h, Input::Erase);
    for _ in 0.."super s".len() {
        input(&mut h, Input::Erase);
    }
    for c in "snes test".chars() {
        input(&mut h, Input::Typed(c));
    }
    assert_eq!(hits(h.program()), ["Test Quest"], "by the system's name too");
    shot(&mut h, "21-search");
    // Start shows the results alone; up from them, typing again.
    press(&mut h, Button::Start);
    assert!(h.program().search.as_ref().is_some_and(|s| s.keys.is_none()));
    shot(&mut h, "21b-search-results");
    input(&mut h, Input::Dir(Dir::Up));
    assert!(h.program().search.as_ref().is_some_and(|s| s.keys.is_some()));

    // Games search keeps the game's tab and never returns a film with
    // the same name. Both opening with Y and typing use that scope.
    input(&mut h, Input::Back);
    input(&mut h, Input::Back);
    h.program_mut().screen = Screen::Games;
    h.program_mut().games_tab = 1;
    press(&mut h, Button::North);
    assert_eq!(h.program().search_keyboard().unwrap().field.unwrap().label, "Search games");
    for c in "kirby".chars() {
        input(&mut h, Input::Typed(c));
    }
    assert_eq!(hits(h.program()), ["Kirby Super Star"]);
    input(&mut h, Input::Back);
    input(&mut h, Input::Back);
    assert_eq!(h.program().screen, Screen::Games);
    assert_eq!(h.program().games_tab, 1);
    input(&mut h, Input::Typed('k'));
    assert_eq!(hits(h.program()), ["Kirby Super Star"]);
    shot(&mut h, "21c-search-games");
    h.program_mut().grownup = None;
    assert!(hits(h.program()).is_empty(), "a search never bypasses kids' game permissions");

    // The films grid searches only films, with its scope visible, and
    // Back returns to the grid. Home continues to search both kinds.
    h.program_mut().screen = Screen::Episodes(usize::MAX);
    input(&mut h, Input::Typed('k'));
    assert_eq!(hits(h.program()), ["Kirby Right Back at Ya"]);
    assert_eq!(h.program().search_view().title, "Search films and shows");
    shot(&mut h, "21d-search-films");
    input(&mut h, Input::Back);
    input(&mut h, Input::Back);
    assert_eq!(h.program().screen, Screen::Episodes(usize::MAX));
    h.program_mut().screen = Screen::Home;
    h.program_mut().grownup = Some(Instant::now());
    input(&mut h, Input::Typed('k'));
    assert_eq!(hits(h.program()), ["Kirby 64 - The Crystal Shards", "Kirby Right Back at Ya", "Kirby Super Star"]);
    h.program_mut().settings.new_films = aizome_chanoma::rules::NewGames::Ask;
    h.program_mut().grownup = None;
    assert!(hits(h.program()).is_empty(), "unapproved games and films disappear together");
}

#[test]
fn the_tv_accounts_kids_may_log_out_and_a_forgotten_pin_is_a_grown_ups_to_forget() {
    // The TV account's Chanoma: kids' mode as ever, but leaving is
    // logging out, which kids may do; and its own password can't reset
    // the PIN (it may be none, or the PIN a kid logs in with).
    let (dirs, cores) = household("tv", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut cfg = config(dirs, cores, clock);
    cfg.tv = true;
    let mut h = harness(cfg);
    assert_eq!(h.program().screen, Screen::Home);
    assert!(!h.program().is_grownup());
    let more: Vec<String> =
        h.program().home_view().shelves.last().unwrap().tiles.iter().map(|t| t.label.clone()).collect();
    assert_eq!(more, ["Grown-ups", "Log Out"]);
    shot(&mut h, "30-tv-kids");
    // The grown-ups' PIN, forgotten: no sign-in here, but who can help.
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Ok);
    assert!(matches!(h.program().modal, Some(Modal::Pin { .. })));
    input(&mut h, Input::Menu);
    assert!(h.program().reset.is_none(), "no signing in with the TV account's password");
    assert!(
        matches!(&h.program().screen, Screen::Problem(t, b) if t == "Forgot the PIN?" && b.contains("Users & Groups"))
    );
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::Home);
    // Log Out: Chanoma ends, and with it the TV account's session.
    input(&mut h, Input::Dir(Dir::Right));
    input(&mut h, Input::Ok);
    assert!(h.platform.quit, "left");
}

fn outcome(name: &str, result: Result<&str, &str>) -> aizome_sys::disks::Outcome {
    aizome_sys::disks::Outcome {
        volume: aizome_sys::disks::Volume {
            block: format!("/org/freedesktop/UDisks2/block_devices/{name}"),
            name: name.into(),
            ..Default::default()
        },
        label: name.into(),
        uuid: format!("{name}-UUID"),
        result: result.map(Into::into).map_err(Into::into),
    }
}

fn toast(h: &Harness<Chanoma>) -> Option<&str> {
    h.program().toast.as_ref().map(|t| t.0.as_str())
}

#[test]
fn an_unmount_confirmation_expires_when_the_drive_leaves_or_grownup_mode_locks() {
    use aizome_chanoma::app::drives::MountedDrive;
    use aizome_chanoma::ui::menu::Menu;

    let (dirs, cores) = household("unmount-relock", |_| {});
    let mut h = harness(config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0)));
    into_settings(&mut h);
    // A confirmation opened for this mount before it disappeared.
    let dialog = Modal::Menu {
        menu: Menu::new("Unmount Games?", &["Keep mounted", "Unmount volume"]),
        kind: MenuKind::Unmount(MountedDrive {
            block: "sdb1".into(),
            uuid: "games-uuid".into(),
            at: "/run/media/ann/Games".into(),
            name: "Games".into(),
            drive_id: "usb-games".into(),
            mount_id: 42,
        }),
    };
    let folders = h.program().settings.folders.clone();
    h.program_mut().modal = Some(dialog.clone());
    h.program_mut().modal_focus = 1;
    input(&mut h, Input::Ok);
    assert_eq!(toast(&h), Some("That drive is no longer mounted there"));
    assert_eq!(h.program().settings.folders, folders);

    h.program_mut().modal = Some(dialog);
    h.program_mut().grownup = Some(Instant::now() - Duration::from_secs(16 * 60));
    h.send(Msg::Tick);
    assert_eq!(h.program().modal, None);
    assert_eq!(h.program().screen, Screen::Home);
}

#[test]
fn a_drive_that_wont_open_is_said_once_and_its_folder_comes_back_when_it_opens() {
    // Drives plugged in are opened as Chanoma starts and as they come
    // (UDisks; here what it answers). One that couldn't be opened is said
    // once: not again while it stays broken, nor at the next start. The
    // settings say which drive and why, and its folder's state, and try it
    // again; opened, its folder's games come.
    let (dirs, cores) = household("drives", |_| {});
    let stick = cores.parent().unwrap().join("media").join("MOVIES");
    let mut s: Settings = aizome_chanoma::store::read(&dirs.settings());
    s.folders.push(stick.clone());
    aizome_chanoma::store::write(&dirs.settings(), &s).unwrap();
    let start = |dirs: &Dirs| harness(config(dirs.clone(), cores.clone(), ManualClock::at(2026, 11, 5, 17, 0)));
    let mut h = start(&dirs);
    let broken = || Msg::Opened(vec![outcome("MOVIES", Err("Error mounting /dev/sdb1: wrong fs type"))]);
    h.send(broken());
    assert_eq!(toast(&h), Some("Couldn't open the drive MOVIES"));
    h.program_mut().toast = None;
    h.send(broken());
    assert_eq!(toast(&h), None, "said once");

    into_settings(&mut h);
    for _ in 0..4 {
        input(&mut h, Input::Dir(Dir::Down));
    }
    input(&mut h, Input::Dir(Dir::Right));
    let page = h.program().grownups_page();
    let folder = page
        .rows
        .iter()
        .find(|r| r.detail.contains("couldn't be opened") && r.value != Value::Do(Do::TryAgain))
        .expect("the folder");
    assert!(folder.detail.ends_with("Its drive, MOVIES, couldn't be opened"), "{}", folder.detail);
    let drive = page.rows.iter().find(|r| r.value == Value::Do(Do::TryAgain)).expect("the drive");
    assert_eq!(drive.detail, "Error mounting /dev/sdb1: wrong fs type");
    shot(&mut h, "31-drive-unopened");
    // Tried again (here UDisks isn't there to answer): the row goes until
    // it answers.
    let i = page.rows.iter().position(|r| r.value == Value::Do(Do::TryAgain)).unwrap();
    while h.program().grownups.row < i {
        input(&mut h, Input::Dir(Dir::Down));
    }
    assert_eq!(h.program().grownups.row, i);
    input(&mut h, Input::Ok);
    assert!(h.program().drives.unopened.is_empty());

    // The next start: still broken, not said again.
    drop(h);
    let mut h = start(&dirs);
    h.send(broken());
    assert_eq!(toast(&h), None, "said once, across starts");
    assert_eq!(h.program().drives.unopened.len(), 1);

    // Opened: its folder is read and its game comes; a later failure is
    // said again.
    std::fs::create_dir_all(stick.join("snes")).unwrap();
    std::fs::write(stick.join("snes/Stick Quest (USA).sfc"), b"CHANOMA test game").unwrap();
    h.send(Msg::Opened(vec![outcome("MOVIES", Ok(stick.to_str().unwrap()))]));
    assert!(h.program().drives.unopened.is_empty());
    until(&mut h, |a| a.library.games.iter().any(|g| g.title == "Stick Quest"));
    let held = h.program().library.held.iter().find(|x| x.folder == stick).cloned().expect("held");
    assert!(held.here);
    h.send(broken());
    assert_eq!(toast(&h), Some("Couldn't open the drive MOVIES"), "it opened since: said again");
}

#[test]
fn started_again_after_a_crash_it_says_what_happened_then_goes_home() {
    let (dirs, cores) = household("crashed", |_| {});
    let mut config = config(dirs, cores, ManualClock::at(2026, 11, 9, 1, 0));
    // What the watcher passes on after Flycast crashed playing a game.
    let what = aizome_chanoma::watch::told("Flycast\nCrazy Taxi\nsignal 011\n");
    config.after_crash = Some(what.clone());
    let mut h = harness(config);
    assert_eq!(h.program().screen, Screen::Problem("Chanoma started again".into(), what));
    shot(&mut h, "39-started-again");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::Home);
}

#[test]
fn changing_the_pin_asks_for_the_pin_there_is_and_kids_mode_takes_a_pad_left_open() {
    use aizome_chanoma::app::{AfterPin, PinState};
    let (dirs, cores) = household("change-pin", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    into_settings(&mut h);
    to_section(&mut h, 6);
    to_row(&mut h, "Change the PIN…");
    input(&mut h, Input::Ok);
    // The PIN there is comes first: grown-up mode left on isn't enough.
    let Some(aizome_chanoma::ui::Overlay::Pin(pad)) = h.program().overlay() else { panic!("no pad") };
    assert_eq!(pad.title, "The PIN you have");
    assert!(matches!(&h.program().modal, Some(Modal::Pin { pin, after: AfterPin::NewPin }) if !pin.new));
    // A wrong one counts as any wrong PIN, and no new PIN is asked for.
    type_pin(&mut h, "1111");
    until(&mut h, |a| matches!(&a.modal, Some(Modal::Pin { pin, .. }) if !pin.checking && pin.error.is_some()));
    assert_eq!(h.program().lockout.failures, 1);
    assert!(matches!(&h.program().modal, Some(Modal::Pin { pin, .. }) if !pin.new));
    type_pin(&mut h, PIN);
    until(&mut h, |a| matches!(&a.modal, Some(Modal::Pin { pin, .. }) if pin.new));
    assert!(h.program().is_grownup());

    // Left like that until grown-up mode locks itself, the pad goes with
    // it: a kid finding it up would choose the PIN.
    h.program_mut().grownup = Some(Instant::now() - Duration::from_secs(16 * 60));
    h.send(Msg::Tick);
    assert!(!h.program().is_grownup());
    assert_eq!(h.program().modal, None);
    assert_eq!(h.program().screen, Screen::Home);
    // One that came to show in kids' mode anyway chooses nothing.
    h.program_mut().modal =
        Some(Modal::Pin { pin: PinState { new: true, ..PinState::default() }, after: AfterPin::Settings });
    press(&mut h, button_of(1).expect("a digit"));
    assert_eq!(h.program().modal, None, "a new PIN isn't a kid's to choose");
    assert!(h.program().settings.pin.as_ref().is_some_and(|p| p.verify(PIN)));

    // A hash completing after its pad was dismissed leaves the old PIN in place.
    h.program_mut().grownup = Some(Instant::now());
    h.send(Msg::PinMade(0, 6, PinHash::new("913579", 10)));
    assert_eq!(h.program().settings.pin_length, Some(4));
    assert!(h.program().settings.pin.as_ref().unwrap().verify(PIN));
    h.program_mut().grownup = None;

    // A grown-up changes it: the PIN, then the new one twice.
    into_settings(&mut h);
    to_section(&mut h, 6);
    to_row(&mut h, "Change the PIN…");
    input(&mut h, Input::Ok);
    type_pin(&mut h, PIN);
    until(&mut h, |a| matches!(&a.modal, Some(Modal::Pin { pin, .. }) if pin.new));
    for _ in 0..2 {
        type_pin(&mut h, "135790");
        press(&mut h, Button::South);
    }
    until(&mut h, |a| a.settings.pin.as_ref().is_some_and(|p| p.verify("135790")));
    assert_eq!(h.program().settings.pin_length, Some(6));
    assert!(h.program().is_grownup());
    assert_eq!(h.program().screen, Screen::GrownUps);
    assert_eq!(h.program().lockout.failures, 0);
}

/// A new PIN that couldn't be written isn't the PIN: the pad says so and
/// takes it again, and nothing says it changed. The PIN the file has still
/// opens grown-up mode, here and after a restart. Other settings that
/// couldn't be written are said too.
#[test]
fn a_pin_that_couldnt_be_saved_is_not_the_pin() {
    let (dirs, cores) = household("pin-unsaved", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs.clone(), cores, clock));
    let said = |h: &Harness<Chanoma>| h.program().toast.as_ref().map(|(t, ..)| t.clone());
    let in_file = || aizome_chanoma::store::read::<Settings>(&dirs.settings());
    let choose = |h: &mut Harness<Chanoma>| {
        for _ in 0..2 {
            type_pin(h, "135790");
            press(h, Button::South);
        }
    };
    into_settings(&mut h);
    to_section(&mut h, 6);
    to_row(&mut h, "Change the PIN…");
    input(&mut h, Input::Ok);
    type_pin(&mut h, PIN);
    until(&mut h, |a| matches!(&a.modal, Some(Modal::Pin { pin, .. }) if pin.new));

    // The settings can't be written: the file they're written to before it
    // takes the old one's place can't be made (as with a full disk).
    let in_the_way = dirs.settings().with_file_name(".chanoma.json.tmp");
    std::fs::create_dir(&in_the_way).unwrap();
    choose(&mut h);
    until(&mut h, |a| matches!(&a.modal, Some(Modal::Pin { pin, .. }) if !pin.checking && pin.error.is_some()));
    let Some(aizome_chanoma::ui::Overlay::Pin(pad)) = h.program().overlay() else { panic!("no pad") };
    assert_eq!(pad.error.as_deref(), Some("It couldn't be saved. Try again"));
    assert_eq!(pad.title, "Choose a PIN", "the pad takes the new PIN again, from the start");
    assert_ne!(said(&h).as_deref(), Some("The PIN is changed"));
    for settings in [&h.program().settings, &in_file()] {
        assert!(settings.pin.as_ref().is_some_and(|p| p.verify(PIN)), "the PIN is the one there was");
        assert_eq!(settings.pin_length, Some(4));
    }

    // Writable again: the same pad takes it, and now it's changed.
    std::fs::remove_dir(&in_the_way).unwrap();
    choose(&mut h);
    until(&mut h, |a| a.modal.is_none());
    assert_eq!(said(&h).as_deref(), Some("The PIN is changed"));
    for settings in [&h.program().settings, &in_file()] {
        assert!(settings.pin.as_ref().is_some_and(|p| p.verify("135790")));
        assert_eq!(settings.pin_length, Some(6));
    }

    // Any other setting that couldn't be written holds for now, and the
    // grown-up is told it wasn't kept.
    std::fs::create_dir(&in_the_way).unwrap();
    let was = h.program().settings.one_of_each;
    to_section(&mut h, 2);
    to_row(&mut h, "One of each game");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().settings.one_of_each, !was);
    assert_eq!(in_file().one_of_each, was);
    assert_eq!(said(&h).as_deref(), Some("Chanoma couldn't save what changed"));
    std::fs::remove_dir(&in_the_way).unwrap();
}

/// Time played and wrong PINs fail to keep with the kids at the television:
/// a grown-up is told when one is next here.
#[test]
fn records_that_couldnt_be_kept_are_said_to_the_next_grown_up() {
    let (dirs, cores) = household("records-unsaved", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs.clone(), cores, clock));
    let said = |h: &Harness<Chanoma>| h.program().toast.as_ref().map(|(t, ..)| t.clone());
    std::fs::create_dir_all(&dirs.state).unwrap();
    let in_the_way = dirs.state.join(".usage.json.tmp");
    std::fs::create_dir(&in_the_way).unwrap();
    h.program_mut().usage.used += 60;
    h.program_mut().save_usage();
    h.send(Msg::Tick);
    assert_ne!(said(&h).as_deref(), Some("Chanoma couldn't save what changed"), "it isn't said to the kids");
    into_settings(&mut h);
    assert_eq!(said(&h).as_deref(), Some("Chanoma couldn't save what changed"));
    std::fs::remove_dir(&in_the_way).unwrap();
}

#[test]
fn the_more_time_menu_put_away_is_kids_mode_again_whichever_button_did_it() {
    let (dirs, cores) = household("time-menu", |s| {
        s.limits.daily[5] = Some(60);
    });
    let clock = ManualClock::at(2026, 10, 31, 15, 0);
    let mut h = harness(config(dirs, cores, clock));
    h.program_mut().usage.used = 60 * 60;
    h.send(Msg::Tick);
    assert_eq!(h.program().screen, Screen::Closed);
    let time_menu = |a: &Chanoma| matches!(a.modal, Some(Modal::Menu { kind: MenuKind::Time, .. }));
    // A grown-up's PIN, then no decision: Back or Home, it's kids' mode.
    for (away, name) in [(Input::Home, "Home"), (Input::Back, "Back")] {
        input(&mut h, Input::Ok);
        type_pin(&mut h, PIN);
        until(&mut h, time_menu);
        assert!(h.program().is_grownup());
        input(&mut h, away);
        assert_eq!(h.program().modal, None);
        assert!(!h.program().is_grownup(), "{name} left grown-up mode on");
        assert_eq!(h.program().screen, Screen::Closed);
    }
    // So asking again is the PIN again, not the menu.
    input(&mut h, Input::Ok);
    assert!(matches!(h.program().modal, Some(Modal::Pin { .. })));

    // The menu left up when grown-up mode locks itself goes with it.
    type_pin(&mut h, PIN);
    until(&mut h, time_menu);
    h.program_mut().grownup = Some(Instant::now() - Duration::from_secs(16 * 60));
    h.send(Msg::Tick);
    assert!(!h.program().is_grownup());
    assert_eq!(h.program().modal, None);
    // And one showing in kids' mode anyway gives no time.
    input(&mut h, Input::Ok);
    type_pin(&mut h, PIN);
    until(&mut h, time_menu);
    h.program_mut().grownup = None;
    input(&mut h, Input::Ok);
    assert_eq!(h.program().modal, None);
    assert_eq!(h.program().usage.granted, 0, "time given in kids' mode");
    assert_eq!(h.program().screen, Screen::Closed);
}

#[test]
fn a_system_turned_off_takes_its_games_from_keep_playing() {
    let (dirs, cores) = household("system-off", |_| {});
    // Played before the system was turned off.
    let mut recent = Recent::default();
    recent.touch(Item::Game { key: "snes/snes/Test Quest (USA).sfc".into() });
    recent.save(&dirs);
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    let keeps = |h: &Harness<Chanoma>| h.program().home_view().shelves.iter().any(|s| s.title == "Keep playing");
    assert!(keeps(&h));
    let system = h.program().library.games[0].system.id.to_owned();
    h.program_mut().settings.systems_off.insert(system);
    h.program_mut().reshow();
    assert!(!keeps(&h), "a game of a system turned off, in kids' Keep playing");
    // Off is off for a grown-up too.
    h.program_mut().grownup = Some(Instant::now());
    assert!(!keeps(&h));
}

#[test]
fn settings_that_cant_be_read_open_nothing_until_a_grown_up_signs_in() {
    use aizome_chanoma::store::{Kept, read_kept};
    let closed = |a: &Chanoma| matches!(&a.screen, Screen::Problem(t, _) if t == "Chanoma's settings can't be read");
    let (dirs, cores) = household("unreadable", |_| {});
    // Cut short, as a power cut could leave a file renamed too soon.
    let damaged = b"{\n  \"pin\": {\n    \"salt\": \"";
    std::fs::write(dirs.settings(), damaged).unwrap();
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs.clone(), cores, clock));
    assert!(closed(h.program()), "{:?}", h.program().screen);
    // Not a first setup, where whoever held the controller would choose
    // the PIN: nothing opens, by any button, and nothing is written.
    for i in [Input::Back, Input::Home, Input::Menu, Input::Alt, Input::Dir(Dir::Down)] {
        input(&mut h, i);
        assert!(closed(h.program()), "{:?}", h.program().screen);
        assert_eq!(h.program().modal, None);
    }
    h.send(Msg::Tick);
    assert!(closed(h.program()));
    assert_eq!(std::fs::read(dirs.settings()).unwrap(), damaged, "written over");
    shot(&mut h, "40-settings-unreadable");

    // A grown-up signs in with the computer account's password; backing
    // out of that is closed again.
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::Reset);
    assert_eq!(h.program().reset_view().title, "Set Chanoma up again");
    input(&mut h, Input::Back);
    assert!(closed(h.program()));
    input(&mut h, Input::Ok);
    for c in "hunter2".chars() {
        input(&mut h, Input::Typed(c));
    }
    press(&mut h, Button::Start);
    // Right: a new PIN, then the first setup, which writes them anew.
    until(&mut h, |a| matches!(&a.modal, Some(Modal::Pin { pin, .. }) if pin.new));
    assert_eq!(h.program().screen, Screen::Welcome);
    assert!(!h.program().unreadable);
    for _ in 0..2 {
        type_pin(&mut h, "1357");
        press(&mut h, Button::South);
    }
    until(&mut h, |a| a.settings.pin.as_ref().is_some_and(|p| p.verify("1357")));
    assert_eq!(h.program().screen, Screen::GrownUps);
    assert!(matches!(read_kept::<Settings>(&dirs.settings()), Kept::Read(s) if s.pin.is_some()));

    // The TV account's password may be nothing: no sign-in there, and
    // Settings' Forget Chanoma's PIN (`--reset-pin`) is the way.
    let (dirs, cores) = household("unreadable-tv", |_| {});
    std::fs::write(dirs.settings(), b"").unwrap();
    let mut config = config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0));
    config.tv = true;
    let mut h = harness(config);
    assert!(closed(h.program()), "{:?}", h.program().screen);
    input(&mut h, Input::Ok);
    assert!(closed(h.program()));
    assert!(h.program().reset.is_none());
    shot(&mut h, "41-settings-unreadable-tv");
}

#[test]
fn a_forgotten_pin_is_signed_in_for_though_time_is_up() {
    let (dirs, cores) = household("forgot-closed", |s| {
        s.limits.daily[5] = Some(60);
    });
    let clock = ManualClock::at(2026, 10, 31, 15, 0);
    let mut h = harness(config(dirs, cores, clock));
    h.program_mut().usage.used = 60 * 60;
    h.send(Msg::Tick);
    assert_eq!(h.program().screen, Screen::Closed);
    input(&mut h, Input::Ok);
    assert!(matches!(h.program().modal, Some(Modal::Pin { .. })));
    press(&mut h, Button::Start);
    assert_eq!(h.program().screen, Screen::Reset);
    // The closed screen doesn't take its place a second later.
    h.send(Msg::Tick);
    h.send(Msg::Tick);
    assert_eq!(h.program().screen, Screen::Reset);
    // Left, it's closed again: nothing opens from there.
    input(&mut h, Input::Back);
    h.send(Msg::Tick);
    assert_eq!(h.program().screen, Screen::Closed);
}

#[test]
fn a_controller_puts_the_website_sheet_away_and_so_does_kids_mode() {
    let (dirs, cores) = household("site-sheet", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs, cores, clock));
    into_settings(&mut h);
    to_section(&mut h, 1);
    to_row(&mut h, "Add a website…");
    input(&mut h, Input::Ok);
    assert!(h.program().site.is_some());
    // Its fields are a keyboard's: Backspace there is no way out.
    input(&mut h, Input::Erase);
    assert!(h.program().site.is_some());
    // A controller's no is, so a television without a keyboard isn't
    // stuck under it.
    press(&mut h, Button::East);
    assert!(h.program().site.is_none());
    assert_eq!(h.program().screen, Screen::GrownUps);
    // Left open until grown-up mode locks itself, it goes with it.
    input(&mut h, Input::Ok);
    assert!(h.program().site.is_some());
    h.program_mut().grownup = Some(Instant::now() - Duration::from_secs(16 * 60));
    h.send(Msg::Tick);
    assert!(!h.program().is_grownup());
    assert!(h.program().site.is_none());
    assert!(h.program().settings.custom_services.is_empty());
}

#[test]
fn a_lock_kept_from_a_clock_that_ran_ahead_lasts_no_longer_than_the_longest() {
    use aizome_chanoma::rules::{Lockout, MAX_LOCK_SECS};
    let (dirs, cores) = household("lock-clock", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs.clone(), cores, clock));
    let now = h.program().now_secs();
    // Wrong PINs kept while the clock ran a year ahead.
    h.program_mut().lockout = Lockout { failures: 3, until: now + 365 * 86_400 + 30 };
    h.send(Msg::Tick);
    assert_eq!(h.program().lockout.wait(now), Some(MAX_LOCK_SECS));
    let saved: Lockout = aizome_chanoma::store::read(&dirs.state.join("lockout.json"));
    assert_eq!((saved.failures, saved.until), (3, now + MAX_LOCK_SECS));
}

#[test]
fn left_alone_chanoma_shows_its_screensaver_and_the_press_that_ends_it_does_nothing_else() {
    let (dirs, cores) = household("saver", |_| {});
    let mut c = config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0));
    c.saver_after = Duration::ZERO;
    let mut h = harness(c);
    h.send(Msg::Tick);
    let saver = h.program().saver_view().expect("the screensaver, left alone");
    assert_eq!(saver.clock, "17:00");
    shot(&mut h, "60-screensaver");
    // Each minute somewhere else on the screen.
    let moved = aizome_chanoma::ui::Saver { place: saver.place + 1, ..saver.clone() };
    assert_ne!(saver.at(), moved.at());

    let (screen, focus) = (h.program().screen.clone(), h.program().focus);
    press(&mut h, Button::South);
    assert!(h.program().saver.is_none(), "a press ends it");
    assert_eq!((h.program().screen.clone(), h.program().focus), (screen.clone(), focus), "and does nothing else");
    // A key, a click and a controller switched on end it too; the
    // controller is still counted.
    h.send(Msg::Tick);
    assert!(h.program().saver.is_some());
    input(&mut h, Input::Ok);
    assert!(h.program().saver.is_none());
    assert_eq!(h.program().screen, screen, "the key did nothing else");
    h.send(Msg::Tick);
    let pad = PadInfo {
        id: 2,
        slot: 1,
        name: "Xbox Wireless Controller".into(),
        family: Family::Xbox,
        bluetooth: true,
        guid: String::new(),
        uniq: String::new(),
        battery: Some((80, false)),
        source: aizome_chanoma::pad::mapping::Source::Database,
        rumble: true,
        buttons: aizome_chanoma::pad::Button::all_bits(),
    };
    h.send(Msg::Pad(PadEvent::Connected(pad)));
    assert!(h.program().saver.is_none(), "a controller switched on ends it");
    assert!(h.program().controllers.iter().any(|p| p.id == 2), "and is counted");

    // In Settings, a D-pad press produces both Button(Down, pressed) and Nav(Down):
    // waking the screensaver must consume both so focus stays on section 0.
    into_settings(&mut h);
    assert_eq!(h.program().grownups.section, 0);
    h.send(Msg::Tick);
    assert!(h.program().saver.is_some());
    h.send(Msg::Pad(PadEvent::Button { id: 1, slot: 0, button: Button::Down, pressed: true }));
    h.send(Msg::Pad(PadEvent::Nav { id: 1, slot: 0, dir: Dir::Down, repeat: false }));
    assert!(h.program().saver.is_none());
    assert_eq!(h.program().grownups.section, 0, "wake D-pad press must not also move Settings focus");
    // The next D-pad press moves normally.
    h.send(Msg::Pad(PadEvent::Button { id: 1, slot: 0, button: Button::Down, pressed: true }));
    h.send(Msg::Pad(PadEvent::Nav { id: 1, slot: 0, dir: Dir::Down, repeat: false }));
    assert_eq!(h.program().grownups.section, 1);
}

#[test]
fn lg_tv_settings_rows_hdmi_persistence_toggle_and_forget() {
    use aizome_chanoma::app::grownups::SECTIONS;
    use aizome_chanoma::rules::LgTvSettings;
    use aizome_chanoma::webos::{DiscoveredTv, EdidLgTv};

    let (dirs, cores) = household("lgtv", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs.clone(), cores.clone(), clock));
    assert!(h.program().logind.is_none(), "headless tests never touch logind");

    // Simulate EDID detection of an LG TV on HDMI 2 before opening settings.
    h.program_mut().lgtv.edid =
        Some(EdidLgTv { name: Some("LG TV SSCR2".into()), physical_address: Some([2, 0, 0, 0]), hdmi_input: Some(2) });

    into_settings(&mut h);
    to_section(&mut h, SECTIONS.len() - 1);
    to_row(&mut h, "LG TV (LAN)");
    assert!(row_on(&h).detail.contains("HDMI 2"));
    input(&mut h, Input::Ok);
    assert_eq!(h.program().grownups_page().title, "Chanoma › LG TV (LAN)");

    // Unpaired rows: discovery + manual IP fallback.
    to_row(&mut h, "Find LG TV on network");
    assert_eq!(row_on(&h).value, Value::Do(Do::FindTv));
    // Manual IP screen: invalid address shows an error; Back returns cleanly.
    to_row(&mut h, "Enter TV IP address…");
    input(&mut h, Input::Ok);
    assert_eq!(h.program().screen, Screen::TvIp);
    assert!(matches!(h.program().overlay(), Some(aizome_chanoma::ui::Overlay::Keyboard(_))));
    for ch in "999.1.2.3".chars() {
        input(&mut h, if ch.is_ascii_digit() { Input::Digit(ch as u8 - b'0') } else { Input::Typed(ch) });
    }
    input(&mut h, Input::Menu);
    assert_eq!(h.program().screen, Screen::TvIp);
    assert!(h.program().tv_ip_view().error.is_some());
    input(&mut h, Input::Back);
    assert_eq!(h.program().screen, Screen::GrownUps);
    assert_eq!(h.program().grownups_page().title, "Chanoma › LG TV (LAN)");

    // Discovered LG TVs appear as one-press pairing rows.
    h.send(Msg::WebOsFound(Ok(vec![DiscoveredTv {
        ip: "192.168.1.50".into(),
        name: "[LG] webOS TV OLED65C3PUA".into(),
        mac: Some("a8:23:fe:11:22:33".into()),
    }])));
    to_row(&mut h, "[LG] webOS TV OLED65C3PUA");
    assert_eq!(row_on(&h).value, Value::Do(Do::PairTv));
    assert_eq!(ok_hint(&h).as_deref(), Some("Pair"));
    assert!(row_on(&h).detail.contains("192.168.1.50") && row_on(&h).detail.contains("a8:23:fe:11:22:33"));

    // Paired state persisted to chanoma.json.
    {
        let p = h.program_mut();
        p.settings.lg_tv = LgTvSettings {
            enabled: true,
            ip: "192.168.1.50".into(),
            mac: "a8:23:fe:11:22:33".into(),
            name: "[LG] webOS TV OLED65C3PUA".into(),
            client_key: "deadbeef1234".into(),
            hdmi_input: 2,
        };
        p.save_settings();
    }
    h.send(Msg::Tick);

    // Status row: TV name, IP, MAC, HDMI input; does nothing when pressed.
    to_row(&mut h, "[LG] webOS TV OLED65C3PUA");
    assert_eq!(row_on(&h).value, Value::Note("HDMI 2".into()));
    assert_eq!(ok_hint(&h), None);
    assert!(row_on(&h).detail.contains("192.168.1.50") && row_on(&h).detail.contains("a8:23:fe:11:22:33"));

    // Auto-wake & switch toggle persists.
    to_row(&mut h, "Auto-wake & switch TV");
    assert_eq!(row_on(&h).value, Value::Switch(true));
    assert_eq!(ok_hint(&h).as_deref(), Some("Turn off"));
    input(&mut h, Input::Ok);
    assert_eq!(row_on(&h).value, Value::Switch(false));
    assert_eq!(ok_hint(&h).as_deref(), Some("Turn on"));
    let saved: Settings = aizome_chanoma::store::read(&dirs.settings());
    assert!(!saved.lg_tv.enabled);
    input(&mut h, Input::Ok);
    assert!(h.program().settings.lg_tv.enabled);

    // HDMI input choice notes EDID auto-detect and persists across restarts.
    to_row(&mut h, "HDMI input");
    assert_eq!(row_on(&h).value, Value::Choice("HDMI 2".into()));
    assert!(row_on(&h).detail.contains("EDID auto-detected HDMI 2"));
    assert_eq!(ok_hint(&h).as_deref(), Some("Change"));
    input(&mut h, Input::Dir(Dir::Right));
    assert_eq!(row_on(&h).value, Value::Choice("HDMI 3".into()));
    input(&mut h, Input::Ok);
    assert_eq!(row_on(&h).value, Value::Choice("HDMI 4".into()));
    input(&mut h, Input::Dir(Dir::Left));
    assert_eq!(row_on(&h).value, Value::Choice("HDMI 3".into()));
    let saved: Settings = aizome_chanoma::store::read(&dirs.settings());
    assert_eq!(saved.lg_tv.hdmi_input, 3);

    // Test wake & switch row is an action.
    to_row(&mut h, "Test wake & switch");
    assert_eq!(row_on(&h).value, Value::Do(Do::TestTv));
    assert_eq!(ok_hint(&h).as_deref(), Some("Test"));

    // Reload Chanoma from disk to confirm persistence.
    let clock2 = ManualClock::at(2026, 10, 31, 17, 5);
    let mut h2 = harness(config(dirs.clone(), cores, clock2));
    assert!(h2.program().settings.lg_tv.is_paired());
    assert_eq!(h2.program().settings.lg_tv.hdmi_input, 3);
    assert!(h2.program().settings.lg_tv.enabled);

    // Forget LG TV asks first ("Keep it" first, "Forget LG TV" second).
    into_settings(&mut h2);
    to_section(&mut h2, SECTIONS.len() - 1);
    to_row(&mut h2, "LG TV (LAN)");
    assert_eq!(row_on(&h2).value, Value::Open("HDMI 3".into()));
    input(&mut h2, Input::Ok);
    to_row(&mut h2, "Forget LG TV");
    assert_eq!(row_on(&h2).value, Value::Do(Do::Forget));
    assert_eq!(ok_hint(&h2).as_deref(), Some("Forget"));
    input(&mut h2, Input::Ok);
    assert!(matches!(h2.program().modal, Some(Modal::Menu { .. })));
    // First choice is "Keep it".
    input(&mut h2, Input::Ok);
    assert!(h2.program().settings.lg_tv.is_paired(), "Keep it keeps the paired TV");
    // Second choice forgets and persists.
    input(&mut h2, Input::Ok);
    input(&mut h2, Input::Dir(Dir::Down));
    input(&mut h2, Input::Ok);
    assert!(!h2.program().settings.lg_tv.is_paired());
    let saved: Settings = aizome_chanoma::store::read(&dirs.settings());
    assert!(!saved.lg_tv.is_paired());
    to_row(&mut h2, "Find LG TV on network");
    assert_eq!(row_on(&h2).value, Value::Do(Do::FindTv));
}

#[test]
fn hdmi_cec_can_be_stopped_and_started_with_just_the_controller() {
    use aizome_chanoma::app::grownups::SECTIONS;
    use aizome_chanoma::cec::{Event as CecEvent, RemoteKey};

    let (dirs, cores) = household("cec-switch", |_| {});
    let open = || {
        let mut cfg = config(dirs.clone(), cores.clone(), ManualClock::at(2026, 10, 31, 17, 0));
        cfg.tv = true;
        let mut h = harness(cfg);
        let nav =
            |h: &mut Harness<Chanoma>, dir| h.send(Msg::Pad(PadEvent::Nav { id: 1, slot: 0, dir, repeat: false }));
        for _ in 1..h.program().home_view().shelves.len() {
            nav(&mut h, Dir::Down);
        }
        press(&mut h, Button::South);
        type_pin(&mut h, PIN);
        until(&mut h, |a| a.is_grownup());
        press(&mut h, Button::South);
        for _ in 1..SECTIONS.len() {
            nav(&mut h, Dir::Down);
        }
        nav(&mut h, Dir::Right);
        for _ in 0..h.program().grownups_page().rows.len() {
            if row_on(&h).label == "Use HDMI-CEC next time" {
                break;
            }
            nav(&mut h, Dir::Down);
        }
        assert_eq!(row_on(&h).label, "Use HDMI-CEC next time");
        assert!(row_on(&h).detail.contains("--no-cec"));
        h
    };
    let mut h = open();
    assert_eq!(row_on(&h).value, Value::Switch(true));
    let before_toast = h.program().toast.clone();
    press(&mut h, Button::South);
    assert_eq!(h.program().toast, before_toast, "leave unrelated notifications alone");
    assert_eq!(row_on(&h).value, Value::Switch(false));
    assert!(!h.program().grownups_page().rows.iter().any(|r| r.label == "Wake TV with HDMI-CEC"));
    let before = h.program().cec_wakes;
    h.program_mut().on_power_event(aizome_sys::power::SessionEvent::Resumed);
    assert_eq!(h.program().cec_wakes, before);
    h.send(Msg::Cec(0, CecEvent::Input(RemoteKey::Home)));
    assert_eq!(h.program().screen, Screen::GrownUps, "an old remote press must not leave Settings");
    press(&mut h, Button::South);
    h.send(Msg::Cec(0, CecEvent::Input(RemoteKey::Home)));
    assert_eq!(h.program().screen, Screen::GrownUps, "events from the previous worker stay stale after re-enabling");
    press(&mut h, Button::South);
    drop(h);

    let mut h = open();
    assert_eq!(row_on(&h).value, Value::Switch(false), "kept across restarts");
    press(&mut h, Button::South);
    assert_eq!(row_on(&h).value, Value::Switch(true));
    assert!(h.program().settings.cec_wake, "the separate wake choice is kept");
    assert!(h.program().cec.is_none() && h.program().logind.is_none(), "--no-cec still wins");
}

#[test]
fn hdmi_cec_problems_are_nonblocking_and_can_be_retried_from_settings() {
    use aizome_chanoma::app::grownups::SECTIONS;
    use aizome_chanoma::cec::Cec;

    let (dirs, cores) = household("cec-retry", |_| {});
    let mut h = harness(config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0)));
    // Exercise the real command pipe and inotify without opening host devices.
    // A regular file named cec0 fails the first ioctl with ENOTTY.
    let dir = temp("cec-adapters");
    let adapter = dir.join("cec0");
    std::fs::write(&adapter, []).unwrap();
    let tx = h.program().sender.clone().unwrap();
    h.program_mut().cec = Some(
        Cec::start(dir.clone(), aizome_chanoma::cec::CHANOMA_OSD_NAME, move |e| {
            tx.send(Msg::Cec(0, e));
        })
        .unwrap(),
    );
    until(&mut h, |a| a.toast.as_ref().is_some_and(|t| t.0.contains("Settings")));
    assert_eq!(h.program().screen, Screen::Home);
    assert!(h.program().modal.is_none());
    into_settings(&mut h);
    to_section(&mut h, SECTIONS.len() - 1);
    to_row(&mut h, "Retry HDMI-CEC");
    assert!(row_on(&h).detail.contains("cec0"));
    assert!(row_on(&h).detail.contains("doesn't support TV control"));
    assert_eq!(ok_hint(&h).as_deref(), Some("Try again"));
    press(&mut h, Button::South);
    until(&mut h, |a| a.toast.as_ref().is_some_and(|t| t.0 == "HDMI-CEC still couldn't connect"));
    assert_eq!(row_on(&h).label, "Retry HDMI-CEC");
    std::fs::remove_file(&adapter).unwrap();
    until(&mut h, |a| !a.grownups_page().rows.iter().any(|r| r.label == "Retry HDMI-CEC"));
    assert_eq!(row_on(&h).label, "Wake TV with HDMI-CEC", "focus stays visible when Retry disappears");
    std::fs::write(&adapter, []).unwrap();
    until(&mut h, |a| a.grownups_page().rows.iter().any(|r| r.label == "Retry HDMI-CEC"));
    to_row(&mut h, "Use HDMI-CEC");
    press(&mut h, Button::South);
    assert!(h.program().cec.is_none());
    assert!(h.program().toast.is_none(), "stopping HDMI-CEC dismisses its notification");
    assert!(!h.program().grownups_page().rows.iter().any(|r| r.label == "Retry HDMI-CEC"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn hdmi_cec_settings_toggle_persists_and_shows_adapter_status() {
    use aizome_chanoma::app::grownups::SECTIONS;
    use aizome_chanoma::cec::{AdapterInfo, CEC_LOG_ADDR_PLAYBACK_1, CEC_PHYS_ADDR_INVALID, Event as CecEvent};

    let (dirs, cores) = household("cec-settings", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    let mut h = harness(config(dirs.clone(), cores, clock));
    into_settings(&mut h);
    to_section(&mut h, SECTIONS.len() - 1);

    // No adapter detected: toggle is on by default, no "Wake TV now" row yet.
    to_row(&mut h, "Wake TV with HDMI-CEC");
    assert_eq!(row_on(&h).value, Value::Switch(true));
    assert_eq!(row_on(&h).detail, "No HDMI-CEC adapter detected");
    assert!(!h.program().grownups_page().rows.iter().any(|r| r.label == "Wake TV now"));

    // Toggle off and verify persistence to settings.json.
    input(&mut h, Input::Ok);
    assert!(!h.program().settings.cec_wake);
    assert_eq!(row_on(&h).value, Value::Switch(false));
    let saved: Settings = aizome_chanoma::store::read(&dirs.settings());
    assert!(!saved.cec_wake);

    // Adapter present without a physical address yet.
    let unready = AdapterInfo {
        path: PathBuf::from("/dev/cec0"),
        driver: "i915".into(),
        name: "DP-1".into(),
        phys_addr: CEC_PHYS_ADDR_INVALID,
        log_addr: None,
        can_transmit: true,
    };
    h.send(Msg::Cec(0, CecEvent::Adapters(vec![unready.clone()])));
    assert_eq!(row_on(&h).detail, "DP-1: waiting for HDMI connection");
    assert!(!h.program().grownups_page().rows.iter().any(|r| r.label == "Wake TV now"));

    // Adapter acquires physical and logical addresses: detail updates and
    // "Wake TV now" appears.
    let ready = AdapterInfo { phys_addr: 0x1000, log_addr: Some(CEC_LOG_ADDR_PLAYBACK_1), ..unready };
    h.send(Msg::Cec(0, CecEvent::Adapters(vec![ready])));
    assert_eq!(row_on(&h).detail, "Connected via DP-1 (1.0.0.0)");
    to_row(&mut h, "Wake TV now");
    assert_eq!(row_on(&h).value, Value::Do(Do::WakeTv));
    assert_eq!(ok_hint(&h).as_deref(), Some("Wake TV"));

    // Manual "Wake TV now" works even when automatic wake is off.
    let before = h.program().cec_wakes;
    input(&mut h, Input::Ok);
    assert_eq!(h.program().cec_wakes, before + 1);
    assert_eq!(h.program().toast.as_ref().map(|t| t.0.as_str()), Some("Asked the TV to wake up"));

    // Toggle back on and verify persistence.
    to_row(&mut h, "Wake TV with HDMI-CEC");
    input(&mut h, Input::Ok);
    assert!(h.program().settings.cec_wake);
    let saved: Settings = aizome_chanoma::store::read(&dirs.settings());
    assert!(saved.cec_wake);

    // Adapter removed: status returns to undetected and "Wake TV now" hides.
    h.send(Msg::Cec(0, CecEvent::Adapters(Vec::new())));
    assert_eq!(row_on(&h).detail, "No HDMI-CEC adapter detected");
    assert!(!h.program().grownups_page().rows.iter().any(|r| r.label == "Wake TV now"));
}

#[test]
fn hdmi_cec_remote_input_drives_chanoma_navigation() {
    use aizome_chanoma::cec::{Event as CecEvent, RemoteKey};

    let (dirs, cores) = household("cec-remote", |_| {});
    let clock = ManualClock::at(2026, 10, 31, 17, 0);
    // Start with no controller connected so TV remote input alone drives it.
    let mut h = Harness::new(Chanoma::new(config(dirs, cores, clock)));
    let w = h.window();
    h.resize(w, Size::new(1920.0, 1080.0));
    until(&mut h, |a| a.scanned);
    assert_eq!(h.program().screen, Screen::Home);
    assert_eq!(h.program().focus.row, 0);

    // Navigate down to More -> Grown-ups using CEC remote arrows + Select.
    h.send(Msg::Cec(0, CecEvent::Input(RemoteKey::Dir(Dir::Down))));
    assert_eq!(h.program().focus.row, 1);
    assert_eq!(h.program().family, Family::Keyboard);
    h.send(Msg::Cec(0, CecEvent::Input(RemoteKey::Dir(Dir::Down))));
    assert_eq!(h.program().focus.row, 2);
    h.send(Msg::Cec(0, CecEvent::Input(RemoteKey::Ok)));
    assert!(matches!(h.program().modal, Some(Modal::Pin { .. })));

    // Enter PIN using CEC remote digit keys 0-9.
    for d in PIN.bytes() {
        h.send(Msg::Cec(0, CecEvent::Input(RemoteKey::Digit(d - b'0'))));
    }
    until(&mut h, |a| a.is_grownup());
    assert!(h.program().modal.is_none());

    // Open Settings and jump straight back Home with the remote's Home key.
    h.send(Msg::Cec(0, CecEvent::Input(RemoteKey::Ok)));
    assert_eq!(h.program().screen, Screen::GrownUps);
    h.send(Msg::Cec(0, CecEvent::Input(RemoteKey::Home)));
    assert_eq!(h.program().screen, Screen::Home);
}

#[test]
fn hdmi_cec_wakes_on_tv_launch_resume_controller_home_and_idle() {
    use aizome_chanoma::app::CEC_IDLE_WAKE;
    use aizome_chanoma::cec::{AdapterInfo, CEC_LOG_ADDR_PLAYBACK_1, CEC_PHYS_ADDR_INVALID, Event as CecEvent};
    use aizome_sys::power::SessionEvent;

    let ready_adapter = AdapterInfo {
        path: PathBuf::from("/dev/cec0"),
        driver: "i915".into(),
        name: "DP-1".into(),
        phys_addr: 0x1000,
        log_addr: Some(CEC_LOG_ADDR_PLAYBACK_1),
        can_transmit: true,
    };

    // 1. `--tv` mode wakes as soon as a CEC adapter has valid physical + logical addresses.
    let (dirs, cores) = household("cec-tv-launch", |_| {});
    let mut cfg = config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0));
    cfg.tv = true;
    let mut tv = Harness::new(Chanoma::new(cfg));
    let w = tv.window();
    tv.resize(w, Size::new(1920.0, 1080.0));
    until(&mut tv, |a| a.scanned);
    assert_eq!(tv.program().cec_wakes, 0);
    let unready = AdapterInfo { phys_addr: CEC_PHYS_ADDR_INVALID, log_addr: None, ..ready_adapter.clone() };
    tv.send(Msg::Cec(0, CecEvent::Adapters(vec![unready])));
    assert_eq!(tv.program().cec_wakes, 0, "must wait for valid physical and logical addresses");
    tv.send(Msg::Cec(0, CecEvent::Adapters(vec![ready_adapter.clone()])));
    assert_eq!(tv.program().cec_wakes, 1, "--tv launch triggers wake once adapter is ready");
    tv.send(Msg::Cec(0, CecEvent::Adapters(vec![ready_adapter.clone()])));
    assert_eq!(tv.program().cec_wakes, 1, "launch wake fires once");

    // 2. Non-`--tv` mode: no automatic launch wake, but wakes on controller
    //    connect, resume, Home, and first input after >= 60 s idle.
    let (dirs, cores) = household("cec-triggers", |_| {});
    let mut h = Harness::new(Chanoma::new(config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0))));
    let w = h.window();
    h.resize(w, Size::new(1920.0, 1080.0));
    until(&mut h, |a| a.scanned);
    h.send(Msg::Cec(0, CecEvent::Adapters(vec![ready_adapter])));
    assert_eq!(h.program().cec_wakes, 0, "desktop launch does not wake TV automatically");

    // Controller connection wakes TV.
    let pad = PadInfo {
        id: 1,
        slot: 0,
        name: "Xbox Wireless Controller".into(),
        family: Family::Xbox,
        bluetooth: true,
        guid: String::new(),
        uniq: String::new(),
        battery: Some((80, false)),
        source: aizome_chanoma::pad::mapping::Source::Database,
        rumble: true,
        buttons: Button::all_bits(),
    };
    h.send(Msg::Pad(PadEvent::Connected(pad.clone())));
    assert_eq!(h.program().cec_wakes, 1);

    // Active navigation (< 60 s idle) does not trigger wake.
    input(&mut h, Input::Dir(Dir::Down));
    assert_eq!(h.program().cec_wakes, 1);

    // First input after >= 60 s idle triggers wake; subsequent input does not.
    h.program_mut().last_input = Instant::now() - (CEC_IDLE_WAKE + Duration::from_secs(1));
    input(&mut h, Input::Dir(Dir::Up));
    assert_eq!(h.program().cec_wakes, 2);
    input(&mut h, Input::Dir(Dir::Down));
    assert_eq!(h.program().cec_wakes, 2);

    // Home input and controller Guide button both trigger wake (only on press).
    input(&mut h, Input::Home);
    assert_eq!(h.program().cec_wakes, 3);
    press(&mut h, Button::Guide);
    assert_eq!(h.program().cec_wakes, 4);

    // System resume triggers wake; PrepareForSleep does not.
    h.program_mut().on_power_event(SessionEvent::PrepareForSleep);
    assert_eq!(h.program().cec_wakes, 4);
    h.program_mut().on_power_event(SessionEvent::Resumed);
    assert_eq!(h.program().cec_wakes, 5);

    // With `cec_wake` disabled, none of the automatic triggers fire.
    h.program_mut().settings.cec_wake = false;
    h.send(Msg::Pad(PadEvent::Connected(pad)));
    h.program_mut().last_input = Instant::now() - (CEC_IDLE_WAKE + Duration::from_secs(1));
    input(&mut h, Input::Dir(Dir::Down));
    input(&mut h, Input::Home);
    press(&mut h, Button::Guide);
    h.program_mut().on_power_event(SessionEvent::Resumed);
    assert_eq!(h.program().cec_wakes, 5);
}

#[test]
fn mouse_wheel_scrolls_home_shelves_settings_and_menus() {
    use aizome_kit::layout::Vec2;

    let (dirs, cores) = household("mouse-scroll", |_| {});
    let mut h = Harness::new(Chanoma::new(config(dirs, cores, ManualClock::at(2026, 10, 31, 17, 0))));
    let w = h.window();
    h.resize(w, Size::new(1920.0, 1080.0));
    until(&mut h, |a| a.scanned);
    assert_eq!(h.program().screen, Screen::Home);
    assert_eq!(h.program().focus.row, 0);

    // Scrolling down with a mouse wheel moves down Home shelves until the
    // bottom shelf (More -> Grown-ups) is focused and visible.
    let shelves = h.program().home_view().shelves.len();
    assert!(shelves >= 3);
    for expected in 1..shelves {
        h.scroll(w, Point::new(960.0, 540.0), Vec2::new(0.0, aizome_kit::LINE));
        assert_eq!(h.program().focus.row, expected);
    }
    assert_eq!(h.program().home_view().top, shelves - 2, "bottom shelf scrolled into view");

    // Fractional touchpad increments accumulate without jumping early.
    h.scroll(w, Point::new(960.0, 540.0), Vec2::new(0.0, -15.0));
    assert_eq!(h.program().focus.row, shelves - 1);
    h.scroll(w, Point::new(960.0, 540.0), Vec2::new(0.0, -30.0));
    assert_eq!(h.program().focus.row, shelves - 2);

    // Scroll back up to Watch (row 0, which has multiple tiles) and scroll
    // horizontally with both native horizontal wheel and Shift+vertical wheel.
    for _ in 0..(shelves - 2) {
        h.scroll(w, Point::new(960.0, 540.0), Vec2::new(0.0, -aizome_kit::LINE));
    }
    assert_eq!(h.program().focus.row, 0);
    assert!(h.program().home_view().shelves[0].tiles.len() >= 2);
    let col_before = h.program().focus.col;
    h.scroll(w, Point::new(300.0, 280.0), Vec2::new(aizome_kit::LINE, 0.0));
    assert_eq!(h.program().focus.col, col_before + 1);
    h.send(Msg::Scroll {
        pos: Point::new(300.0, 280.0),
        size: Size::new(1920.0, 1080.0),
        delta: Vec2::new(0.0, -aizome_kit::LINE),
        shift: true,
    });
    assert_eq!(h.program().focus.col, col_before);

    // Unlock grown-up mode, open Settings, and scroll both sidebar and list.
    into_settings(&mut h);
    assert_eq!(h.program().screen, Screen::GrownUps);
    let sec0 = h.program().grownups.section;
    // Scroll over the left sidebar (x < LIST_X): moves between sections.
    h.scroll(w, Point::new(250.0, 500.0), Vec2::new(0.0, aizome_kit::LINE));
    assert_eq!(h.program().grownups.section, sec0 + 1);
    assert!(!h.program().grownups.in_list);
    // Scroll over the right list (x >= LIST_X): focuses and scrolls rows
    // without bouncing back out to the sidebar when scrolling past the top.
    h.scroll(w, Point::new(1000.0, 500.0), Vec2::new(0.0, aizome_kit::LINE));
    assert!(h.program().grownups.in_list);
    let row_after_down = h.program().grownups.row;
    h.scroll(w, Point::new(1000.0, 500.0), Vec2::new(0.0, -aizome_kit::LINE * 4.0));
    assert!(h.program().grownups.in_list, "scrolling up stays in the list");
    assert!(h.program().grownups.row <= row_after_down);

    // Modal menus also scroll with the wheel.
    h.program_mut().modal = Some(Modal::Menu {
        menu: aizome_chanoma::ui::menu::Menu::new(
            "More time?",
            &["15 more minutes", "30 more minutes", "An hour more"],
        ),
        kind: MenuKind::Time,
    });
    h.program_mut().modal_focus = 0;
    h.scroll(w, Point::new(960.0, 540.0), Vec2::new(0.0, aizome_kit::LINE));
    assert_eq!(h.program().modal_focus, 1);
    h.scroll(w, Point::new(960.0, 540.0), Vec2::new(0.0, -aizome_kit::LINE));
    assert_eq!(h.program().modal_focus, 0);
}

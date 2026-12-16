//! The grown-ups' settings, pairing controllers and setting up their
//! buttons.
//!
//! Folders has the folders Chanoma looks through, for games, films and
//! shows alike: each with what it holds, how far a look through it has got,
//! or that its drive is out; added from *Suggested* or by browsing
//! ([`super::picker`]), or found by reading every drive for games. A big
//! collection of games is managed from Games: whole systems turned off,
//! variants left out and a game's regions shown as one
//! ([`crate::collection`]), and kids' games chosen a system at a time, all
//! at once or one by one, the shoulder buttons running down the list a
//! letter at a time.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aizome_kit::prelude::*;
use aizome_sys::Task;
use aizome_sys::bluetooth::BluetoothState;

use super::drives::MountedDrive;
use super::{Chanoma, Input, Msg, Screen};
use crate::clock::minute_label;
use crate::pad::mapping::{Input as PadInput, Mapping, Output, Source};
use crate::pad::{Axis, Button, Dir, PadInfo};
use crate::rules::{Bedtime, ButtonLabels, Confirm, CustomService, NewGames};
use crate::services::{CATALOG, ForKids};
use crate::ui::Focus;
use crate::ui::screens::{Art, Countdown, Message};
use crate::ui::settings::{Do, Page, Row, Value};

pub const SECTIONS: [&str; 10] = [
    "Time",
    "Watch",
    "Games",
    "Films and shows",
    "Folders",
    "Controllers",
    "PIN and lock",
    "Display",
    "Sound",
    "Chanoma",
];
/// The sections opened by number.
pub const FOLDERS: usize = 4;
pub const CONTROLLERS: usize = 5;
pub const DISPLAY: usize = 7;
pub const SOUND: usize = 8;

/// Each section's icon and the colour of its square, as Settei's side list
/// has them.
const SECTION_ICONS: [(aizome_kit::Icon, aizome_kit::theme::Role); 10] = {
    use aizome_kit::Icon;
    use aizome_kit::theme::Role;
    [
        (Icon::Clock, Role::Warning),
        (Icon::Tv, Role::Danger),
        (Icon::Gamepad2, Role::Violet),
        (Icon::Film, Role::Cyan),
        (Icon::FolderOpen, Role::Warning),
        (Icon::Bluetooth, Role::Accent),
        (Icon::Lock, Role::Success),
        (Icon::Monitor, Role::Accent),
        (Icon::Volume2, Role::Danger),
        (Icon::Settings, Role::Text3),
    ]
};

/// Where the settings' focus is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub section: usize,
    pub row: usize,
    pub in_list: bool,
    pub first: usize,
    /// A page opened from a row (a system's games), and the row it was
    /// opened from.
    pub sub: Option<Sub>,
    pub back_to: usize,
    /// Over to this section from another's row (Games' "Your folders"):
    /// the section and row Back goes back to.
    pub came_from: Option<(usize, usize)>,
}

/// A page a section's row opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sub {
    /// Every system with games, each on or off.
    Systems,
    /// One system's games, for kids.
    System(&'static str),
    /// The folders of games found on the drives.
    Found,
    /// One of the folders: what it holds, looking again, removing it.
    Folder(usize),
    /// One connected controller: status, player slot, button labels, vibration test, remapping.
    Controller(u32),
    /// Reorder all connected controllers across player slots on one page.
    PlayerOrder,
    /// LG webOS TV wake and HDMI input switching over the local network.
    LgTv,
}

/// Looking for games on the drives.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Finding {
    pub running: bool,
    /// Where it's reading, and how many folders so far.
    pub at: String,
    pub folders: usize,
    pub found: Vec<crate::library::FoundFolder>,
}

impl State {
    pub fn focus(&self) -> Focus {
        if self.in_list { Focus { row: self.row, col: 1 } } else { Focus { row: self.section, col: 0 } }
    }

    pub fn set_focus(&mut self, f: Focus) {
        self.in_list = f.col == 1;
        if self.in_list {
            self.row = f.row;
        } else {
            self.section = f.row;
            self.came_from = None;
        }
    }

    /// Out of the list: back where a row brought it from, else to the
    /// sections.
    fn out_of_list(&mut self) {
        match self.came_from.take() {
            Some((section, row)) => *self = State { section, row, in_list: true, ..State::default() },
            None => self.in_list = false,
        }
    }
}

/// What adding a folder does, said beside it.
const ADD_DETAIL: &str = "Games, films and shows: everything in it, however deep";

/// What a row does.
#[derive(Clone, Debug, PartialEq)]
enum Act {
    None,
    Weekdays,
    Weekend,
    Bedtime,
    Wake,
    Give(u32),
    Service(&'static str),
    RemoveSite(usize),
    AddSite,
    NewGames,
    Game(String),
    AllowAll,
    /// Kids' films and shows: one, those waiting, or all (`true`) or none.
    NewFilms,
    Film(String),
    AllowAllFilms,
    FilmsAll(bool),
    Open(Sub),
    FindGames,
    UseFolder(PathBuf),
    SystemOn(&'static str),
    HideVariants,
    FetchArt,
    OneOfEach,
    Region,
    KidsAll(&'static str),
    KidsNone(&'static str),
    RemoveFolder(usize),
    AddFolder,
    /// Over to Folders.
    GoFolders,
    Rescan,
    /// A drive that couldn't be opened, tried again.
    TryDrive(usize),
    Unmount(MountedDrive),
    Pair,
    SetUp(u32),
    ControllerLabels(u32),
    ControllerSlot(u32),
    TestRumble(u32),
    ResetLayout(u32),
    Confirm,
    ChangePin,
    Relock,
    Lock,
    /// A display's size of things, resolution or refresh rate (left and
    /// right).
    Display(String, super::display::Setting),
    /// The sound's output, by its name.
    Output(String),
    Volume,
    Mute,
    CecEnabled,
    CecWake,
    RetryCec,
    WakeTv,
    Leave,
    /// LG webOS TV (LAN) actions.
    LgTvScan,
    LgTvPairDiscovered(usize),
    LgTvEnterIp,
    LgTvCancelPair,
    LgTvToggle,
    LgTvHdmi,
    LgTvTest,
    LgTvForget,
}

const LIMITS: [Option<u32>; 9] =
    [None, Some(30), Some(45), Some(60), Some(90), Some(120), Some(180), Some(240), Some(0)];
const BEDTIMES: [Option<u16>; 10] = [
    None,
    Some(18 * 60),
    Some(18 * 60 + 30),
    Some(19 * 60),
    Some(19 * 60 + 30),
    Some(20 * 60),
    Some(20 * 60 + 30),
    Some(21 * 60),
    Some(21 * 60 + 30),
    Some(22 * 60),
];
const WAKES: [u16; 8] = [5 * 60 + 30, 6 * 60, 6 * 60 + 30, 7 * 60, 7 * 60 + 30, 8 * 60, 8 * 60 + 30, 9 * 60];
const RELOCKS: [u32; 5] = [5, 10, 15, 30, 60];
/// The volume's step, left or right.
const VOLUME_STEP: f32 = 0.05;

fn limit_label(l: Option<u32>) -> String {
    match l {
        None => "No limit".into(),
        Some(0) => "None at all".into(),
        Some(m) if m % 60 == 0 => format!("{} hour{}", m / 60, if m == 60 { "" } else { "s" }),
        Some(90) => "1½ hours".into(),
        Some(m) => format!("{m} minutes"),
    }
}

fn player_slot_label(slot: usize) -> String {
    if slot < crate::pad::SLOTS { format!("Player {}", slot + 1) } else { "Not playing".into() }
}

/// `v` moved one along `options`, wrapping.
fn cycle<T: PartialEq + Copy>(options: &[T], v: T, forward: bool) -> T {
    let i = options.iter().position(|o| *o == v).unwrap_or(0);
    let n = options.len();
    options[if forward { (i + 1) % n } else { (i + n - 1) % n }]
}

/// What a Bluetooth device action is doing right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairOp {
    Pair,
    Connect,
    Disconnect,
    Forget,
    /// Forget a stale bond so the controller can be paired fresh.
    Repair,
}

impl PairOp {
    fn verb(self) -> &'static str {
        match self {
            PairOp::Pair => "Pairing…",
            PairOp::Connect => "Connecting…",
            PairOp::Disconnect => "Disconnecting…",
            PairOp::Forget | PairOp::Repair => "Forgetting…",
        }
    }
}

/// The paired device whose options menu is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairMenuDevice {
    pub path: String,
    pub name: String,
    pub connected: bool,
    pub trusted: bool,
}

/// How long an ACL-connected controller with no evdev pad waits before Chanoma
/// kicks BlueZ's HID profile open once.
const ACL_STUCK_WAIT: Duration = Duration::from_secs(3);

/// Passive background Bluetooth watcher for couch-TV sessions (never runs
/// discovery, never registers an agent, and NEVER calls outbound `Connect()` on
/// disconnected devices — inbound Classic HID and kernel BLE HOGP auto-connect
/// fail with `EINPROGRESS (114)` if a client holds an outbound `Connect()` lock).
pub struct CouchBt {
    pub bt: aizome_sys::bluetooth::Bluetooth,
    powered_tried: bool,
    pub pending_acl: HashMap<String, Instant>,
    /// Devices already kicked once during their current `Connected == true`
    /// epoch (cleared when `Connected` drops or the evdev pad comes up).
    acl_kicked: HashSet<String>,
}

impl CouchBt {
    pub fn start(tx: aizome_kit::MsgSender<Msg>) -> CouchBt {
        let bt = aizome_sys::bluetooth::Bluetooth::new(aizome_sys::Wake::new(move || {
            tx.send(Msg::BtWatch);
        }));
        CouchBt { bt, powered_tried: false, pending_acl: HashMap::new(), acl_kicked: HashSet::new() }
    }
}

/// Pairing and managing Bluetooth controllers.
pub struct Pairing {
    pub bt: aizome_sys::bluetooth::Bluetooth,
    pub adapter: Option<String>,
    /// How far the adapter has got towards looking for controllers.
    pub search: Search,
    agent: AgentState,
    /// Only the current adapter's request may advance the search.
    radio: Option<Task<()>>,
    /// The single device action currently in flight.
    pub busy: Option<(String, PairOp)>,
    /// The device allowed to auto-accept BlueZ agent prompts while pairing
    /// (shared with the agent callback thread).
    target: Arc<Mutex<Option<String>>>,
    /// Already paired & trusted devices allowed to authorize HID/HOGP services
    /// without prompting (shared with the agent callback thread).
    trusted: Arc<Mutex<HashSet<String>>>,
    /// Last error per device path, shown on its row until retried or removed.
    pub errors: HashMap<String, String>,
    /// Whether non-controller nearby Bluetooth devices are also listed.
    pub show_all: bool,
    /// Keep the actions and the rows shown to the user together until the
    /// next refresh. BlueZ's worker can publish a new snapshot at any time.
    rows: Vec<(Row, PairAct)>,
    /// Keep the selection through transient status screens during a restart.
    selected: PairAct,
    pub(super) revision: u64,
    /// Selected row and scroll offset in the pairing page.
    pub row: usize,
    pub first: usize,
    /// The paired controller whose options menu is currently open.
    pub menu_device: Option<PairMenuDevice>,
    pub connected: usize,
}

enum AgentState {
    Idle,
    Registering(Task<()>),
    Ready,
    Failed(String),
}

impl Pairing {
    fn select_row(&mut self, row: usize) {
        if row != self.row {
            self.revision += 1;
            self.row = row;
        }
        match &self.rows[row].1 {
            PairAct::None | PairAct::Busy(_) | PairAct::RetryAgent | PairAct::RetryRadio => {}
            action => self.selected = action.clone(),
        }
    }

    // Task completion wakes the same Bluetooth listener as a device change.
    // When BlueZ goes away, discard its pending reply as well as its agent.
    fn update_agent(&mut self, available: bool) {
        if !available {
            self.agent = AgentState::Idle;
            return;
        }
        if matches!(self.agent, AgentState::Idle) {
            self.agent = AgentState::Registering(register_controller_agent(self));
        }
        if let AgentState::Registering(task) = &self.agent
            && let Some(result) = task.take()
        {
            self.agent = match result {
                Ok(()) => AgentState::Ready,
                Err(e) => {
                    log::warn!("chanoma: registering the Bluetooth agent: {e}");
                    AgentState::Failed(bluetooth_reason(&e))
                }
            };
        }
    }

    fn restart_search(&mut self) {
        if self.search == Search::Looking
            && self.busy.is_none()
            && let Some(adapter) = &self.adapter
        {
            self.search = Search::Stopping;
            self.radio = Some(self.bt.stop_discovery(adapter));
        }
    }

    fn update_search(&mut self, state: &BluetoothState) {
        if self.adapter.as_deref().is_some_and(|path| state.adapter(path).is_none()) {
            self.adapter = None;
            self.radio = None;
            self.search = Search::Idle;
        }
        if self.adapter.is_none() {
            self.adapter = state.default_adapter().map(|a| a.path.clone());
        }
        let Some(a) = self.adapter.as_deref().and_then(|path| state.adapter(path)) else { return };
        if self.busy.is_some() {
            return;
        }
        if let Some(task) = &self.radio {
            let Some(result) = task.take() else { return };
            self.radio = None;
            match (self.search, result) {
                (Search::SwitchingOn, Ok(())) => {} // Wait for Powered too.
                (Search::Stopping, Ok(())) => self.search = Search::Idle,
                (Search::Asked, Ok(())) => self.search = Search::Looking,
                (step, Err(e)) => {
                    log::warn!("chanoma: Bluetooth {step:?}: {e}");
                    self.search = if a.powered { Search::Refused } else { Search::Off };
                    return;
                }
                _ => return,
            }
        }
        // There is at most one radio operation in flight. In particular,
        // StartDiscovery during StopDiscovery can report InProgress for the
        // old scan, leaving no scan at all when the stop completes.
        let (search, ask) = self.search.step(a.powered);
        self.search = search;
        self.radio = ask.map(|ask| match ask {
            Ask::SwitchOn => self.bt.set_powered(&a.path, true),
            Ask::Look => self.bt.start_discovery(&a.path),
        });
    }
}

/// How far the pairing screen's adapter has got towards looking for
/// controllers. BlueZ refuses to look with an adapter that is off, so an
/// adapter found off is switched on first, and the search is asked for
/// only once BlueZ says it is on ([`Chanoma::bluetooth_changed`]).
/// While a pairing or connection handshake runs, scanning is paused so
/// inquiry/LE scans don't contend with the radio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Search {
    /// Nothing asked of the adapter yet.
    Idle,
    /// Found off and asked to switch on; BlueZ hasn't said it is on.
    SwitchingOn,
    /// Off: it wouldn't switch on, or something switched it off again.
    /// Looked with as soon as it is on, and not switched on a second time.
    Off,
    /// On, and asked to look; BlueZ hasn't answered.
    Asked,
    Looking,
    /// A restart waits for StopDiscovery to finish before looking again.
    Stopping,
    /// Paused while a pairing or connection handshake is in flight.
    Paused,
    /// On, and BlueZ wouldn't look: asked again when BlueZ next changes.
    Refused,
}

impl Search {
    /// What an adapter that is on (`powered`) or off calls for next: where
    /// the search stands then, and what to ask of BlueZ, if anything.
    pub fn step(self, powered: bool) -> (Search, Option<Ask>) {
        match (self, powered) {
            (Search::Asked | Search::Looking | Search::Stopping | Search::Paused, true) => (self, None),
            (_, true) => (Search::Asked, Some(Ask::Look)),
            (Search::Idle, false) => (Search::SwitchingOn, Some(Ask::SwitchOn)),
            (Search::SwitchingOn, false) => (self, None),
            // Whatever was looking stopped with the adapter.
            (_, false) => (Search::Off, None),
        }
    }
}

/// What [`Search::step`] has the pairing screen ask of BlueZ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    SwitchOn,
    Look,
}

/// What pressing a row on the pairing page does.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PairAct {
    None,
    RetryRadio,
    RetryAgent,
    LookAgain,
    ToggleShowAll,
    Pair(String),
    Manage(String),
    Busy(String),
}

impl PairAct {
    fn actionable(&self) -> bool {
        !matches!(self, Self::None | Self::Busy(_))
    }

    // Follow a controller through the handshake and into the paired list.
    // A previously paired device never silently turns into a Pair action.
    fn follows(&self, selected: &Self) -> bool {
        match (self, selected) {
            (Self::Manage(path) | Self::Busy(path), Self::Pair(old) | Self::Manage(old)) => path == old,
            _ => self == selected,
        }
    }
}

/// Setting a controller's buttons up: which it is and what's been pressed.
pub struct PadSetUp {
    pub pad: u32,
    pub guid: String,
    pub name: String,
    pub family: crate::pad::Family,
    pub step: usize,
    pub binds: Vec<(PadInput, Output)>,
    pub since: Instant,
}

/// What each step asks for.
const STEPS: [(&str, Output); 19] = [
    ("the bottom button", Output::Button(Button::South)),
    ("the right button", Output::Button(Button::East)),
    ("the left button", Output::Button(Button::West)),
    ("the top button", Output::Button(Button::North)),
    ("the left shoulder button", Output::Button(Button::L1)),
    ("the right shoulder button", Output::Button(Button::R1)),
    ("the left trigger", Output::Axis(Axis::L2)),
    ("the right trigger", Output::Axis(Axis::R2)),
    ("Select (the left middle button)", Output::Button(Button::Select)),
    ("Start (the right middle button)", Output::Button(Button::Start)),
    ("Home (the button in the middle)", Output::Button(Button::Guide)),
    ("up on the arrows", Output::Button(Button::Up)),
    ("down on the arrows", Output::Button(Button::Down)),
    ("left on the arrows", Output::Button(Button::Left)),
    ("right on the arrows", Output::Button(Button::Right)),
    ("the left stick to the right", Output::Axis(Axis::LeftX)),
    ("the left stick down", Output::Axis(Axis::LeftY)),
    ("the right stick to the right", Output::Axis(Axis::RightX)),
    ("the right stick down", Output::Axis(Axis::RightY)),
];
/// Idle wait before opening the Skip / Cancel modal while remapping buttons.
pub const STEP_WAIT: Duration = Duration::from_secs(6);
/// Redraw cadence for the circular countdown ring while remapping.
const SETUP_TICK: Duration = Duration::from_millis(150);

impl Chanoma {
    pub fn open_grownups(&mut self, section: Option<usize>, cx: &mut Cx<Msg>) {
        if let Some(s) = section {
            self.grownups = State { section: s, ..State::default() };
        }
        self.connect_sound();
        self.list_displays(cx);
        self.go(Screen::GrownUps, cx);
        self.focus = self.grownups.focus();
    }

    /// Leaving the settings: the first setup is done, and the folders are
    /// read again.
    pub fn leave_grownups(&mut self, cx: &mut Cx<Msg>) {
        self.audio = None;
        let first = !self.settings.setup_done;
        if first {
            self.settings.setup_done = true;
            self.save_settings();
        }
        self.rescan(cx);
        if first {
            // Set up: over to the kids.
            self.grownup = None;
            self.check_gate(cx);
            self.toast_note(crate::ui::Note::Kids, "Ready for the kids", cx);
        }
    }

    fn section_rows(&self, section: usize) -> Vec<(Row, Act)> {
        let s = &self.settings;
        let mut rows = Vec::new();
        match section {
            0 => {
                let today = (self.usage.used / 60) as u32;
                rows.push((Row::heading("Each day"), Act::None));
                rows.push((
                    Row::new("Monday to Friday", Value::Choice(limit_label(s.limits.daily[0])))
                        .detail("Watching and playing"),
                    Act::Weekdays,
                ));
                rows.push((
                    Row::new("Saturday and Sunday", Value::Choice(limit_label(s.limits.daily[5]))),
                    Act::Weekend,
                ));
                rows.push((Row::heading("Bedtime"), Act::None));
                let bed = s.limits.bedtime.map_or("Off".to_owned(), |b| minute_label(b.from, self.config.h24));
                rows.push((Row::new("Bedtime", Value::Choice(bed)).detail("Nothing plays from then"), Act::Bedtime));
                if let Some(b) = s.limits.bedtime {
                    rows.push((
                        Row::new("Wake up", Value::Choice(minute_label(b.until, self.config.h24))).detail("Until then"),
                        Act::Wake,
                    ));
                }
                rows.push((Row::heading("Today"), Act::None));
                rows.push((Row::new("Watched and played", Value::Note(format!("{today} min"))), Act::None));
                for m in [15, 30, 60] {
                    let label =
                        if m == 60 { "An hour more today".to_owned() } else { format!("{m} more minutes today") };
                    rows.push((Row::new(label, Value::Do(Do::Add)), Act::Give(m)));
                }
            }
            1 => {
                rows.push((Row::heading("Shows on Home"), Act::None));
                for svc in CATALOG {
                    let on = s.services.iter().any(|x| x == svc.id);
                    let detail = match (svc.kids, svc.account) {
                        (true, false) => "Made for kids, free",
                        (true, true) => "Made for kids; needs an account",
                        (false, false) => "Free; not made for kids",
                        (false, true) => match svc.for_kids {
                            ForKids::Profile => "Needs an account; choose a kids' profile in it",
                            // Set anywhere else, it doesn't hold here.
                            ForKids::Filter => "Needs an account; set its ratings filter in it, on this computer",
                            ForKids::Nothing => "Needs an account; has no kids' profile, so kids see all of it",
                        },
                    };
                    rows.push((Row::new(svc.name, Value::Switch(on)).detail(detail), Act::Service(svc.id)));
                }
                rows.push((Row::heading("Websites you added"), Act::None));
                for (i, c) in s.custom_services.iter().enumerate() {
                    rows.push((
                        Row::new(format!("Remove {}", c.name), Value::Do(Do::Remove)).detail(c.url.clone()),
                        Act::RemoveSite(i),
                    ));
                }
                rows.push((Row::new("Add a website…", Value::Do(Do::Add)).detail("Needs a keyboard"), Act::AddSite));
            }
            2 => {
                self.folder_rows(&mut rows);
                rows.push((Row::new("Look again", Value::Do(Do::LookAgain)).detail(self.cores_note()), Act::Rescan));
                rows.push((Row::heading("Which games show"), Act::None));
                let systems = self.systems_found();
                let on = systems.iter().filter(|(sys, _)| !s.systems_off.contains(sys.id)).count();
                rows.push((
                    Row::new("Systems", Value::Open(format!("{on} of {}", systems.len())))
                        .detail("Turn a whole system off"),
                    Act::Open(Sub::Systems),
                ));
                rows.push((
                    Row::new("Hide demos, betas and prototypes", Value::Switch(s.hide_variants)),
                    Act::HideVariants,
                ));
                rows.push((
                    Row::new("One of each game", Value::Switch(s.one_of_each))
                        .detail("A game's regions and revisions shown as one"),
                    Act::OneOfEach,
                ));
                if s.one_of_each {
                    rows.push((Row::new("Region first", Value::Choice(s.region.label().into())), Act::Region));
                }
                rows.push((
                    Row::new("Box art from the internet", Value::Switch(s.fetch_art))
                        .detail("Found by each game's name at thumbnails.libretro.com, and kept"),
                    Act::FetchArt,
                ));
                rows.push((Row::heading("Which games kids see"), Act::None));
                let new = match s.new_games {
                    NewGames::Ask => "Wait for you",
                    NewGames::Allow => "Show at once",
                };
                rows.push((Row::new("New games", Value::Choice(new.into())), Act::NewGames));
                let waiting = self.shown_games().filter(|g| s.game_waiting(&g.key)).count();
                if waiting > 0 {
                    let label = if waiting == 1 {
                        "Allow the new game".to_owned()
                    } else {
                        format!("Allow all {waiting} new games")
                    };
                    rows.push((Row::new(label, Value::Do(Do::Allow)), Act::AllowAll));
                }
                // A system at a time: thousands of games in one list
                // would be no list at all.
                let mut by_system: Vec<(&'static crate::library::System, usize, usize)> = Vec::new();
                for g in self.shown_games() {
                    let allowed = usize::from(s.game_allowed(&g.key));
                    match by_system.iter_mut().find(|(sys, ..)| sys.id == g.system.id) {
                        Some(e) => {
                            e.1 += 1;
                            e.2 += allowed;
                        }
                        None => by_system.push((g.system, 1, allowed)),
                    }
                }
                by_system.sort_by_key(|(sys, ..)| sys.name);
                for (sys, n, allowed) in by_system {
                    rows.push((
                        Row::new(sys.name, Value::Open(format!("{allowed} of {n}"))).detail("For kids"),
                        Act::Open(Sub::System(sys.id)),
                    ));
                }
            }
            3 => {
                self.folder_rows(&mut rows);
                let shelves = &self.library.shelves;
                let n = shelves.len();
                rows.push((
                    Row::new("Look again", Value::Do(Do::LookAgain))
                        .detail(format!("{n} films and shows found: a folder of episodes is a show")),
                    Act::Rescan,
                ));
                rows.push((Row::heading("Which ones kids see"), Act::None));
                let new = match s.new_films {
                    NewGames::Ask => "Wait for you",
                    NewGames::Allow => "Show at once",
                };
                rows.push((Row::new("New films and shows", Value::Choice(new.into())), Act::NewFilms));
                let waiting = shelves.iter().filter(|f| s.film_waiting(&f.key)).count();
                if waiting > 0 {
                    let label = if waiting == 1 {
                        "Allow the new one".to_owned()
                    } else {
                        format!("Allow all {waiting} new ones")
                    };
                    rows.push((Row::new(label, Value::Do(Do::Allow)), Act::AllowAllFilms));
                }
                if n > 0 {
                    rows.push((Row::new(format!("Let kids watch all {n}"), Value::Do(Do::Allow)), Act::FilmsAll(true)));
                    rows.push((
                        Row::new(format!("Keep all {n} from kids"), Value::Do(Do::KeepFromKids)),
                        Act::FilmsAll(false),
                    ));
                    rows.push((Row::heading("A letter at a time with the shoulder buttons"), Act::None));
                }
                for f in shelves {
                    let what = match f.videos.len() {
                        1 => "A film".to_owned(),
                        e => format!("A show of {e} episodes"),
                    };
                    let mut row = Row::new(f.title.clone(), Value::Switch(s.film_allowed(&f.key))).detail(what);
                    if s.film_waiting(&f.key) {
                        row = row.badge("New");
                    }
                    rows.push((row, Act::Film(f.key.clone())));
                }
            }
            FOLDERS => {
                rows.push((Row::heading("Chanoma looks through everything in these"), Act::None));
                for (i, f) in s.folders.iter().enumerate() {
                    let (name, place) = self.said(f);
                    rows.push((
                        Row::new(name, Value::Open(String::new()))
                            .detail(format!("{place} · {}", self.folder_state(f))),
                        Act::Open(Sub::Folder(i)),
                    ));
                }
                if s.folders.is_empty() {
                    rows.push((Row::heading("None yet"), Act::None));
                }
                rows.push((Row::new("Add a folder…", Value::Do(Do::Add)).detail(ADD_DETAIL), Act::AddFolder));
                rows.push((
                    Row::new("Look again", Value::Do(Do::LookAgain)).detail("Checks every folder on disk"),
                    Act::Rescan,
                ));
                let mounted = self.mounted_drives();
                if !mounted.is_empty() {
                    rows.push((Row::heading("Connected drives"), Act::None));
                    rows.extend(mounted.into_iter().map(|d| self.unmount_row(d)));
                }
                if !self.drives.unopened.is_empty() {
                    rows.push((Row::heading("Drives that couldn't be opened"), Act::None));
                    for (i, u) in self.drives.unopened.iter().enumerate() {
                        rows.push((
                            Row::new(u.name.clone(), Value::Do(Do::TryAgain)).detail(u.why.clone()),
                            Act::TryDrive(i),
                        ));
                    }
                }
                rows.push((Row::heading("Not sure where your games are?"), Act::None));
                rows.push((
                    Row::new("Search every drive for games", Value::Open(String::new()))
                        .detail("Reads all of home and each drive plugged in: minutes, on a big drive"),
                    Act::FindGames,
                ));
            }
            5 => {
                let heading = if self.controllers.len() > 1 {
                    "Connected · press any button on a controller to see which one is in hand"
                } else {
                    "Connected"
                };
                rows.push((Row::heading(heading), Act::None));
                if self.controllers.is_empty() {
                    rows.push((Row::new("No controllers are on", Value::None), Act::None));
                }
                for p in &self.controllers {
                    let display_name = self.controller_display_name(p);
                    let battery = p
                        .battery
                        .map_or(String::new(), |(b, c)| format!(" · {b}%{}", if c { " charging" } else { "" }));
                    let how = match p.source {
                        Source::SetUp => "Custom button layout",
                        Source::Database => "Standard layout",
                        Source::Kernel => "Linux default layout",
                    };
                    let labels = ButtonLabels::family_name(self.controller_family(p));
                    let mut row =
                        Row::new(format!("{}: {display_name}", player_slot_label(p.slot)), Value::Open(String::new()))
                            .detail(format!(
                                "{}{battery} · {labels} · {how}",
                                if p.bluetooth { "Bluetooth" } else { "USB" }
                            ));
                    if self.in_hand == Some(p.id) && self.family != crate::pad::Family::Keyboard {
                        row = row.badge("In hand");
                    }
                    rows.push((row, Act::Open(Sub::Controller(p.id))));
                }
                if self.controllers.len() > 1 {
                    rows.push((
                        Row::new("Player order", Value::Open(String::new()))
                            .detail("Choose which controller is Player 1, Player 2, and so on"),
                        Act::Open(Sub::PlayerOrder),
                    ));
                }
                rows.push((Row::new("Pair a controller…", Value::Do(Do::Pair)).detail("Bluetooth"), Act::Pair));
                let confirm = match s.confirm {
                    Confirm::Auto => "As printed",
                    Confirm::Bottom => "Bottom button",
                    Confirm::Right => "Right button",
                };
                rows.push((
                    Row::new("The button that says yes", Value::Choice(confirm.into())).detail(
                        "As printed uses A on the right for Nintendo, A at the bottom for Xbox and ✕ for PlayStation",
                    ),
                    Act::Confirm,
                ));
            }
            6 => {
                rows.push((Row::new("Change the PIN…", Value::Do(Do::ChangePin)), Act::ChangePin));
                rows.push((
                    Row::new("Lock grown-up mode after", Value::Choice(format!("{} minutes", s.relock_minutes)))
                        .detail("Untouched; never during a film or game"),
                    Act::Relock,
                ));
                rows.push((Row::new("Lock now", Value::Do(Do::Lock)).detail("Back to kids' mode"), Act::Lock));
            }
            DISPLAY => self.display_rows(&mut rows),
            SOUND => self.sound_rows(&mut rows),
            _ => {
                let tv_note = if s.lg_tv.is_paired() {
                    if s.lg_tv.enabled { format!("HDMI {}", s.lg_tv.clamped_hdmi()) } else { "Off".into() }
                } else {
                    "Not set up".into()
                };
                let tv_detail = if s.lg_tv.is_paired() {
                    format!(
                        "{} · {}",
                        s.lg_tv.display_name(),
                        if s.lg_tv.enabled { "Auto-wake & switch on" } else { "Auto-wake & switch off" }
                    )
                } else if let Some(edid) = &self.lgtv.edid {
                    match edid.hdmi_input {
                        Some(p) => format!("LG TV detected on HDMI {p} · Set up wake and input switching"),
                        None => "LG display detected · Set up wake and input switching".into(),
                    }
                } else {
                    "Wake an LG webOS TV and switch to this HDMI input over the network".into()
                };
                rows.push((Row::new("LG TV (LAN)", Value::Open(tv_note)).detail(tv_detail), Act::Open(Sub::LgTv)));
                let leave = if self.config.tv {
                    Row::new("Log Out", Value::Do(Do::LogOut)).detail("Back to the login screen")
                } else {
                    Row::new("Leave Chanoma", Value::Do(Do::Leave)).detail("Back to the desktop")
                };
                rows.push((leave, Act::Leave));
                rows.push((Row::heading("Television"), Act::None));
                let (label, detail) = if !self.config.cec && self.cec.is_none() {
                    ("Use HDMI-CEC next time", "Off for this session (--no-cec)")
                } else if s.cec_enabled {
                    ("Use HDMI-CEC", "Chanoma uses the TV remote. Turn off to give other apps control.")
                } else {
                    ("Use HDMI-CEC", "Let Chanoma control the TV and use its remote")
                };
                rows.push((Row::new(label, Value::Switch(s.cec_enabled)).detail(detail), Act::CecEnabled));
                if s.cec_enabled {
                    rows.push((
                        Row::new("Wake TV with HDMI-CEC", Value::Switch(s.cec_wake)).detail(self.cec_status_detail()),
                        Act::CecWake,
                    ));
                    if self.cec_ready() {
                        rows.push((
                            Row::new("Wake TV now", Value::Do(Do::WakeTv))
                                .detail("Turn on the TV and switch to Chanoma"),
                            Act::WakeTv,
                        ));
                    }
                    if let Some((first, others)) = self.cec_problems.split_first() {
                        rows.push((Row::new("Retry HDMI-CEC", Value::Do(Do::TryAgain)).detail(first), Act::RetryCec));
                        for problem in others {
                            rows.push((Row::new("Another HDMI-CEC problem", Value::None).detail(problem), Act::None));
                        }
                    }
                }
                rows.push((Row::heading("About"), Act::None));
                rows.push((Row::new("Version", Value::Note(env!("CARGO_PKG_VERSION").into())), Act::None));
                // The databases' licence asks for their credit.
                rows.push((
                    Row::new("Games' years, genres and players", Value::Note("libretro-database".into()))
                        .detail("CC BY-SA 4.0, from the libretro project's contributors"),
                    Act::None,
                ));
            }
        }
        rows
    }

    /// When an adapter changes, its retry or wake row may go away under
    /// the controller. Keep the focus on a visible row.
    pub(super) fn refresh_cec_focus(&mut self) {
        if self.screen != Screen::GrownUps || !self.grownups.in_list || self.grownups.section != SECTIONS.len() - 1 {
            return;
        }
        let rows = self.list_rows();
        if rows.get(self.grownups.row).is_none_or(|(row, _)| row.heading)
            && let Some(i) = rows.iter().position(|(_, act)| matches!(act, Act::CecWake))
        {
            self.grownups.row = i;
            self.focus = self.grownups.focus();
        }
    }

    /// The rows showing: a page opened from a row's, else the section's.
    fn list_rows(&self) -> Vec<(Row, Act)> {
        let rows = match &self.grownups.sub {
            Some(sub) => self.sub_rows(sub),
            None => self.section_rows(self.grownups.section),
        };
        // A chevron goes into a page, and only a chevron does.
        for (row, act) in &rows {
            debug_assert_eq!(
                matches!(row.value, Value::Open(_)),
                matches!(act, Act::Open(_) | Act::GoFolders | Act::FindGames),
                "{:?}",
                row.label
            );
        }
        rows
    }

    fn unmount_row(&self, drive: MountedDrive) -> (Row, Act) {
        if self.unmounting(&drive) {
            return (Row::new(format!("Unmounting {}…", drive.name), Value::None), Act::None);
        }
        let detail = format!("{} · Reconnect to use its saved folders again", drive.at.display());
        (Row::new(format!("Unmount {}…", drive.name), Value::Do(Do::Unmount)).detail(detail), Act::Unmount(drive))
    }

    /// What the confirm and back buttons do where the focus is.
    pub fn grownups_hints(&self) -> Vec<(Button, String)> {
        let page = self.grownups_page();
        let back = if !self.settings.setup_done && !self.grownups.in_list { "Done" } else { "Back" };
        let mut h = self.hints(page.ok_word(self.grownups.focus()).unwrap_or_default(), Some(back));
        // On a connected controller row with vibration, North buzzes THAT pad
        // so you can tell identical controllers apart right from the list.
        if self.grownups.in_list
            && let Some(id) = self.focused_buzzable_controller()
            && self.controllers.iter().any(|c| c.id == id && c.rumble)
        {
            h.push((Button::North, "Buzz".into()));
        }
        // Nothing to say where it does nothing.
        h.retain(|(_, word)| !word.is_empty());
        h
    }

    fn focused_buzzable_controller(&self) -> Option<u32> {
        if let Some(Sub::Controller(id)) = self.grownups.sub {
            return Some(id);
        }
        let rows = self.list_rows();
        match rows.get(self.grownups.row).map(|(_, a)| a) {
            Some(Act::Open(Sub::Controller(id)) | Act::ControllerSlot(id)) => Some(*id),
            _ => None,
        }
    }

    fn controller_display_name(&self, p: &crate::pad::PadInfo) -> String {
        let duplicate_name = self.controllers.iter().filter(|c| c.name == p.name).count() > 1;
        if duplicate_name && p.bluetooth && p.uniq.len() >= 5 {
            format!("{} ({})", p.name, p.uniq[p.uniq.len() - 5..].to_ascii_uppercase())
        } else {
            p.name.clone()
        }
    }

    fn set_controller_slot(&mut self, id: u32, target_slot: usize, cx: &mut Cx<Msg>) {
        let max_slots = self.controllers.len().min(crate::pad::SLOTS);
        if max_slots <= 1 {
            return;
        }
        let target_slot = target_slot.min(max_slots - 1);
        let Some(target_idx) = self.controllers.iter().position(|c| c.id == id) else { return };
        if self.controllers[target_idx].slot == target_slot {
            return;
        }
        let name = self.controllers[target_idx].name.clone();
        if let Some(pads) = &self.pads {
            pads.set_player_slot(id, target_slot);
        }
        let old_slot = self.controllers[target_idx].slot;
        if let Some(j) = self.controllers.iter().position(|c| c.slot == target_slot) {
            self.controllers[j].slot = old_slot;
        }
        self.controllers[target_idx].slot = target_slot;
        self.controllers.sort_by_key(|c| (c.slot, c.id));
        // On the Player order page, keep focus on the controller being moved so
        // repeated Left/Right presses walk it cleanly across slots.
        if self.grownups.sub == Some(Sub::PlayerOrder)
            && let Some(row) = self.list_rows().iter().position(|(_, a)| *a == Act::ControllerSlot(id))
        {
            self.grownups.row = row;
        }
        self.toast_note(crate::ui::Note::Controller, format!("Player {} is now {name}", target_slot + 1), cx);
    }

    fn buzz_controller(&mut self, id: u32, cx: &mut Cx<Msg>) {
        let Some(p) = self.controllers.iter().find(|c| c.id == id).cloned() else { return };
        if !p.rumble {
            return;
        }
        if let Some(pads) = &self.pads {
            pads.rumble(p.slot, 0x8000, 0x8000, 220);
        }
        self.toast_note(crate::ui::Note::Controller, format!("Buzzed Player {}: {}", p.slot + 1, p.name), cx);
    }

    /// Each system with games found (shown or not), and how many.
    fn systems_found(&self) -> Vec<(&'static crate::library::System, usize)> {
        let mut out: Vec<(&'static crate::library::System, usize)> = Vec::new();
        for g in &self.library.games {
            match out.iter_mut().find(|(s, _)| s.id == g.system.id) {
                Some(e) => e.1 += 1,
                None => out.push((g.system, 1)),
            }
        }
        out.sort_by_key(|(s, _)| s.name);
        out
    }

    fn sub_rows(&self, sub: &Sub) -> Vec<(Row, Act)> {
        let s = &self.settings;
        let games = |n: usize| if n == 1 { "1 game".to_owned() } else { format!("{n} games") };
        let mut rows = Vec::new();
        match sub {
            Sub::Systems => {
                rows.push((Row::heading("Systems with games"), Act::None));
                for (sys, n) in self.systems_found() {
                    rows.push((
                        Row::new(sys.name, Value::Switch(!s.systems_off.contains(sys.id))).detail(games(n)),
                        Act::SystemOn(sys.id),
                    ));
                }
            }
            Sub::System(id) => {
                let here: Vec<&crate::library::Game> = self.shown_games().filter(|g| g.system.id == *id).collect();
                let name = crate::library::SYSTEMS.iter().find(|x| x.id == *id).map_or("", |x| x.name);
                rows.push((Row::heading(name), Act::None));
                rows.push((
                    Row::new(format!("Let kids play all {}", here.len()), Value::Do(Do::Allow)),
                    Act::KidsAll(id),
                ));
                rows.push((
                    Row::new(format!("Keep all {} from kids", here.len()), Value::Do(Do::KeepFromKids)),
                    Act::KidsNone(id),
                ));
                rows.push((
                    Row::heading(format!("{}, a letter at a time with the shoulder buttons", games(here.len()))),
                    Act::None,
                ));
                for g in here {
                    let stem = g.path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let t = crate::collection::tags(&stem);
                    let mut detail = t.regions.join(", ");
                    if t.revision > 0 {
                        detail.push_str(if detail.is_empty() { "A revision" } else { ", a revision" });
                    }
                    if let Some(known) = g.info.as_ref().map(crate::metadata::Info::summary).filter(|s| !s.is_empty()) {
                        if !detail.is_empty() {
                            detail.push_str(" · ");
                        }
                        detail.push_str(&known);
                    }
                    let mut row = Row::new(g.title.clone(), Value::Switch(s.game_allowed(&g.key))).detail(detail);
                    if s.game_waiting(&g.key) {
                        row = row.badge("New");
                    }
                    rows.push((row, Act::Game(g.key.clone())));
                }
            }
            Sub::Found => {
                let f = self.finding.clone().unwrap_or_default();
                if f.running {
                    let at = if f.at.is_empty() { "your drives".to_owned() } else { f.at.clone() };
                    rows.push((Row::heading(format!("Looking in {at}… {} folders", f.folders)), Act::None));
                }
                let mut place = None;
                for found in &f.found {
                    if place != Some(&found.place) {
                        place = Some(&found.place);
                        rows.push((Row::heading(found.place.clone()), Act::None));
                    }
                    // Where it is, from the drive: its last two folders.
                    let parts: Vec<String> =
                        found.folder.iter().rev().take(2).map(|p| p.to_string_lossy().into_owned()).collect();
                    let at: Vec<&str> = parts.iter().rev().map(String::as_str).collect();
                    // One of the folders, or in one.
                    let added = self.looked_through(&found.folder).is_some();
                    rows.push((
                        Row::new(found.system.name, Value::Switch(added)).detail(format!(
                            "{} in {}",
                            games(found.games),
                            at.join(" › ")
                        )),
                        Act::UseFolder(found.folder.clone()),
                    ));
                }
                if !f.running && f.found.is_empty() {
                    rows.push((Row::heading("No games found"), Act::None));
                }
            }
            Sub::Folder(i) => {
                let Some(f) = s.folders.get(*i) else { return rows };
                let (name, place) = self.said(f);
                rows.push((Row::heading(place), Act::None));
                let at = self.folder_at(f).unwrap_or(f);
                rows.push((Row::new(at.display().to_string(), Value::None).detail(self.folder_state(f)), Act::None));
                rows.push((
                    Row::new("Look again", Value::Do(Do::LookAgain)).detail("Checks every folder on disk"),
                    Act::Rescan,
                ));
                if let Some(mounted) = self.folder_at(f)
                    && let Some(drive) = self
                        .mounted_drives()
                        .into_iter()
                        .filter(|d| mounted.starts_with(&d.at))
                        .max_by_key(|d| d.at.components().count())
                {
                    rows.push(self.unmount_row(drive));
                }
                rows.push((
                    Row::new(format!("Remove {name}"), Value::Do(Do::Remove))
                        .detail("Its games, films and shows leave Chanoma; nothing is deleted"),
                    Act::RemoveFolder(*i),
                ));
            }
            Sub::Controller(id) => {
                let Some(p) = self.controllers.iter().find(|c| c.id == *id) else {
                    rows.push((Row::heading("Controller"), Act::None));
                    rows.push((Row::new("Controller disconnected", Value::None), Act::None));
                    return rows;
                };
                let transport = if p.bluetooth { "Bluetooth" } else { "USB" };
                let battery =
                    p.battery.map_or(String::new(), |(b, c)| format!(" · {b}%{}", if c { " charging" } else { "" }));
                let addr = if p.bluetooth && !p.uniq.is_empty() {
                    format!(" · {}", p.uniq.to_uppercase())
                } else {
                    String::new()
                };
                let how = match p.source {
                    Source::SetUp => "Custom button layout",
                    Source::Database => "Standard layout",
                    Source::Kernel => "Linux default layout",
                };
                let in_hand = self.in_hand == Some(p.id) && self.family != crate::pad::Family::Keyboard;
                let hand_note = if in_hand {
                    " · This is the controller in your hand".to_owned()
                } else if self.family != crate::pad::Family::Keyboard
                    && let Some(other) = self.in_hand.and_then(|hid| self.controllers.iter().find(|c| c.id == hid))
                {
                    format!(" · Currently pressing Player {}", other.slot + 1)
                } else {
                    String::new()
                };
                rows.push((Row::heading(player_slot_label(p.slot)), Act::None));
                let mut status = Row::new(transport, Value::Note(how.into()))
                    .detail(format!("{}{battery}{addr}{hand_note}", p.name));
                if in_hand {
                    status = status.badge("In hand");
                }
                rows.push((status, Act::None));
                if self.controllers.len() > 1 {
                    rows.push((
                        Row::new("Player slot", Value::Choice(player_slot_label(p.slot)))
                            .detail("Swap this controller into another player slot"),
                        Act::ControllerSlot(p.id),
                    ));
                }
                let override_choice = self.settings.controller_labels.get(&p.guid).copied().unwrap_or_default();
                rows.push((
                    Row::new("Button labels", Value::Choice(override_choice.choice_label(p.family)))
                        .detail("Controls the button letters and shapes shown on screen, and 'As printed' confirm"),
                    Act::ControllerLabels(p.id),
                ));
                if p.rumble {
                    rows.push((
                        Row::new("Test vibration", Value::Do(Do::TestRumble))
                            .detail("Give this controller a short buzz to check it"),
                        Act::TestRumble(p.id),
                    ));
                } else {
                    rows.push((Row::new("Vibration", Value::Note("Not supported".into())), Act::None));
                }
                rows.push((Row::heading("Button remapping"), Act::None));
                rows.push((
                    Row::new("Remap buttons…", Value::Do(Do::SetUp)).detail(
                        "Walk through each button and stick one by one. Stop pressing anything to cancel or skip.",
                    ),
                    Act::SetUp(p.id),
                ));
                if self.layouts.contains_key(&p.guid) {
                    rows.push((
                        Row::new("Reset button layout", Value::Do(Do::ResetLayout))
                            .detail("Go back to the standard layout for this controller"),
                        Act::ResetLayout(p.id),
                    ));
                }
            }
            Sub::PlayerOrder => {
                rows.push((
                    Row::heading("Left and right change player slots · press any button to see which is in hand"),
                    Act::None,
                ));
                for p in &self.controllers {
                    let battery = p
                        .battery
                        .map_or(String::new(), |(b, c)| format!(" · {b}%{}", if c { " charging" } else { "" }));
                    let mut row = Row::new(self.controller_display_name(p), Value::Choice(player_slot_label(p.slot)))
                        .detail(format!("{}{battery}", if p.bluetooth { "Bluetooth" } else { "USB" }));
                    if self.in_hand == Some(p.id) && self.family != crate::pad::Family::Keyboard {
                        row = row.badge("In hand");
                    }
                    rows.push((row, Act::ControllerSlot(p.id)));
                }
            }
            Sub::LgTv => {
                if s.lg_tv.is_paired() {
                    let hdmi = s.lg_tv.clamped_hdmi();
                    rows.push((Row::heading("Paired TV"), Act::None));
                    let mac_note = if s.lg_tv.mac.trim().is_empty() {
                        "MAC unknown (Wake-on-LAN unavailable)".to_owned()
                    } else {
                        format!("MAC {}", s.lg_tv.mac.trim())
                    };
                    rows.push((
                        Row::new(s.lg_tv.display_name().to_owned(), Value::Note(format!("HDMI {hdmi}")))
                            .detail(format!("{} · {mac_note} · HDMI {hdmi}", s.lg_tv.ip.trim())),
                        Act::None,
                    ));
                    rows.push((
                        Row::new("Auto-wake & switch TV", Value::Switch(s.lg_tv.enabled)).detail(
                            "Wake TV and switch to this HDMI input on login screen, launch, resume, or controller wake",
                        ),
                        Act::LgTvToggle,
                    ));
                    let hdmi_detail = match &self.lgtv.edid {
                        Some(edid) if edid.hdmi_input.is_some() => {
                            let port = edid.hdmi_input.unwrap();
                            match edid.name.as_deref() {
                                Some(name) => format!("EDID auto-detected HDMI {port} ({name})"),
                                None => format!("EDID auto-detected HDMI {port}"),
                            }
                        }
                        _ => "Which HDMI port on the LG TV this computer is plugged into".into(),
                    };
                    rows.push((
                        Row::new("HDMI input", Value::Choice(format!("HDMI {hdmi}"))).detail(hdmi_detail),
                        Act::LgTvHdmi,
                    ));
                    if self.lgtv.testing {
                        rows.push((
                            Row::new("Test wake & switch", Value::Note("Waking…".into()))
                                .detail("Sending Wake-on-LAN and switching HDMI input…"),
                            Act::None,
                        ));
                    } else {
                        rows.push((
                            Row::new("Test wake & switch", Value::Do(Do::TestTv))
                                .detail("Send Wake-on-LAN and switch the TV to the chosen HDMI input now"),
                            Act::LgTvTest,
                        ));
                    }
                    rows.push((
                        Row::new("Forget LG TV", Value::Do(Do::Forget))
                            .detail("Remove saved TV address, MAC and pairing key"),
                        Act::LgTvForget,
                    ));
                } else if let Some(pairing) = &self.lgtv.pairing {
                    rows.push((Row::heading("Pairing LG TV"), Act::None));
                    let (label, detail) = if pairing.prompted {
                        ("Waiting for your TV…", "Choose Accept on your LG TV screen to finish pairing Chanoma")
                    } else {
                        (
                            "Connecting to LG TV…",
                            "Make sure the TV is on, on the same network, and Mobile TV On is enabled",
                        )
                    };
                    rows.push((Row::new(label, Value::Note(pairing.ip.clone())).detail(detail), Act::None));
                    rows.push((Row::new("Cancel pairing", Value::Do(Do::Cancel)), Act::LgTvCancelPair));
                } else {
                    rows.push((Row::heading("Set up an LG webOS TV"), Act::None));
                    if self.lgtv.scanning {
                        rows.push((
                            Row::new("Find LG TV on network", Value::Note("Searching…".into()))
                                .detail("Looking for LG webOS TVs on the local network…"),
                            Act::None,
                        ));
                    } else {
                        let scan_detail = if self.lgtv.scanned && self.lgtv.discovered.is_empty() {
                            "No LG TVs answered. Turn on the TV and Mobile TV On / LG Connect Apps, or enter its IP."
                                .to_owned()
                        } else if let Some(edid) = &self.lgtv.edid {
                            match (edid.name.as_deref(), edid.hdmi_input) {
                                (Some(name), Some(p)) => {
                                    format!("EDID detected {name} on HDMI {p} · Turn on Mobile TV On / LG Connect Apps")
                                }
                                (_, Some(p)) => {
                                    format!("EDID detected LG TV on HDMI {p} · Turn on Mobile TV On / LG Connect Apps")
                                }
                                _ => "Turn on Mobile TV On / LG Connect Apps in the TV's network settings".to_owned(),
                            }
                        } else {
                            "Turn on Mobile TV On / LG Connect Apps in the TV's network settings".to_owned()
                        };
                        rows.push((
                            Row::new("Find LG TV on network", Value::Do(Do::FindTv)).detail(scan_detail),
                            Act::LgTvScan,
                        ));
                    }
                    if !self.lgtv.discovered.is_empty() {
                        rows.push((Row::heading("LG TVs found"), Act::None));
                        for (i, tv) in self.lgtv.discovered.iter().enumerate() {
                            let detail = match &tv.mac {
                                Some(mac) => format!("{} · MAC {mac} · Press to pair", tv.ip),
                                None => format!("{} · Press to pair", tv.ip),
                            };
                            rows.push((
                                Row::new(tv.display_name().to_owned(), Value::Do(Do::PairTv)).detail(detail),
                                Act::LgTvPairDiscovered(i),
                            ));
                        }
                    }
                    if let Some(err) = &self.lgtv.last_error {
                        rows.push((
                            Row::new("Last attempt", Value::Note("Failed".into())).detail(err.clone()),
                            Act::None,
                        ));
                    }
                    rows.push((
                        Row::new("Enter TV IP address…", Value::Do(Do::EnterIp))
                            .detail("Type the TV's local IP address (for example, 192.168.1.50)"),
                        Act::LgTvEnterIp,
                    ));
                }
            }
        }
        rows
    }

    /// Look for games at home and on every drive plugged in: what the
    /// files index knows at once, then what's there now.
    pub fn find_games(&mut self) {
        if self.finding.as_ref().is_some_and(|f| f.running) {
            return;
        }
        use crate::folders::PlaceKind;
        let places: Vec<(String, PathBuf)> = crate::folders::places(&self.config.home, &self.config.mounts)
            .into_iter()
            .filter(|p| matches!(p.kind, PlaceKind::Home | PlaceKind::Drive))
            .map(|p| (p.name, p.path))
            .collect();
        let found = self.finding.take().map(|f| f.found).unwrap_or_default();
        self.finding = Some(Finding { running: true, found, ..Finding::default() });
        let Some(tx) = self.sender.clone() else { return };
        let dirs = self.config.dirs.clone();
        log::info!("chanoma: looking for games in {} places", places.len());
        let _ = std::thread::Builder::new().name("chanoma-find".into()).spawn(move || {
            let mut index = dirs.open_index();
            let known = crate::library::find_games(&mut index, &places, false, &|_, _| {});
            if !known.is_empty() {
                tx.send(Msg::GamesFound(known, false));
            }
            let fresh = crate::library::find_games(&mut index, &places, true, &|at, n| {
                tx.send(Msg::Finding(at.to_owned(), n));
            });
            tx.send(Msg::GamesFound(fresh, true));
        });
    }

    fn cores_note(&self) -> String {
        let n = self.library.games.len();
        let cores = self.library.cores.found.len();
        let mut s = format!("{n} games found; {cores} game players installed");
        if self.library.unplayable > 0 {
            s.push_str(&format!("; {} games need a player that isn't", self.library.unplayable));
        }
        s
    }

    pub fn grownups_page(&self) -> Page {
        let rows: Vec<Row> = self.list_rows().into_iter().map(|(r, _)| r).collect();
        let title = match &self.grownups.sub {
            Some(Sub::Systems) => "Games › Systems".into(),
            Some(Sub::System(id)) => {
                let name = crate::library::SYSTEMS.iter().find(|x| x.id == *id).map_or("", |x| x.short);
                format!("Games › {name}")
            }
            Some(Sub::Found) => "Folders › Games on your drives".into(),
            Some(Sub::Folder(i)) => {
                let name = self.settings.folders.get(*i).map(|f| self.said(f).0).unwrap_or_default();
                format!("Folders › {name}")
            }
            Some(Sub::Controller(id)) => {
                let name = self
                    .controllers
                    .iter()
                    .find(|c| c.id == *id)
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| "Controller".into());
                format!("Controllers › {name}")
            }
            Some(Sub::PlayerOrder) => "Controllers › Player order".into(),
            Some(Sub::LgTv) => "Chanoma › LG TV (LAN)".into(),
            None if self.settings.setup_done => "Settings".into(),
            None => "Set up Chanoma".into(),
        };
        let mut p = Page {
            title,
            sections: SECTIONS.iter().map(|s| (*s).to_owned()).collect(),
            icons: SECTION_ICONS.to_vec(),
            section: self.grownups.section,
            rows,
            first: self.grownups.first,
            note: if self.settings.setup_done { String::new() } else { "Back when you're done".into() },
        };
        p.first = p.first_for(self.grownups.row.min(p.rows.len().saturating_sub(1)));
        p
    }

    pub fn grownups_input(&mut self, i: Input, cx: &mut Cx<Msg>) {
        let page = self.grownups_page();
        if !self.grownups.in_list {
            let st = &mut self.grownups;
            match i {
                Input::Dir(Dir::Up) => st.section = st.section.saturating_sub(1),
                Input::Dir(Dir::Down) => st.section = (st.section + 1).min(SECTIONS.len() - 1),
                Input::Dir(Dir::Right) | Input::Ok => {
                    st.in_list = true;
                    st.row = page.first_row();
                    st.first = 0;
                }
                Input::Back => {
                    self.leave_grownups(cx);
                    self.go(Screen::Home, cx);
                    return;
                }
                _ => {}
            }
            let st = &mut self.grownups;
            if st.section != page.section {
                st.row = 0;
                st.first = 0;
            }
            self.focus = self.grownups.focus();
            return;
        }
        let row = self.grownups.row;
        let rows = self.list_rows();
        let sub = self.grownups.sub.is_some();
        match i {
            Input::Dir(Dir::Up) => {
                let n = page.next(row, false);
                if n != row {
                    self.grownups.row = n;
                } else if !sub {
                    self.grownups.set_focus(Focus { row: self.grownups.section, col: 0 });
                }
            }
            Input::Dir(Dir::Down) => self.grownups.row = page.next(row, true),
            // A letter on or back through a long list.
            Input::Prev | Input::Next => self.grownups.row = page.next_letter(row, i == Input::Next),
            // Out of a page opened from a row, back on that row.
            Input::Back if sub => self.close_sub(),
            Input::Back => self.grownups.out_of_list(),
            Input::Dir(Dir::Left) | Input::Dir(Dir::Right) => {
                let forward = i == Input::Dir(Dir::Right);
                match rows.get(row).map(|(r, a)| (r.value.clone(), a.clone())) {
                    Some((Value::Choice(_), act)) => self.change(act, forward, cx),
                    // Into a page the way its chevron points, as the
                    // picker goes into a folder; never an action.
                    Some((Value::Open(_), act)) if forward => self.do_row(act, cx),
                    _ if !forward && sub => self.close_sub(),
                    _ if !forward => self.grownups.out_of_list(),
                    _ => {}
                }
            }
            Input::Ok => {
                if let Some((_, act)) = rows.get(row).cloned() {
                    self.do_row(act, cx);
                }
            }
            Input::Alt => {
                if let Some(id) = self.focused_buzzable_controller() {
                    self.buzz_controller(id, cx);
                }
            }
            _ => {}
        }
        let page = self.grownups_page();
        self.grownups.row = self.grownups.row.min(page.rows.len().saturating_sub(1));
        self.grownups.first = page.first;
        if self.screen == Screen::GrownUps && self.modal.is_none() {
            self.focus = self.grownups.focus();
        }
    }

    /// Back from a page opened from a row, to that row.
    fn close_sub(&mut self) {
        if self.grownups.sub == Some(Sub::LgTv) {
            self.cancel_lgtv_pair();
        }
        self.grownups.sub = None;
        self.grownups.row = self.grownups.back_to;
        self.grownups.first = 0;
    }

    /// Open a page from the row the focus is on.
    fn open_sub(&mut self, sub: Sub) {
        self.grownups.back_to = self.grownups.row;
        self.grownups.sub = Some(sub);
        self.grownups.first = 0;
        self.grownups.row = self.grownups_page().first_row();
    }

    /// Left or right on a choice.
    fn change(&mut self, act: Act, forward: bool, cx: &mut Cx<Msg>) {
        let l = &mut self.settings.limits;
        match act {
            Act::Region => {
                use crate::collection::Region;
                let all = [Region::Auto, Region::Usa, Region::Europe, Region::Japan];
                self.settings.region = cycle(&all, self.settings.region, forward);
                self.save_settings();
                self.reshow();
                return;
            }
            Act::Weekdays => {
                let v = cycle(&LIMITS, l.daily[0], forward);
                l.daily[..5].fill(v);
            }
            Act::Weekend => {
                let v = cycle(&LIMITS, l.daily[5], forward);
                l.daily[5..].fill(v);
            }
            Act::Bedtime => {
                let v = cycle(&BEDTIMES, l.bedtime.map(|b| b.from), forward);
                l.bedtime = v.map(|from| Bedtime { from, until: l.bedtime.map_or(7 * 60, |b| b.until) });
            }
            Act::Wake => {
                if let Some(b) = &mut l.bedtime {
                    b.until = cycle(&WAKES, b.until, forward);
                }
            }
            Act::NewGames => {
                self.settings.new_games = cycle(&[NewGames::Ask, NewGames::Allow], self.settings.new_games, forward);
            }
            Act::NewFilms => {
                self.settings.new_films = cycle(&[NewGames::Ask, NewGames::Allow], self.settings.new_films, forward);
            }
            Act::Confirm => {
                self.settings.confirm =
                    cycle(&[Confirm::Auto, Confirm::Bottom, Confirm::Right], self.settings.confirm, forward);
            }
            Act::ControllerLabels(id) => {
                if let Some(p) = self.controllers.iter().find(|c| c.id == id).cloned() {
                    let cur = self.settings.controller_labels.get(&p.guid).copied().unwrap_or_default();
                    let next = cycle(&ButtonLabels::ALL, cur, forward);
                    if next == ButtonLabels::Auto {
                        self.settings.controller_labels.remove(&p.guid);
                    } else {
                        self.settings.controller_labels.insert(p.guid.clone(), next);
                    }
                    if self.in_hand == Some(id) {
                        self.family = self.controller_family(&p);
                    }
                }
            }
            Act::ControllerSlot(id) => {
                let max_slots = self.controllers.len().min(crate::pad::SLOTS);
                if max_slots > 1
                    && let Some(p) = self.controllers.iter().find(|c| c.id == id)
                {
                    let target = if p.slot < max_slots {
                        if forward { (p.slot + 1) % max_slots } else { (p.slot + max_slots - 1) % max_slots }
                    } else if forward {
                        0
                    } else {
                        max_slots - 1
                    };
                    self.set_controller_slot(id, target, cx);
                }
                return;
            }
            Act::Relock => self.settings.relock_minutes = cycle(&RELOCKS, self.settings.relock_minutes, forward),
            Act::Volume => {
                self.step_volume(forward, cx);
                return;
            }
            Act::Display(name, what) => {
                self.step_display(&name, what, forward, cx);
                return;
            }
            Act::LgTvHdmi => {
                self.settings.lg_tv.hdmi_input = cycle(&[1u8, 2, 3, 4], self.settings.lg_tv.clamped_hdmi(), forward);
                self.save_settings();
                self.sync_greeter_tv();
                return;
            }
            _ => return,
        }
        self.save_settings();
        self.check_gate(cx);
    }

    fn do_row(&mut self, act: Act, cx: &mut Cx<Msg>) {
        match act {
            Act::Weekdays
            | Act::Weekend
            | Act::Bedtime
            | Act::Wake
            | Act::NewGames
            | Act::NewFilms
            | Act::Confirm
            | Act::ControllerLabels(_)
            | Act::ControllerSlot(_)
            | Act::Relock => {
                self.change(act, true, cx);
            }
            Act::Give(m) => {
                let now = self.now_secs();
                crate::rules::grant(&self.settings.limits, &mut self.usage, &self.local, now, m);
                self.save_usage();
                self.warned = 0;
                self.check_gate(cx);
                self.toast(format!("{m} more minutes today"), cx);
            }
            Act::Service(id) => {
                let s = &mut self.settings.services;
                if let Some(i) = s.iter().position(|x| x == id) {
                    s.remove(i);
                } else {
                    s.push(id.to_owned());
                }
                self.save_settings();
            }
            Act::RemoveSite(i) => self.open_menu(super::MenuKind::Remove(super::Removal::Site(i)), cx),
            Act::AddSite => {
                let w = cx.show_sheet(self.window);
                self.site = Some((w, String::new(), "https://".into()));
            }
            Act::Game(key) => {
                let s = &mut self.settings;
                if s.game_allowed(&key) {
                    s.games_allowed.remove(&key);
                    s.games_hidden.insert(key);
                } else {
                    s.games_hidden.remove(&key);
                    s.games_allowed.insert(key);
                }
                self.save_settings();
            }
            Act::Film(key) => {
                let s = &mut self.settings;
                if s.film_allowed(&key) {
                    s.films_allowed.remove(&key);
                    s.films_hidden.insert(key);
                } else {
                    s.films_hidden.remove(&key);
                    s.films_allowed.insert(key);
                }
                self.save_settings();
            }
            Act::AllowAllFilms => {
                let keys: Vec<String> = self
                    .library
                    .shelves
                    .iter()
                    .filter(|f| self.settings.film_waiting(&f.key))
                    .map(|f| f.key.clone())
                    .collect();
                self.settings.films_allowed.extend(keys);
                self.save_settings();
            }
            Act::FilmsAll(all) => {
                let keys: Vec<String> = self.library.shelves.iter().map(|f| f.key.clone()).collect();
                let s = &mut self.settings;
                for k in keys {
                    if all {
                        s.films_hidden.remove(&k);
                        s.films_allowed.insert(k);
                    } else {
                        s.films_allowed.remove(&k);
                        s.films_hidden.insert(k);
                    }
                }
                self.save_settings();
            }
            Act::AllowAll => {
                // Those that show: not the variants left out.
                let keys: Vec<String> =
                    self.shown_games().filter(|g| self.settings.game_waiting(&g.key)).map(|g| g.key.clone()).collect();
                self.settings.games_allowed.extend(keys);
                self.save_settings();
            }
            Act::Open(sub) => self.open_sub(sub),
            Act::FindGames => {
                self.find_games();
                self.open_sub(Sub::Found);
            }
            Act::UseFolder(folder) => {
                match self.settings.folders.iter().position(|f| {
                    self.folder_at(f).is_some_and(|p| p == &folder || p.canonicalize().is_ok_and(|p| p == folder))
                }) {
                    Some(i) => {
                        self.remove_folder(i);
                        self.save_settings();
                        self.rescan(cx);
                    }
                    None => {
                        self.add_folder(folder, cx);
                    }
                }
            }
            Act::SystemOn(id) => {
                let off = &mut self.settings.systems_off;
                if !off.remove(id) {
                    off.insert(id.to_owned());
                }
                self.save_settings();
                self.reshow();
            }
            Act::FetchArt => {
                self.settings.fetch_art = !self.settings.fetch_art;
                self.save_settings();
            }
            Act::HideVariants => {
                self.settings.hide_variants = !self.settings.hide_variants;
                self.save_settings();
                self.reshow();
            }
            Act::OneOfEach => {
                self.settings.one_of_each = !self.settings.one_of_each;
                self.save_settings();
                self.reshow();
            }
            Act::Region => self.change(act, true, cx),
            Act::KidsAll(id) | Act::KidsNone(id) => {
                let all = matches!(act, Act::KidsAll(_));
                let keys: Vec<String> =
                    self.shown_games().filter(|g| g.system.id == id).map(|g| g.key.clone()).collect();
                let s = &mut self.settings;
                for k in keys {
                    if all {
                        s.games_hidden.remove(&k);
                        s.games_allowed.insert(k);
                    } else {
                        s.games_allowed.remove(&k);
                        s.games_hidden.insert(k);
                    }
                }
                self.save_settings();
            }
            Act::RemoveFolder(i) => self.open_menu(super::MenuKind::Remove(super::Removal::Folder(i)), cx),
            Act::AddFolder => self.open_picker(super::picker::From::Settings(self.grownups.clone()), cx),
            Act::GoFolders => {
                let from = (self.grownups.section, self.grownups.row);
                self.grownups = State { section: FOLDERS, in_list: true, came_from: Some(from), ..State::default() };
                self.grownups.row = self.grownups_page().first_row();
            }
            Act::Rescan => {
                self.scan_folders(super::ScanMode::Full, cx);
                self.toast("Looking…", cx);
            }
            Act::TryDrive(i) => self.try_drive_again(i, cx),
            Act::Unmount(drive) => self.open_menu(super::MenuKind::Unmount(drive), cx),
            Act::Pair => self.start_pairing(cx),
            Act::SetUp(id) => self.start_setup(id, cx),
            Act::TestRumble(id) => self.buzz_controller(id, cx),
            Act::ResetLayout(id) => {
                if let Some(p) = self.controllers.iter().find(|c| c.id == id).cloned() {
                    self.layouts.remove(&p.guid);
                    super::state::save_layouts(&self.config.dirs, &self.layouts);
                    if let Some(pads) = &self.pads {
                        pads.set_layouts(self.layouts.clone());
                    }
                    self.toast_note(crate::ui::Note::Controller, format!("Reset {} to default layout", p.name), cx);
                }
            }
            // The PIN there is comes first: grown-up mode left on mustn't
            // be enough to take the PIN over.
            Act::ChangePin => self.ask_pin(super::AfterPin::NewPin, cx),
            Act::Lock => self.lock(cx),
            Act::Output(name) => {
                if let Some(a) = &self.audio {
                    let task = a.set_default_sink(&name);
                    cx.spawn(move || {
                        Msg::SoundDone("Couldn't change where sound comes out", task.wait().map_err(|e| e.to_string()))
                    });
                }
            }
            Act::Volume => self.step_volume(true, cx),
            Act::Display(name, what) => self.step_display(&name, what, true, cx),
            Act::Mute => {
                if let Some(a) = &self.audio
                    && let Some(d) = a.snapshot().default_output()
                {
                    let task = a.set_sink_mute(d.index, !d.muted);
                    cx.spawn(move || {
                        Msg::SoundDone("Couldn't mute it", task.wait().map(|_| ()).map_err(|e| e.to_string()))
                    });
                }
            }
            Act::CecEnabled => {
                self.settings.cec_enabled = !self.settings.cec_enabled;
                if self.settings.cec_enabled {
                    self.start_cec(cx);
                } else {
                    self.stop_cec();
                }
                self.save_settings();
            }
            Act::CecWake => {
                self.settings.cec_wake = !self.settings.cec_wake;
                self.save_settings();
            }
            Act::RetryCec => {
                self.toast_note(crate::ui::Note::Tv, super::CEC_RETRYING, cx);
                if let Some(cec) = &self.cec {
                    cec.retry();
                } else {
                    self.start_cec(cx);
                }
            }
            Act::WakeTv => self.wake_tv_now(cx),
            Act::Leave => {
                self.leave_grownups(cx);
                self.shutdown();
                cx.quit();
            }
            Act::LgTvScan => self.start_lgtv_scan(cx),
            Act::LgTvPairDiscovered(i) => {
                if let Some(tv) = self.lgtv.discovered.get(i).cloned() {
                    self.start_lgtv_pair(tv.ip, tv.name, tv.mac, cx);
                }
            }
            Act::LgTvEnterIp => self.open_tv_ip(cx),
            Act::LgTvCancelPair => self.cancel_lgtv_pair(),
            Act::LgTvToggle => {
                self.settings.lg_tv.enabled = !self.settings.lg_tv.enabled;
                self.save_settings();
                self.sync_greeter_tv();
            }
            Act::LgTvHdmi => self.change(act, true, cx),
            Act::LgTvTest => self.maybe_wake_tv(true, cx),
            Act::LgTvForget => self.open_menu(super::MenuKind::Remove(super::Removal::LgTv), cx),
            Act::None => {}
        }
    }

    /// Remove what a grown-up said yes to removing.
    pub fn remove(&mut self, what: super::Removal, cx: &mut Cx<Msg>) {
        match what {
            super::Removal::Folder(i) if i < self.settings.folders.len() => {
                let f = self.remove_folder(i);
                self.save_settings();
                self.rescan(cx);
                self.close_sub();
                self.toast(format!("Removed {}: nothing was deleted", self.said(&f).0), cx);
            }
            super::Removal::Site(i) if i < self.settings.custom_services.len() => {
                let c = self.settings.custom_services.remove(i);
                self.save_settings();
                self.toast(format!("Removed {}", c.name), cx);
            }
            super::Removal::LgTv => self.forget_lgtv(cx),
            _ => {}
        }
        let page = self.grownups_page();
        self.grownups.row = self.grownups.row.min(page.rows.len().saturating_sub(1));
        self.grownups.first = page.first;
        self.focus = self.grownups.focus();
    }

    fn remove_folder(&mut self, i: usize) -> PathBuf {
        let saved = self.settings.folders.remove(i);
        self.settings.folder_volumes.remove(&saved);
        self.resolved_folders.remove(&saved);
        saved
    }

    /// Add `dir` to the folders, unless it's one or in one already (a toast
    /// says which), and look through it: whether it was added. A folder
    /// holding some already is added beside them: each file is the nearer
    /// folder's, so their games keep what kids may play and where they were
    /// left.
    pub fn add_folder(&mut self, dir: PathBuf, cx: &mut Cx<Msg>) -> bool {
        let (name, _) = self.said(&dir);
        if let Some(f) = self.settings.folders.iter().find(|f| *f == &dir).or_else(|| self.looked_through(&dir)) {
            let msg = if f == &dir || self.folder_at(f) == Some(&dir) {
                format!("{name} is one of your folders already")
            } else {
                format!("{name} is looked through already, as part of {}", self.said(f).0)
            };
            self.toast(msg, cx);
            return false;
        }
        log::info!("chanoma: folder added: {}", dir.display());
        self.settings.folders.push(dir);
        self.save_settings();
        self.rescan(cx);
        self.toast(format!("Added {name}: looking through it"), cx);
        true
    }

    /// Back from adding a folder: the focus on *Add a folder…*, where it
    /// was (the folder added is a row above it now), so pressing again
    /// adds another.
    pub fn back_on_add(&mut self) {
        if let Some(r) = self.list_rows().iter().position(|(_, a)| *a == Act::AddFolder) {
            self.grownups.row = r;
        }
        self.grownups.first = self.grownups_page().first;
        self.focus = self.grownups.focus();
    }

    // Sound: where it comes out, and how loud. Through the session's
    // PipeWire (pipewire-pulse), as Settings' Sound has it; connected while
    // the settings show, so nothing listens to the sound server during a
    // game or a film.

    /// Connect to the sound server, unless Chanoma plays without sound.
    fn connect_sound(&mut self) {
        if self.audio.is_some() || self.config.silent {
            return;
        }
        let tx = self.sender.clone();
        self.audio = Some(aizome_sys::audio::Audio::new(aizome_sys::Wake::new(move || {
            if let Some(t) = &tx {
                t.send(Msg::Sound);
            }
        })));
    }

    fn sound_rows(&self, rows: &mut Vec<(Row, Act)>) {
        use aizome_sys::audio::{AudioDevice, bus_words, device_name};
        let state = self.audio.as_ref().map(|a| a.snapshot());
        let Some(state) = state.filter(|s| s.available) else {
            let why =
                if self.config.silent { "Chanoma was started without sound" } else { "Waiting for the sound server" };
            rows.push((Row::new("Sound", Value::Note("Not connected".into())).detail(why), Act::None));
            return;
        };
        let outputs: Vec<&AudioDevice> = state.sinks.iter().filter(|d| !d.is_monitor).collect();
        rows.push((Row::heading("Sound comes out of"), Act::None));
        if outputs.is_empty() {
            rows.push((
                Row::new("Nothing to play sound through", Value::Note(String::new()))
                    .detail("Is the TV on, and its cable in?"),
                Act::None,
            ));
        }
        for d in &outputs {
            let mut parts: Vec<&str> = Vec::new();
            let bus = bus_words(d);
            if !bus.is_empty() {
                parts.push(bus);
            }
            if !d.ports.is_empty() && d.ports.iter().all(|p| p.available == Some(false)) {
                parts.push("Nothing plugged in");
            }
            rows.push((
                Row::new(device_name(d, &outputs), Value::Picked(d.is_default)).detail(parts.join(" · ")),
                Act::Output(d.name.clone()),
            ));
        }
        if let Some(d) = state.default_output() {
            rows.push((Row::heading("How loud"), Act::None));
            rows.push((Row::new("Volume", Value::Choice(format!("{:.0}%", d.volume * 100.0))), Act::Volume));
            rows.push((Row::new("Mute", Value::Switch(d.muted)), Act::Mute));
        }
    }

    /// Each display on: its size of things, resolution and refresh rate.
    fn display_rows(&self, rows: &mut Vec<(Row, Act)>) {
        use super::display::{self, Setting};
        let why = match &self.displays.listed {
            Some(Ok(list)) => {
                let on: Vec<&aizome_ipc::OutputInfo> =
                    list.iter().filter(|o| o.enabled && o.mirror.is_none() && o.current_mode.is_some()).collect();
                for o in &on {
                    let Some(m) = &o.current_mode else { continue };
                    let act = |what| Act::Display(o.name.clone(), what);
                    rows.push((Row::heading(display::title(o)), Act::None));
                    rows.push((
                        Row::new("Size of things", Value::Choice(display::scale_words(o.scale, m)))
                            .detail("Larger to see from the sofa; Chanoma's own screens stay as they are"),
                        act(Setting::Size),
                    ));
                    rows.push((
                        Row::new("Resolution", Value::Choice(display::size_words(o, m))),
                        act(Setting::Resolution),
                    ));
                    rows.push((Row::new("Refresh rate", Value::Choice(display::hz(m.refresh))), act(Setting::Refresh)));
                }
                if !on.is_empty() {
                    return;
                }
                ("No display on", "Is the TV on, and its cable in?")
            }
            Some(Err(_)) => ("Not connected", "The compositor didn't answer"),
            None if self.config.compositor => ("Asking…", ""),
            None => ("Not connected", "Chanoma isn't talking to the compositor"),
        };
        rows.push((Row::new("Displays", Value::Note(why.0.into())).detail(why.1), Act::None));
    }

    /// The output's volume a step up or down, up to its full volume.
    fn step_volume(&mut self, up: bool, cx: &mut Cx<Msg>) {
        let Some(a) = &self.audio else { return };
        let Some(d) = a.snapshot().default_output().cloned() else { return };
        let step = if up { VOLUME_STEP } else { -VOLUME_STEP };
        let v = ((d.volume + step) / VOLUME_STEP).round() * VOLUME_STEP;
        let task = a.set_sink_volume(d.index, v.clamp(0.0, 1.0));
        cx.spawn(move || Msg::SoundDone("Couldn't change the volume", task.wait().map_err(|e| e.to_string())));
    }

    pub fn sound_done(&mut self, what: &'static str, result: Result<(), String>, cx: &mut Cx<Msg>) {
        if let Err(e) = result {
            log::warn!("chanoma: {what}: {e}");
            self.toast(what, cx);
        }
    }

    /// Games' and Films' way to the folders: which, and adding one.
    fn folder_rows(&self, rows: &mut Vec<(Row, Act)>) {
        let names: Vec<String> = self.settings.folders.iter().map(|f| self.said(f).0).collect();
        let which = if names.is_empty() { "None yet".to_owned() } else { names.join(", ") };
        rows.push((Row::heading("Folders"), Act::None));
        rows.push((Row::new("Your folders", Value::Open(names.len().to_string())).detail(which), Act::GoFolders));
        rows.push((Row::new("Add a folder…", Value::Do(Do::Add)).detail(ADD_DETAIL), Act::AddFolder));
    }

    /// How one of the folders is: being looked through, its drive out, or
    /// what it holds.
    fn folder_state(&self, f: &std::path::Path) -> String {
        if let Some(l) = &self.looking
            && l.folder.as_deref() == Some(f)
        {
            let files = crate::ui::grouped(l.files);
            return match l.parts {
                Some((done, n)) => format!("Looking through it: {done} of its {n} folders, {files} files"),
                None => format!("Looking through it: {} folders, {files} files so far", crate::ui::grouped(l.folders)),
            };
        }
        match self.library.held.iter().find(|h| h.folder == f) {
            Some(h) if !h.here => match self.drives.of_folder(f, &self.config.mounts) {
                Some(super::drives::DriveIs::Opening(name)) => format!("Opening its drive, {name}…"),
                Some(super::drives::DriveIs::Unopened(name)) => format!("Its drive, {name}, couldn't be opened"),
                None => "Not plugged in".into(),
            },
            Some(h) => crate::folders::held_word(h),
            None => "Not looked through yet".into(),
        }
    }

    pub fn add_site(&mut self, cx: &mut Cx<Msg>) {
        let Some((w, name, url)) = self.site.take() else { return };
        let (name, url) = (name.trim().to_owned(), url.trim().to_owned());
        if name.is_empty() || !crate::services::valid_url(&url) {
            self.site = Some((w, name, url));
            return;
        }
        cx.close_window(w);
        self.settings.custom_services.push(CustomService { name, url });
        self.save_settings();
    }

    // Pairing.

    pub fn start_pairing(&mut self, cx: &mut Cx<Msg>) {
        self.pairing_session += 1;
        let session = self.pairing_session;
        let tx = self.sender.clone();
        let bt = aizome_sys::bluetooth::Bluetooth::for_pairing(aizome_sys::Wake::new(move || {
            if let Some(t) = &tx {
                t.send(Msg::Bluetooth(session));
            }
        }));
        let target = Arc::new(Mutex::new(None::<String>));
        let trusted = Arc::new(Mutex::new(HashSet::new()));
        let pairing = Pairing {
            bt,
            adapter: None,
            search: Search::Idle,
            agent: AgentState::Idle,
            radio: None,
            busy: None,
            target,
            trusted,
            errors: HashMap::new(),
            show_all: false,
            rows: Vec::new(),
            selected: PairAct::None,
            revision: 0,
            row: 0,
            first: 0,
            menu_device: None,
            connected: 0,
        };
        self.pairing = Some(pairing);
        self.go(Screen::Pairing, cx);
        self.bluetooth_changed(session);
    }

    pub fn bluetooth_changed(&mut self, session: u64) {
        if session != self.pairing_session {
            return;
        }
        let Some(p) = &mut self.pairing else { return };
        let state = p.bt.snapshot();
        {
            let mut trusted = p.trusted.lock().unwrap_or_else(|e| e.into_inner());
            trusted.clear();
            for d in &state.devices {
                if d.paired && d.trusted {
                    trusted.insert(d.path.clone());
                }
            }
        }
        p.update_agent(state.available);
        p.update_search(&state);
        self.sync_bt_controllers();
        self.refresh_pairing_rows(&state);
    }

    pub fn bluetooth_done(
        &mut self,
        session: u64,
        device: String,
        name: String,
        op: PairOp,
        result: Result<(), String>,
        cx: &mut Cx<Msg>,
    ) {
        if session != self.pairing_session {
            return;
        }
        let Some(p) = &mut self.pairing else { return };
        let Some((busy_path, busy_op)) = p.busy.as_ref().cloned() else { return };
        if busy_path != device || busy_op != op {
            return;
        }
        p.busy = None;
        *p.target.lock().unwrap_or_else(|e| e.into_inner()) = None;
        match result {
            Ok(()) => {
                p.errors.remove(&device);
                match op {
                    PairOp::Pair => self.toast_note(crate::ui::Note::Controller, format!("{name} paired"), cx),
                    PairOp::Connect => self.toast_note(crate::ui::Note::Controller, format!("{name} connected"), cx),
                    PairOp::Disconnect => {
                        self.toast_note(crate::ui::Note::Controller, format!("{name} disconnected"), cx)
                    }
                    PairOp::Forget => self.toast_note(crate::ui::Note::Controller, format!("Forgot {name}"), cx),
                    PairOp::Repair => {
                        p.restart_search();
                        self.toast_note(
                            crate::ui::Note::Controller,
                            format!("Forgot {name} — put it in pairing mode"),
                            cx,
                        );
                    }
                }
            }
            Err(e) => {
                log::warn!("chanoma: Bluetooth {op:?} on {device}: {e}");
                // A failed first connection can remove the new bond and
                // its row before this reply arrives.
                let action = match op {
                    PairOp::Pair => "pair",
                    PairOp::Connect => "connect to",
                    PairOp::Disconnect => "disconnect",
                    PairOp::Forget | PairOp::Repair => "forget",
                };
                let message = format!("Couldn't {action} {name} — {e}");
                if matches!(op, PairOp::Pair | PairOp::Connect) {
                    p.errors.insert(device, e);
                }
                self.toast_note(crate::ui::Note::Controller, message, cx);
            }
        }
        if let Some(p) = &mut self.pairing
            && p.search == Search::Paused
        {
            p.search = Search::Idle;
        }
        self.bluetooth_changed(session);
    }

    fn pairing_rows(&self, state: &BluetoothState) -> Vec<(Row, PairAct)> {
        let mut rows = Vec::new();
        let Some(p) = &self.pairing else { return rows };
        if p.adapter.is_none() {
            rows.push((Row::heading("Bluetooth"), PairAct::None));
            rows.push((
                Row::new("No Bluetooth here", Value::None).detail("Connect a Bluetooth adapter to pair controllers"),
                PairAct::None,
            ));
            return rows;
        }
        match p.search {
            Search::Idle | Search::SwitchingOn => {
                rows.push((Row::heading("Bluetooth"), PairAct::None));
                rows.push((Row::new("Switching Bluetooth on…", Value::None), PairAct::None));
                return rows;
            }
            Search::Off => {
                rows.push((Row::heading("Bluetooth"), PairAct::None));
                rows.push((
                    Row::new("Bluetooth is off", Value::Do(Do::TryAgain))
                        .detail("Press to try switching Bluetooth on again"),
                    PairAct::RetryRadio,
                ));
                return rows;
            }
            Search::Refused => {
                rows.push((Row::heading("Bluetooth"), PairAct::None));
                rows.push((
                    Row::new("Bluetooth isn't looking for controllers", Value::Do(Do::TryAgain))
                        .detail("Press to try looking again"),
                    PairAct::RetryRadio,
                ));
                return rows;
            }
            Search::Asked | Search::Looking | Search::Paused | Search::Stopping => {}
        }
        if let AgentState::Failed(reason) = &p.agent {
            rows.push((Row::heading("Bluetooth"), PairAct::None));
            rows.push((
                Row::new("Couldn't set up pairing", Value::Do(Do::TryAgain)).detail(reason.clone()),
                PairAct::RetryAgent,
            ));
            return rows;
        }
        if !matches!(p.agent, AgentState::Ready) || matches!(p.search, Search::Asked | Search::Stopping) {
            rows.push((Row::heading("Bluetooth"), PairAct::None));
            rows.push((Row::new("Getting ready to pair…", Value::None), PairAct::None));
            return rows;
        }

        let mut nearby_pads: Vec<&aizome_sys::bluetooth::Device> = state
            .devices
            .iter()
            .filter(|d| {
                !d.paired && d.is_controller() && (d.has_name || d.kind == aizome_sys::bluetooth::DeviceKind::Gamepad)
            })
            .collect();
        nearby_pads.sort_by(|a, b| {
            b.rssi
                .unwrap_or(i16::MIN)
                .cmp(&a.rssi.unwrap_or(i16::MIN))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });

        rows.push((Row::heading("Nearby controllers"), PairAct::None));
        if nearby_pads.is_empty() {
            rows.push((
                Row::new("Looking for controllers…", Value::None).detail(
                    "Put your controller in pairing mode, then choose it below · 8BitDo: Start+Y or Start+X, then hold Pair · Xbox: hold Pair · Switch: hold Sync",
                ),
                PairAct::None,
            ));
        } else {
            for d in &nearby_pads {
                rows.push(nearby_device_row(p, d));
            }
        }

        let paired: Vec<&aizome_sys::bluetooth::Device> =
            state.devices.iter().filter(|d| d.paired && (d.is_controller() || p.show_all)).collect();
        if !paired.is_empty() {
            rows.push((Row::heading("Paired controllers"), PairAct::None));
            for d in &paired {
                rows.push(paired_device_row(p, d, live_controller_for(&self.controllers, d)));
            }
        }

        if p.show_all {
            let mut others: Vec<&aizome_sys::bluetooth::Device> =
                state.devices.iter().filter(|d| !d.paired && !d.is_controller() && d.has_name).collect();
            others.sort_by(|a, b| {
                b.rssi
                    .unwrap_or(i16::MIN)
                    .cmp(&a.rssi.unwrap_or(i16::MIN))
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            rows.push((Row::heading("Other nearby Bluetooth devices"), PairAct::None));
            if others.is_empty() {
                rows.push((Row::new("None found yet", Value::None), PairAct::None));
            } else {
                for d in &others {
                    rows.push(nearby_device_row(p, d));
                }
            }
        }

        rows.push((Row::heading("More"), PairAct::None));
        rows.push((
            Row::new("Show other Bluetooth devices", Value::Switch(p.show_all))
                .detail("Turn on if your controller doesn't appear under Nearby controllers"),
            PairAct::ToggleShowAll,
        ));
        rows.push((
            Row::new("Look again", Value::Do(Do::LookAgain)).detail("Restart Bluetooth discovery"),
            PairAct::LookAgain,
        ));
        rows
    }

    pub fn pairing_page(&self) -> Page {
        let (rows, row, first, note) = match &self.pairing {
            None => (Vec::new(), 0, 0, String::new()),
            Some(p) => {
                let note = if let Some((_, op)) = &p.busy {
                    op.verb().to_owned()
                } else if p.adapter.is_none() {
                    "No Bluetooth".into()
                } else {
                    match p.search {
                        Search::Idle | Search::SwitchingOn => "Switching Bluetooth on…".into(),
                        Search::Off => "Bluetooth is off".into(),
                        Search::Refused => "Couldn't look".into(),
                        _ if matches!(p.agent, AgentState::Failed(_)) => "Couldn't set up pairing".into(),
                        Search::Asked | Search::Stopping | Search::Looking => "Looking…".into(),
                        Search::Paused => "Paused".into(),
                    }
                };
                (p.rows.iter().map(|(r, _)| r.clone()).collect(), p.row, p.first, note)
            }
        };
        let mut page = Page {
            title: "Controllers › Pair a controller".into(),
            sections: SECTIONS.iter().map(|s| (*s).to_owned()).collect(),
            icons: SECTION_ICONS.to_vec(),
            section: CONTROLLERS,
            rows,
            first,
            note,
        };
        if !page.rows.is_empty() {
            page.first = page.first_for(row);
        }
        page
    }

    pub fn pairing_hints(&self, page: &Page) -> Vec<(Button, String)> {
        let mut h = self.hints(page.ok_word(self.focus).unwrap_or_default(), Some("Back"));
        h.retain(|(_, word)| !word.is_empty());
        h
    }

    /// Resolve selection against the same actions the user saw. A device's
    /// signal strength (and thus its position) can change between presses.
    pub(super) fn refresh_pairing_rows(&mut self, state: &BluetoothState) {
        // BlueZ can report an ACL connection before HID is usable. Clear
        // the error once a live input device appears, or the row goes away.
        if let Some(p) = &mut self.pairing {
            p.errors.retain(|path, _| {
                state.device(path).is_some_and(|d| live_controller_for(&self.controllers, d).is_none())
            });
        }
        let rows = self.pairing_rows(state);
        let Some(p) = &mut self.pairing else { return };
        let position = |act: &PairAct| rows.iter().position(|(_, a)| a.follows(act));
        let row = match &p.selected {
            // Never let OK on a vanished controller pair its replacement.
            act @ (PairAct::Pair(_) | PairAct::Manage(_)) => position(act).or_else(|| position(&PairAct::LookAgain)),
            PairAct::None => None,
            act => position(act),
        }
        .or_else(|| rows.iter().position(|(row, _)| !row.heading))
        .unwrap_or(0);
        if p.rows.iter().map(|(_, a)| a).ne(rows.iter().map(|(_, a)| a)) {
            p.revision += 1;
        }
        p.rows = rows;
        p.select_row(row);
        self.sync_pairing_focus();
    }

    fn sync_pairing_focus(&mut self) {
        let first = self.pairing_page().first;
        if let Some(p) = &mut self.pairing {
            p.first = first;
            self.focus = Focus { row: p.row, col: 1 };
        }
    }

    pub fn pairing_input(&mut self, i: Input, cx: &mut Cx<Msg>) {
        let Some(p) = &mut self.pairing else { return };
        match i {
            Input::Dir(Dir::Up | Dir::Down) => {
                // Skip headings and passive status rows in the requested
                // direction, including an empty "Other nearby" section.
                let actionable = |&idx: &usize| p.rows[idx].1.actionable();
                let next = if i == Input::Dir(Dir::Up) {
                    (0..p.row).rev().find(actionable)
                } else {
                    (p.row + 1..p.rows.len()).find(actionable)
                };
                if let Some(row) = next {
                    p.select_row(row);
                    self.sync_pairing_focus();
                }
            }
            Input::Back | Input::Dir(Dir::Left) => self.stop_pairing(cx),
            Input::Dir(Dir::Right) | Input::Ok => {
                if let Some((_, act)) = p.rows.get(p.row)
                    && (i == Input::Ok || *act == PairAct::ToggleShowAll)
                {
                    let act = act.clone();
                    self.do_pair_row(act, cx);
                }
            }
            _ => {}
        }
    }

    pub(super) fn pairing_click(&mut self, row: usize, cx: &mut Cx<Msg>) {
        let Some(p) = &mut self.pairing else { return };
        if let Some((_, act)) = p.rows.get(row)
            && act.actionable()
        {
            p.select_row(row);
            self.sync_pairing_focus();
            self.input(Input::Ok, cx);
        }
    }

    fn do_pair_row(&mut self, act: PairAct, cx: &mut Cx<Msg>) {
        let Some(p) = &mut self.pairing else { return };
        match act {
            PairAct::None | PairAct::Busy(_) => return,
            PairAct::RetryRadio => p.search = Search::Idle,
            PairAct::RetryAgent => p.agent = AgentState::Idle,
            PairAct::LookAgain => p.restart_search(),
            PairAct::ToggleShowAll => p.show_all = !p.show_all,
            PairAct::Pair(path) => return self.run_pair_op(path, PairOp::Pair, cx),
            PairAct::Manage(path) => {
                if p.busy.is_some() {
                    return;
                }
                let state = p.bt.snapshot();
                let Some(d) = state.device(&path).filter(|d| d.paired) else {
                    return self.bluetooth_changed(self.pairing_session);
                };
                let name = if d.name.is_empty() { d.address.clone() } else { d.name.clone() };
                p.menu_device = Some(PairMenuDevice { path, name, connected: d.connected, trusted: d.trusted });
                p.revision += 1;
                return self.open_menu(super::MenuKind::BluetoothDevice, cx);
            }
        }
        self.bluetooth_changed(self.pairing_session);
    }

    pub fn bluetooth_menu(&self) -> (String, Vec<&'static str>) {
        let Some(dev) = self.pairing.as_ref().and_then(|p| p.menu_device.as_ref()) else {
            return (String::new(), Vec::new());
        };
        let items = if dev.connected {
            vec!["Disconnect", "Forget controller"]
        } else if !dev.trusted {
            // An untrusted paired entry is almost always an incomplete pairing:
            // offer a clean re-pair first.
            vec!["Forget and pair again", "Connect", "Forget controller"]
        } else {
            vec!["Connect", "Forget and pair again", "Forget controller"]
        };
        (dev.name.clone(), items)
    }

    pub fn bluetooth_menu_chosen(&mut self, choice: usize, cx: &mut Cx<Msg>) {
        let Some(dev) = self.pairing.as_ref().and_then(|p| p.menu_device.clone()) else { return };
        let op = match (dev.connected, dev.trusted, choice) {
            (true, _, 0) => PairOp::Disconnect,
            (true, _, _) => PairOp::Forget,
            (false, false, 0) => PairOp::Repair,
            (false, false, 1) => PairOp::Connect,
            (false, false, _) => PairOp::Forget,
            (false, true, 0) => PairOp::Connect,
            (false, true, 1) => PairOp::Repair,
            (false, true, _) => PairOp::Forget,
        };
        self.run_pair_op(dev.path, op, cx);
    }

    /// Passive couch-TV Bluetooth watcher: keep the adapter powered on so
    /// incoming Classic HID reconnects and kernel BLE HOGP auto-connects work
    /// without a mouse or keyboard, and if a controller's ACL link sits
    /// `Connected = true` without a live evdev pad for 3 s, kick HID open once.
    ///
    /// Never calls outbound `Connect()` on disconnected (`!d.connected`)
    /// devices: BlueZ keeps stale `RSSI` cached during discovery and refuses
    /// real inbound HID reconnects with `Operation already in progress (114)`
    /// while an outbound `Connect()` is running.
    pub fn bt_watch_tick(&mut self) {
        self.sync_bt_controllers();
        if self.pairing.is_some() {
            return;
        }
        let Some(w) = &mut self.bt_watch else { return };
        let state = w.bt.snapshot();
        if !state.available {
            return;
        }
        if !w.powered_tried
            && let Some(a) = state.default_adapter()
            && !a.powered
        {
            w.powered_tried = true;
            drop(w.bt.set_powered(&a.path, true));
            return;
        }
        let now = Instant::now();
        let mut to_kick: Vec<String> = Vec::new();
        for d in &state.devices {
            if !d.paired || !d.trusted || !d.is_controller() {
                continue;
            }
            if !d.connected {
                w.pending_acl.remove(&d.path);
                w.acl_kicked.remove(&d.path);
                continue;
            }
            if live_controller_for(&self.controllers, d).is_some() {
                w.pending_acl.remove(&d.path);
                w.acl_kicked.remove(&d.path);
            } else if !w.acl_kicked.contains(&d.path) {
                let since = *w.pending_acl.entry(d.path.clone()).or_insert(now);
                if now.duration_since(since) >= ACL_STUCK_WAIT {
                    to_kick.push(d.path.clone());
                }
            }
        }
        w.pending_acl.retain(|path, _| state.device(path).is_some_and(|d| d.connected));
        w.acl_kicked.retain(|path| state.device(path).is_some_and(|d| d.connected));
        for path in to_kick {
            w.acl_kicked.insert(path.clone());
            log::info!("chanoma: kicking HID profile on ACL-connected controller {path}");
            drop(w.bt.connect(&path));
        }
    }

    /// The freshest BlueZ snapshot available to Chanoma (from the passive
    /// couch watcher or the active pairing screen).
    fn bluetooth_snapshot(&self) -> Option<Arc<aizome_sys::bluetooth::BluetoothState>> {
        self.bt_watch.as_ref().map(|w| w.bt.snapshot()).or_else(|| self.pairing.as_ref().map(|p| p.bt.snapshot()))
    }

    /// Enrich a Bluetooth controller's display name, family, and battery from
    /// BlueZ D-Bus:
    /// - Replaces generic BLE HOGP kernel fallbacks like `bluez-hog-device`
    ///   (and honours user-set BlueZ aliases) with BlueZ's `Alias`/`Name`.
    /// - Falls back to BlueZ's GATT `org.bluez.Battery1` percentage when
    ///   kernel sysfs `power_supply` has no battery reading.
    pub(super) fn enrich_controller_from_bt(&self, pad: &mut PadInfo) {
        let Some(state) = self.bluetooth_snapshot() else { return };
        let sysfs = self.sysfs_battery.get(&pad.id).copied().flatten();
        enrich_pad_with_bt_state(pad, sysfs, &state);
    }

    /// Refresh all connected Bluetooth controllers from the latest BlueZ
    /// snapshot (picking up `Alias` renames, BLE HOGP names, and GATT battery
    /// updates as `PropertiesChanged` arrives).
    pub(super) fn sync_bt_controllers(&mut self) {
        let Some(state) = self.bluetooth_snapshot() else { return };
        if !state.available {
            return;
        }
        let mut active_updated = None;
        for pad in &mut self.controllers {
            let sysfs = self.sysfs_battery.get(&pad.id).copied().flatten();
            enrich_pad_with_bt_state(pad, sysfs, &state);
            if self.in_hand == Some(pad.id) && self.family != crate::pad::Family::Keyboard {
                active_updated = Some(pad.clone());
            }
        }
        if let Some(pad) = active_updated {
            self.family = self.controller_family(&pad);
        }
    }

    /// Give haptic & toast confirmation when a newly paired controller becomes
    /// ready as a working gamepad while the pairing screen is open.
    pub(super) fn pairing_controller_ready(&mut self, info: &PadInfo, cx: &mut Cx<Msg>) {
        if self.screen != Screen::Pairing || !info.bluetooth {
            return;
        }
        if info.rumble
            && let Some(pads) = &self.pads
        {
            pads.rumble(info.slot, 0x6000, 0x6000, 150);
        }
        self.toast_note(crate::ui::Note::Controller, format!("Player {}: {} ready", info.slot + 1, info.name), cx);
    }

    fn run_pair_op(&mut self, path: String, op: PairOp, cx: &mut Cx<Msg>) {
        let session = self.pairing_session;
        let Some(p) = &mut self.pairing else { return };
        if p.busy.is_some() || !matches!(p.agent, AgentState::Ready) || p.search != Search::Looking {
            return;
        }
        // The worker may already have a newer snapshot than the one on
        // screen. Revalidate the chosen path, never the row number.
        let state = p.bt.snapshot();
        let Some(d) = state.device(&path).filter(|d| d.paired == (op != PairOp::Pair)) else {
            return self.bluetooth_changed(session);
        };
        // Keep the displayed name even if BlueZ removes the device.
        let name = if d.name.is_empty() { d.address.clone() } else { d.name.clone() };
        p.errors.remove(&path);
        p.busy = Some((path.clone(), op));
        if matches!(op, PairOp::Pair | PairOp::Connect) {
            p.search = Search::Paused;
            *p.target.lock().unwrap_or_else(|e| e.into_inner()) = Some(path.clone());
        }
        let task = match op {
            PairOp::Pair => p.bt.pair_controller(&path),
            PairOp::Connect => p.bt.connect_controller(&path),
            PairOp::Disconnect => p.bt.disconnect(&path),
            PairOp::Forget | PairOp::Repair => p.bt.remove(&path),
        };
        cx.spawn(move || Msg::BluetoothDone {
            session,
            device: path,
            name,
            op,
            result: task.wait().map_err(|e| bluetooth_reason(&e)),
        });
        self.refresh_pairing_rows(&state);
    }

    pub fn stop_pairing(&mut self, cx: &mut Cx<Msg>) {
        self.open_grownups(Some(CONTROLLERS), cx);
    }

    pub(super) fn end_pairing(&mut self) {
        let Some(pairing) = self.pairing.take() else { return };
        *pairing.target.lock().unwrap_or_else(|e| e.into_inner()) = None;
        pairing.trusted.lock().unwrap_or_else(|e| e.into_inner()).clear();
        if let Some(adapter) = &pairing.adapter {
            drop(pairing.bt.stop_discovery(adapter));
        }
        if let Some((device, PairOp::Pair)) = &pairing.busy {
            drop(pairing.bt.cancel_pairing(device));
        }
        drop(pairing.bt.unregister_agent());
    }

    // Setting a controller's buttons up.

    pub fn start_setup(&mut self, pad: u32, cx: &mut Cx<Msg>) {
        let Some(info) = self.controllers.iter().find(|p| p.id == pad).cloned() else { return };
        let family = self.controller_family(&info);
        self.setup_session += 1;
        let session = self.setup_session;
        self.setup = Some(PadSetUp {
            pad,
            guid: info.guid.clone(),
            name: info.name.clone(),
            family,
            step: 0,
            binds: Vec::new(),
            since: Instant::now(),
        });
        if let Some(p) = &self.pads {
            p.raw(true);
        }
        self.go(Screen::SetUpPad, cx);
        cx.after(SETUP_TICK, Msg::SetupTick(session));
    }

    pub fn setup_message(&self) -> Message {
        let Some(s) = &self.setup else { return Message::new(Art::Controller, "", "") };
        let (what, out) = STEPS[s.step.min(STEPS.len() - 1)];
        let art = match out {
            Output::Button(b @ (Button::South | Button::East | Button::West | Button::North)) => {
                Art::Press(b, crate::pad::Family::Generic)
            }
            _ => Art::Controller,
        };
        let verb = if matches!(out, Output::Axis(Axis::LeftX | Axis::LeftY | Axis::RightX | Axis::RightY)) {
            "Push"
        } else {
            "Press"
        };
        let mut m = Message::new(
            art,
            format!("{verb} {what}"),
            format!("Remapping {} · step {} of {}", s.name, s.step + 1, STEPS.len()),
        );
        if self.modal.is_none() {
            let remaining = STEP_WAIT.saturating_sub(s.since.elapsed());
            let permille =
                ((remaining.as_secs_f64() / STEP_WAIT.as_secs_f64()) * 1000.0).round().clamp(0.0, 1000.0) as u16;
            let seconds = remaining.as_secs_f64().ceil().clamp(1.0, STEP_WAIT.as_secs() as f64) as u8;
            m.countdown = Some(Countdown {
                permille,
                seconds,
                label: format!("Don't press anything for {seconds}s to open the Cancel / Skip menu"),
            });
        }
        m.actions = vec!["Skip".into(), "Cancel".into()];
        m
    }

    pub fn setup_input(&mut self, i: Input, cx: &mut Cx<Msg>) {
        match i {
            Input::Dir(Dir::Left) => self.focus.row = 0,
            Input::Dir(Dir::Right) => self.focus.row = 1,
            Input::Ok if self.focus.row == 0 => self.setup_next(cx),
            Input::Ok | Input::Back => self.cancel_setup(cx),
            _ => {}
        }
    }

    /// Return from remapping to the controller's settings page (or Controllers
    /// if the pad disconnected).
    fn return_from_setup(&mut self, pad: Option<u32>, cx: &mut Cx<Msg>) {
        let still_here = pad.filter(|id| self.controllers.iter().any(|c| c.id == *id));
        self.open_grownups(Some(CONTROLLERS), cx);
        if let Some(id) = still_here {
            self.grownups.in_list = true;
            self.grownups.row = self.controllers.iter().position(|c| c.id == id).map_or(1, |i| i + 1);
            self.open_sub(Sub::Controller(id));
            self.focus = self.grownups.focus();
        }
    }

    pub fn cancel_setup(&mut self, cx: &mut Cx<Msg>) {
        let pad = self.setup.as_ref().map(|s| s.pad);
        self.return_from_setup(pad, cx);
    }

    fn setup_next(&mut self, cx: &mut Cx<Msg>) {
        let Some(s) = &mut self.setup else { return };
        s.step += 1;
        s.since = Instant::now();
        if s.step < STEPS.len() {
            self.setup_session += 1;
            cx.after(SETUP_TICK, Msg::SetupTick(self.setup_session));
            return;
        }
        let s = self.setup.take().expect("set up above");
        let pad = Some(s.pad);
        let mapping = Mapping { binds: s.binds, source: Source::SetUp };
        self.return_from_setup(pad, cx);
        if !super::state::usable_layout(&mapping) {
            self.toast_note(
                crate::ui::Note::Controller,
                "Set up the directions, OK and Back to change the layout.",
                cx,
            );
            return;
        }
        self.layouts.insert(s.guid, mapping);
        super::state::save_layouts(&self.config.dirs, &self.layouts);
        if let Some(p) = &self.pads {
            p.set_layouts(self.layouts.clone());
        }
        self.toast_note(crate::ui::Note::Controller, format!("{} is set up", s.name), cx);
    }

    pub fn setup_raw(&mut self, id: u32, input: PadInput, cx: &mut Cx<Msg>) {
        if self.modal.is_some() {
            return;
        }
        let Some(s) = &mut self.setup else { return };
        if s.pad != id || s.since.elapsed() < Duration::from_millis(250) {
            return;
        }
        let (_, out) = STEPS[s.step];
        // An input given to an earlier step isn't this one.
        if s.binds.iter().any(|(i, _)| same_input(i, &input)) {
            return;
        }
        let bind = match (out, input) {
            (Output::Axis(a @ (Axis::L2 | Axis::R2)), PadInput::Key(k)) => (PadInput::Key(k), Output::HalfAxis(a, 1)),
            (Output::Axis(a @ (Axis::L2 | Axis::R2)), PadInput::Abs { code, half, .. }) => {
                (PadInput::Abs { code, half: 0, invert: half < 0 }, Output::Axis(a))
            }
            (Output::Axis(a), PadInput::Abs { code, half, .. }) => {
                (PadInput::Abs { code, half: 0, invert: half < 0 }, Output::Axis(a))
            }
            // A stick can't be a button.
            (Output::Axis(_), _) => return,
            (out, input) => (input, out),
        };
        s.binds.push(bind);
        self.setup_next(cx);
    }

    /// Open the controller-navigable Cancel / Skip modal once nothing has been
    /// pressed for [`STEP_WAIT`].
    pub fn setup_tick(&mut self, session: Option<u64>, cx: &mut Cx<Msg>) {
        if session.is_some_and(|s| s != self.setup_session) {
            return;
        }
        if self.screen != Screen::SetUpPad || self.modal.is_some() {
            return;
        }
        if self.setup.as_ref().is_some_and(|s| s.since.elapsed() >= STEP_WAIT) {
            if let Some(p) = &self.pads {
                p.raw(false);
            }
            self.open_menu(super::MenuKind::SetupPause, cx);
        } else if session.is_some() {
            cx.after(SETUP_TICK, Msg::SetupTick(self.setup_session));
        }
    }

    pub fn setup_pause_menu(&self) -> (String, String, Vec<&'static str>) {
        let Some(s) = &self.setup else {
            return ("Remapping paused".into(), String::new(), vec!["Cancel remapping"]);
        };
        let (what, _) = STEPS[s.step.min(STEPS.len() - 1)];
        let subtitle = format!("No input for {what} (step {} of {})", s.step + 1, STEPS.len());
        let items = if s.binds.is_empty() {
            vec!["Cancel remapping", "Skip this button", "Keep waiting"]
        } else {
            vec!["Skip this button", "Cancel remapping", "Keep waiting"]
        };
        ("Remapping paused".into(), subtitle, items)
    }

    pub fn setup_pause_chosen(&mut self, choice: usize, cx: &mut Cx<Msg>) {
        let empty = self.setup.as_ref().is_none_or(|s| s.binds.is_empty());
        let action = match (empty, choice) {
            (true, 0) | (false, 1) => 0, // Cancel
            (true, 1) | (false, 0) => 1, // Skip
            _ => 2,                      // Keep waiting
        };
        match action {
            0 => {
                self.cancel_setup(cx);
                self.toast_note(crate::ui::Note::Controller, "Button remapping cancelled", cx);
            }
            1 => {
                if let Some(p) = &self.pads {
                    p.raw(true);
                }
                self.setup_next(cx);
            }
            _ => {
                if let Some(s) = &mut self.setup {
                    s.since = Instant::now();
                }
                if let Some(p) = &self.pads {
                    p.raw(true);
                }
                self.setup_session += 1;
                cx.after(SETUP_TICK, Msg::SetupTick(self.setup_session));
            }
        }
    }
}

fn register_controller_agent(p: &Pairing) -> Task<()> {
    use aizome_sys::bluetooth::{AgentCapability, PairingRequest, PairingResponse, UUID_HID, UUID_HOGP};
    let target = p.target.clone();
    let trusted = p.trusted.clone();
    // Register with KeyboardDisplay (not NoInputNoOutput): for the controller
    // the user chose to pair, BlueZ still runs Just Works and calls our agent
    // (which accepts immediately with no prompt), AND legacy PIN "0000" pads
    // work; meanwhile unsolicited incoming connections (such as a forgotten
    // controller trying to reconnect before you hold Pair) must ask our agent
    // and are cleanly rejected instead of being auto-accepted into a broken
    // "Paired, not connected" state.
    p.bt.register_agent_with(AgentCapability::KeyboardDisplay, move |prompt| {
        let expected = target.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let is_target = expected.as_deref() == Some(prompt.device.as_str());
        let is_trusted = trusted.lock().unwrap_or_else(|e| e.into_inner()).contains(&prompt.device);
        match prompt.request {
            PairingRequest::Authorize | PairingRequest::Confirm(_) if is_target => {
                prompt.responder.accept();
            }
            PairingRequest::AuthorizeService(ref uuid)
                if is_target
                    || (is_trusted
                        && (uuid.eq_ignore_ascii_case(UUID_HID) || uuid.eq_ignore_ascii_case(UUID_HOGP))) =>
            {
                prompt.responder.accept();
            }
            PairingRequest::PinCode if is_target => {
                prompt.responder.respond(PairingResponse::PinCode("0000".into()));
            }
            PairingRequest::Cancelled | PairingRequest::DisplayPinCode(_) | PairingRequest::DisplayPasskey { .. } => {}
            _ => prompt.responder.reject(),
        }
    })
}

fn nearby_device_row(p: &Pairing, d: &aizome_sys::bluetooth::Device) -> (Row, PairAct) {
    let name = if d.name.is_empty() { d.address.clone() } else { d.name.clone() };
    if let Some((busy_path, op)) = &p.busy
        && busy_path == &d.path
    {
        return (
            Row::new(name, Value::Note(op.verb().into())).detail(d.address.clone()),
            PairAct::Busy(d.path.clone()),
        );
    }
    if let Some(err) = p.errors.get(&d.path) {
        return (
            Row::new(name, Value::Do(Do::TryAgain)).detail(format!("Couldn't pair: {err}")),
            PairAct::Pair(d.path.clone()),
        );
    }
    let detail = if d.is_controller() {
        format!("Ready to pair · {}", d.address)
    } else {
        format!("Bluetooth device · {}", d.address)
    };
    (Row::new(name, Value::Do(Do::Pair)).detail(detail), PairAct::Pair(d.path.clone()))
}

/// The live evdev controller corresponding to BlueZ device `d`, if ready.
fn live_controller_for<'a>(controllers: &'a [PadInfo], d: &aizome_sys::bluetooth::Device) -> Option<&'a PadInfo> {
    controllers.iter().find(|c| {
        c.bluetooth
            && ((!c.uniq.is_empty() && c.uniq.eq_ignore_ascii_case(&d.address))
                || (c.uniq.is_empty() && !d.name.is_empty() && c.name.eq_ignore_ascii_case(&d.name)))
    })
}

fn paired_device_row(p: &Pairing, d: &aizome_sys::bluetooth::Device, live: Option<&PadInfo>) -> (Row, PairAct) {
    let name = if d.name.is_empty() { d.address.clone() } else { d.name.clone() };
    if let Some((busy_path, op)) = &p.busy
        && busy_path == &d.path
    {
        return (
            Row::new(name, Value::Note(op.verb().into())).detail(d.address.clone()),
            PairAct::Busy(d.path.clone()),
        );
    }
    let detail = if let Some(err) = p.errors.get(&d.path) {
        format!("Couldn't connect: {err} · Press for options")
    } else if let Some(pad) = live {
        let battery = pad
            .battery
            .map(|(b, c)| format!(" · {b}%{}", if c { " charging" } else { "" }))
            .or_else(|| d.battery.map(|b| format!(" · {b}%")))
            .unwrap_or_default();
        format!("Working as Player {}{battery} · Press for Disconnect or Forget", pad.slot + 1)
    } else if d.connected {
        match d.battery {
            Some(b) => format!("Connected · {b}% · Waiting for controller input…"),
            None => "Connected · Waiting for controller input…".into(),
        }
    } else if !d.trusted {
        "Incomplete pairing · Press for Forget and pair again".into()
    } else {
        "Paired, not connected · Press for Connect, or Forget and pair again".into()
    };
    let mut row = Row::new(name, Value::Do(Do::Manage)).detail(detail);
    if let Some(pad) = live {
        row = row.badge(format!("Player {}", pad.slot + 1));
    } else if d.connected {
        row = row.badge("Connected");
    }
    (row, PairAct::Manage(d.path.clone()))
}

fn enrich_pad_with_bt_state(
    pad: &mut PadInfo,
    sysfs_battery: Option<(u8, bool)>,
    state: &aizome_sys::bluetooth::BluetoothState,
) {
    if !pad.bluetooth || pad.uniq.is_empty() {
        return;
    }
    let Some(d) = state.devices.iter().find(|d| d.address.eq_ignore_ascii_case(&pad.uniq)) else {
        return;
    };
    if d.has_name {
        let name = d.name.trim();
        if !name.is_empty() && !name.eq_ignore_ascii_case("bluez-hog-device") {
            pad.name = name.to_owned();
            pad.family = pad.family.refine_with_name(&pad.name);
        }
    }
    pad.battery = sysfs_battery.or_else(|| d.battery.map(|pct| (pct, false)));
}

fn bluetooth_reason(e: &aizome_sys::Error) -> String {
    use aizome_sys::Error;
    match e {
        Error::Rejected(_) => "pairing was refused — put it in pairing mode and try again".into(),
        Error::Timeout => "it didn't answer — hold its pair button until the lights flash".into(),
        Error::Unavailable(_) => "Bluetooth isn't running".into(),
        Error::DBus { name, message }
            if name.ends_with("AuthenticationFailed") || name.ends_with("AuthenticationRejected") =>
        {
            if message.is_empty() {
                "pairing was refused — put it in pairing mode and try again".into()
            } else {
                message.clone()
            }
        }
        Error::DBus { name, .. } if name.ends_with("AuthenticationCanceled") => "pairing was cancelled".into(),
        Error::DBus { name, .. } if name.ends_with("InProgress") => {
            "Bluetooth is busy — wait a moment and try again".into()
        }
        Error::DBus { name, message }
            if name.ends_with("Failed")
                && (message.to_ascii_lowercase().contains("page-timeout")
                    || message.to_ascii_lowercase().contains("host is down")) =>
        {
            "controller didn't answer — turn it on and try again".into()
        }
        Error::DBus { name, .. } if name.ends_with("ConnectionAttemptFailed") || name.ends_with("Failed") => {
            "it didn't accept the connection — try Forget and pair again".into()
        }
        other => other.to_string(),
    }
}

fn same_input(a: &PadInput, b: &PadInput) -> bool {
    match (a, b) {
        (PadInput::Abs { code: x, .. }, PadInput::Abs { code: y, .. }) => x == y,
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pairing screen's adapter is switched on once, looked with only
    /// while it is on, and asked to look again after a refusal or after it
    /// went off and came back.
    #[test]
    fn the_search_waits_for_an_adapter_that_is_on() {
        use Search::*;
        // Already on: looked with at once, and asked once.
        assert_eq!(Idle.step(true), (Asked, Some(Ask::Look)));
        assert_eq!(Asked.step(true), (Asked, None));
        assert_eq!(Looking.step(true), (Looking, None));
        assert_eq!(Stopping.step(true), (Stopping, None));
        // Off: switched on once, and not asked to look until it is on.
        assert_eq!(Idle.step(false), (SwitchingOn, Some(Ask::SwitchOn)));
        assert_eq!(SwitchingOn.step(false), (SwitchingOn, None));
        assert_eq!(SwitchingOn.step(true), (Asked, Some(Ask::Look)));
        // It wouldn't switch on: left off, and looked with if it comes on.
        assert_eq!(Off.step(false), (Off, None));
        assert_eq!(Off.step(true), (Asked, Some(Ask::Look)));
        // Refused while on: asked again when BlueZ next changes.
        assert_eq!(Refused.step(true), (Asked, Some(Ask::Look)));
        // Paused while pairing stays paused while on; going off ends it.
        assert_eq!(Paused.step(true), (Paused, None));
        // Switched off under a search: that search is over, and nothing
        // switches it back on.
        for was in [Asked, Looking, Stopping, Paused, Refused] {
            assert_eq!(was.step(false), (Off, None), "{was:?}");
        }
    }
}

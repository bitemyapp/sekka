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

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use aizome_kit::prelude::*;

use super::drives::MountedDrive;
use super::{Chanoma, Input, Msg, Screen};
use crate::clock::minute_label;
use crate::pad::mapping::{Input as PadInput, Mapping, Output, Source};
use crate::pad::{Axis, Button, Dir};
use crate::rules::{Bedtime, Confirm, CustomService, NewGames};
use crate::services::{CATALOG, ForKids};
use crate::ui::Focus;
use crate::ui::screens::{Art, Message};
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
    /// A controller that's on (by its connection's number): its player,
    /// finding it, its buttons, forgetting it.
    Pad(u32),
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
    Confirm,
    ChangePin,
    Relock,
    Lock,
    /// Which player a controller is (left and right).
    Player(u32),
    /// A display's size of things, resolution or refresh rate (left and
    /// right).
    Display(String, super::display::Setting),
    /// Rumble a controller to find it.
    Find(u32),
    /// A controller's buttons as they were before being set up here (its
    /// guid).
    UsualButtons(String),
    /// Unpair a Bluetooth controller (BlueZ's path, its name), after
    /// asking.
    Forget(String, String),
    /// The sound's output, by its name.
    Output(String),
    Volume,
    Mute,
    Leave,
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

/// A controller's row: its player and its name.
fn pad_label(p: &crate::pad::PadInfo) -> String {
    if p.slot < crate::pad::SLOTS { format!("Player {}: {}", p.slot + 1, p.name) } else { p.name.clone() }
}

fn connection(p: &crate::pad::PadInfo) -> &'static str {
    if p.bluetooth { "Bluetooth" } else { "USB" }
}

/// "80%", "80%, charging", where it says.
fn battery_label(p: &crate::pad::PadInfo) -> Option<String> {
    p.battery.map(|(b, charging)| format!("{b}%{}", if charging { ", charging" } else { "" }))
}

/// Where each controller (by its number) should sit so that the players
/// are 1, 2, … with nobody missing, in the order they were: the moves to
/// make, each from where it sits now (`(id, player)`, 0 is player 1). The
/// fifth and later watch.
pub fn seating(pads: &[(u32, usize)]) -> Vec<(u32, usize)> {
    let mut by_slot: Vec<(u32, usize)> = pads.iter().copied().filter(|(_, s)| *s < crate::pad::SLOTS).collect();
    by_slot.sort_by_key(|(_, s)| *s);
    by_slot.iter().enumerate().filter(|(want, (_, s))| want != s).map(|(want, (id, _))| (*id, want)).collect()
}

/// `v` moved one along `options`, wrapping.
fn cycle<T: PartialEq + Copy>(options: &[T], v: T, forward: bool) -> T {
    let i = options.iter().position(|o| *o == v).unwrap_or(0);
    let n = options.len();
    options[if forward { (i + 1) % n } else { (i + n - 1) % n }]
}

/// Pairing controllers: BlueZ, and what's been tried.
pub struct Pairing {
    pub bt: aizome_sys::bluetooth::Bluetooth,
    pub adapter: Option<String>,
    /// How far the adapter has got towards looking for controllers.
    pub search: Search,
    /// Devices whose Pair request has not yet completed.
    pub pending: HashSet<String>,
    /// Successful requests whose BlueZ snapshot may still say unpaired.
    paired: HashSet<String>,
    /// What each found controller is doing, for the list.
    pub status: Vec<(String, String)>,
    pub connected: usize,
    /// Whether the adapter may bond.
    pub may_bond: MayBond,
}

/// How long at a time the pairing screen lets controllers bond: asked
/// again as BlueZ ends it, so a Chanoma that stops without saying leaves it
/// so no longer than this.
pub const BONDABLE_FOR: u32 = 180;

/// Whether the pairing screen's adapter may bond (BlueZ's `Pairable`,
/// Linux's bondable). Linux keeps the key of a controller that asks not to
/// bond only then (`nix/chanoma-bluetooth-keys.patch`): paired otherwise,
/// an 8BitDo in Switch mode never reconnects once it's switched off.
/// Controllers are paired once it may, or once BlueZ wouldn't let it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MayBond {
    /// Not asked (or not since BlueZ ended it).
    Unasked,
    /// Asked; BlueZ hasn't answered.
    Asking,
    /// BlueZ said yes, and whether it has said so since (it ends it after
    /// [`BONDABLE_FOR`], and then it's asked again).
    Granted { seen: bool },
    /// BlueZ wouldn't: controllers pair as before, without their keys kept.
    Refused,
}

/// How far the pairing screen's adapter has got towards looking for
/// controllers. BlueZ refuses to look with an adapter that is off, so an
/// adapter found off is switched on first, and the search is asked for
/// only once BlueZ says it is on ([`Chanoma::bluetooth_changed`]).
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
    /// On, and BlueZ wouldn't look: asked again when BlueZ next changes.
    Refused,
}

impl Search {
    /// What an adapter that is on (`powered`) or off calls for next: where
    /// the search stands then, and what to ask of BlueZ, if anything.
    pub fn step(self, powered: bool) -> (Search, Option<Ask>) {
        match (self, powered) {
            (Search::Asked | Search::Looking, true) => (self, None),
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

/// Setting a controller's buttons up: which it is and what's been pressed.
pub struct PadSetUp {
    pub pad: u32,
    pub guid: String,
    pub name: String,
    pub family: crate::pad::Family,
    pub step: usize,
    pub binds: Vec<(PadInput, Output)>,
    pub since: Instant,
    /// Steps gone by in a row with nothing pressed.
    pub untouched: usize,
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
/// A step with nothing pressed goes by after this (the controller hasn't it).
const STEP_WAIT: Duration = Duration::from_secs(8);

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
        self.bt = None;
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
                rows.push((Row::heading("Players"), Act::None));
                if self.controllers.is_empty() {
                    rows.push((
                        Row::new("No controller is on", Value::Note(String::new()))
                            .detail("Press a controller's middle button, or pair a new one"),
                        Act::None,
                    ));
                }
                for p in &self.controllers {
                    let mut detail = vec![connection(p).to_owned()];
                    detail.extend(battery_label(p));
                    if p.slot >= crate::pad::SLOTS {
                        detail.push("watching: four play at once".into());
                    }
                    rows.push((
                        Row::new(pad_label(p), Value::Open(String::new())).detail(detail.join(" · ")),
                        Act::Open(Sub::Pad(p.id)),
                    ));
                }
                rows.push((
                    Row::new("Pair a controller…", Value::Do(Do::Pair))
                        .detail("Bluetooth: put the controller in pairing mode first"),
                    Act::Pair,
                ));
                let resting = self.resting_controllers();
                if !resting.is_empty() {
                    rows.push((Row::heading("Paired, not on now"), Act::None));
                    for (path, name) in resting {
                        rows.push((
                            Row::new(format!("Forget {name}"), Value::Do(Do::Forget))
                                .detail("Its middle button connects it; forgotten, it pairs again"),
                            Act::Forget(path, name),
                        ));
                    }
                }
                rows.push((Row::heading("For every controller"), Act::None));
                let confirm = match s.confirm {
                    Confirm::Auto => "As printed",
                    Confirm::Bottom => "Bottom button",
                    Confirm::Right => "Right button",
                };
                rows.push((
                    Row::new("The button that says yes", Value::Choice(confirm.into()))
                        .detail("As printed: right on Nintendo's, bottom on others"),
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
                let leave = if self.config.tv {
                    Row::new("Log Out", Value::Do(Do::LogOut)).detail("Back to the login screen")
                } else {
                    Row::new("Leave Chanoma", Value::Do(Do::Leave)).detail("Back to the desktop")
                };
                rows.push((leave, Act::Leave));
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
        // Nothing to say where it does nothing.
        h.retain(|(_, word)| !word.is_empty());
        h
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
            Sub::Pad(id) => {
                let Some(p) = self.controllers.iter().find(|p| p.id == *id) else {
                    rows.push((
                        Row::new("It isn't on any more", Value::Note(String::new()))
                            .detail("Switched off, or out of range"),
                        Act::None,
                    ));
                    return rows;
                };
                let player =
                    if p.slot < crate::pad::SLOTS { format!("Player {}", p.slot + 1) } else { "Watching".to_owned() };
                rows.push((
                    Row::new("Plays as", Value::Choice(player)).detail("Another player's controller swaps with it"),
                    Act::Player(p.id),
                ));
                if p.rumble && p.slot < crate::pad::SLOTS {
                    rows.push((
                        Row::new("Find it", Value::Do(Do::Find)).detail("It rumbles for a moment"),
                        Act::Find(p.id),
                    ));
                }
                rows.push((Row::new("Connected by", Value::Note(connection(p).into())), Act::None));
                if let Some(b) = battery_label(p) {
                    rows.push((Row::new("Battery", Value::Note(b)), Act::None));
                }
                rows.push((Row::heading("Buttons"), Act::None));
                let (how, detail) = match p.source {
                    Source::SetUp => ("Set up here", "Pressed one by one on this TV"),
                    Source::Database => ("Known", "Chanoma knows this controller"),
                    Source::Kernel => ("As Linux says", "Chanoma doesn't know it: set its buttons up if any are wrong"),
                };
                rows.push((Row::new("Its buttons", Value::Note(how.into())).detail(detail), Act::None));
                rows.push((
                    Row::new("Set up its buttons…", Value::Do(Do::SetUp))
                        .detail("Asked for one at a time; Esc, a click or another controller's Back stops"),
                    Act::SetUp(p.id),
                ));
                if p.source == Source::SetUp {
                    rows.push((
                        Row::new("Back to its usual buttons", Value::Do(Do::Reset))
                            .detail("Forgets the buttons set up here"),
                        Act::UsualButtons(p.guid.clone()),
                    ));
                }
                if let Some(path) = self.bluez_path(p) {
                    rows.push((Row::heading("Bluetooth"), Act::None));
                    rows.push((
                        Row::new("Forget this controller", Value::Do(Do::Forget))
                            .detail("It disconnects; pair it again to use it"),
                        Act::Forget(path, p.name.clone()),
                    ));
                }
            }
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
            Some(Sub::Pad(id)) => {
                let name = self.controllers.iter().find(|p| p.id == *id).map(|p| p.name.as_str()).unwrap_or_default();
                format!("Controllers › {name}")
            }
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
            Act::Relock => self.settings.relock_minutes = cycle(&RELOCKS, self.settings.relock_minutes, forward),
            Act::Volume => {
                self.step_volume(forward, cx);
                return;
            }
            Act::Player(id) => {
                self.next_player(id, forward, cx);
                return;
            }
            Act::Display(name, what) => {
                self.step_display(&name, what, forward, cx);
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
            // The PIN there is comes first: grown-up mode left on mustn't
            // be enough to take the PIN over.
            Act::ChangePin => self.ask_pin(super::AfterPin::NewPin, cx),
            Act::Lock => self.lock(cx),
            Act::Output(name) => {
                if let Some(a) = &self.audio {
                    let task = a.set_default_sink(&name);
                    cx.spawn(move || {
                        Msg::ServiceDone(
                            "Couldn't change where sound comes out",
                            task.wait().map_err(|e| e.to_string()),
                        )
                    });
                }
            }
            Act::Volume => self.step_volume(true, cx),
            Act::Player(id) => self.next_player(id, true, cx),
            Act::Display(name, what) => self.step_display(&name, what, true, cx),
            Act::Find(id) => self.find_pad(id, cx),
            Act::UsualButtons(guid) => {
                if self.layouts.remove(&guid).is_some() {
                    super::state::save_layouts(&self.config.dirs, &self.layouts);
                    if let Some(p) = &self.pads {
                        p.set_layouts(self.layouts.clone());
                    }
                    self.toast_note(crate::ui::Note::Controller, "Its usual buttons are back", cx);
                }
            }
            Act::Forget(path, name) => {
                self.forget = Some((path, name));
                self.open_menu(super::MenuKind::Remove(super::Removal::Controller), cx);
            }
            Act::Mute => {
                if let Some(a) = &self.audio
                    && let Some(d) = a.snapshot().default_output()
                {
                    let task = a.set_sink_mute(d.index, !d.muted);
                    cx.spawn(move || {
                        Msg::ServiceDone("Couldn't mute it", task.wait().map(|_| ()).map_err(|e| e.to_string()))
                    });
                }
            }
            Act::Leave => {
                self.leave_grownups(cx);
                self.shutdown();
                cx.quit();
            }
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
            super::Removal::Controller => {
                if let Some((path, name)) = self.forget.take()
                    && let Some(bt) = &self.bt
                {
                    let task = bt.remove(&path);
                    cx.spawn(move || Msg::ServiceDone("Couldn't forget it", task.wait().map_err(|e| e.to_string())));
                    if matches!(self.grownups.sub, Some(Sub::Pad(_))) {
                        self.close_sub();
                    }
                    self.toast(format!("Forgot {name}"), cx);
                }
            }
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

    /// Connect to the sound server, unless Chanoma plays without sound, and
    /// to BlueZ, where Chanoma reads real controllers.
    fn connect_sound(&mut self) {
        let sender = self.sender.clone();
        let wake = || {
            let tx = sender.clone();
            aizome_sys::Wake::new(move || {
                if let Some(t) = &tx {
                    t.send(Msg::Services);
                }
            })
        };
        if self.audio.is_none() && !self.config.silent {
            self.audio = Some(aizome_sys::audio::Audio::new(wake()));
        }
        if self.bt.is_none() && self.config.pads {
            self.bt = Some(aizome_sys::bluetooth::Bluetooth::new(wake()));
        }
    }

    // Controllers.

    /// Bluetooth controllers paired but not on now (BlueZ's path, the
    /// name), to forget.
    fn resting_controllers(&self) -> Vec<(String, String)> {
        let Some(bt) = &self.bt else { return Vec::new() };
        let state = bt.snapshot();
        let mut out: Vec<(String, String)> = state
            .devices
            .iter()
            .filter(|d| d.kind == aizome_sys::bluetooth::DeviceKind::Gamepad && d.paired && !d.connected)
            .map(|d| (d.path.clone(), if d.name.is_empty() { d.address.clone() } else { d.name.clone() }))
            .collect();
        out.sort_by(|a, b| a.1.cmp(&b.1));
        out
    }

    /// The BlueZ device of a Bluetooth controller that's on.
    fn bluez_path(&self, p: &crate::pad::PadInfo) -> Option<String> {
        if !p.bluetooth || p.address.is_empty() {
            return None;
        }
        let state = self.bt.as_ref()?.snapshot();
        state.devices.iter().find(|d| d.address.eq_ignore_ascii_case(&p.address)).map(|d| d.path.clone())
    }

    /// The controller as the next or the previous player, swapping with
    /// whoever that was.
    fn next_player(&mut self, id: u32, forward: bool, cx: &mut Cx<Msg>) {
        let Some(p) = self.controllers.iter().find(|p| p.id == id) else { return };
        let players: Vec<usize> = (0..crate::pad::SLOTS).collect();
        let to = cycle(&players, p.slot.min(crate::pad::SLOTS - 1), forward);
        match &self.pads {
            Some(pads) => pads.seat(id, to),
            // No controllers' thread (a test): as it would say.
            None => {
                let from = p.slot;
                for c in &mut self.controllers {
                    if c.id == id {
                        c.slot = to;
                    } else if c.slot == to {
                        c.slot = from;
                    }
                }
                self.controllers.sort_by_key(|p| p.slot);
            }
        }
        let name = self.controllers.iter().find(|p| p.id == id).map(|p| p.name.clone()).unwrap_or_default();
        self.toast_note(crate::ui::Note::Controller, format!("{name} is player {}", to + 1), cx);
    }

    /// Rumble a controller so it can be found.
    fn find_pad(&mut self, id: u32, cx: &mut Cx<Msg>) {
        let Some(p) = self.controllers.iter().find(|p| p.id == id) else { return };
        if let Some(pads) = &self.pads {
            pads.rumble(p.slot, 0xc000, 0xc000, 700);
        }
        self.toast_note(crate::ui::Note::Controller, format!("Player {}'s controller is rumbling", p.slot + 1), cx);
    }

    /// Off a game: the players numbered 1, 2, … again, nobody missing (a
    /// controller switched off leaves a gap; the next is player 1 now).
    pub fn seat_players(&mut self) {
        if matches!(self.screen, Screen::Playing | Screen::Starting(_)) || self.setup.is_some() {
            return;
        }
        if self.seat_asked.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        let moves = seating(&self.controllers.iter().map(|p| (p.id, p.slot)).collect::<Vec<_>>());
        if moves.is_empty() {
            return;
        }
        match &self.pads {
            Some(pads) => {
                self.seat_asked = Some(Instant::now());
                for (id, slot) in moves {
                    pads.seat(id, slot);
                }
            }
            None => {
                for (id, slot) in moves {
                    if let Some(p) = self.controllers.iter_mut().find(|p| p.id == id) {
                        p.slot = slot;
                    }
                }
                self.controllers.sort_by_key(|p| p.slot);
            }
        }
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
        cx.spawn(move || Msg::ServiceDone("Couldn't change the volume", task.wait().map_err(|e| e.to_string())));
    }

    pub fn service_done(&mut self, what: &'static str, result: Result<(), String>, cx: &mut Cx<Msg>) {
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
        self.pairing = Some(Pairing {
            bt,
            adapter: None,
            search: Search::Idle,
            pending: HashSet::new(),
            paired: HashSet::new(),
            status: Vec::new(),
            connected: 0,
            may_bond: MayBond::Unasked,
        });
        self.go(Screen::Pairing, cx);
        self.bluetooth_changed(session, cx);
    }

    pub fn bluetooth_changed(&mut self, session: u64, cx: &mut Cx<Msg>) {
        if session != self.pairing_session {
            return;
        }
        let Some(p) = &mut self.pairing else { return };
        let state = p.bt.snapshot();
        // An adapter that went away (unplugged, BlueZ restarted) took its
        // search with it: the one found next starts from the beginning.
        if p.adapter.as_deref().is_some_and(|path| state.adapter(path).is_none()) {
            p.adapter = None;
            p.search = Search::Idle;
        }
        if p.adapter.is_none() {
            p.adapter = state.default_adapter().map(|a| a.path.clone());
        }
        // Switched on first, and looked with only once BlueZ says it is on.
        // Asked for both at once, the search can reach an adapter that is
        // still off, BlueZ refuses it, and nothing asks again.
        let mut may_pair = false;
        if let Some(a) = p.adapter.as_deref().and_then(|path| state.adapter(path)) {
            match p.may_bond {
                MayBond::Granted { seen: false } if a.pairable => p.may_bond = MayBond::Granted { seen: true },
                MayBond::Unasked | MayBond::Granted { seen: true } if a.powered && !a.pairable => {
                    p.may_bond = MayBond::Asking;
                    let task = p.bt.set_pairable_for(&a.path, BONDABLE_FOR);
                    cx.spawn(move || Msg::Bondable(session, task.wait().map_err(|e| e.to_string())));
                }
                _ => {}
            }
            may_pair = a.pairable || p.may_bond == MayBond::Refused;
            let (search, ask) = p.search.step(a.powered);
            p.search = search;
            match ask {
                Some(Ask::SwitchOn) => {
                    let task = p.bt.set_powered(&a.path, true);
                    cx.spawn(move || Msg::SwitchedOn(session, task.wait().map_err(|e| e.to_string())));
                }
                Some(Ask::Look) => {
                    let task = p.bt.start_discovery(&a.path);
                    cx.spawn(move || Msg::Searching(session, task.wait().map_err(|e| e.to_string())));
                }
                None => {}
            }
        }
        let mut status = Vec::new();
        for d in state.devices.iter().filter(|d| d.kind == aizome_sys::bluetooth::DeviceKind::Gamepad) {
            let name = if d.name.is_empty() { d.address.clone() } else { d.name.clone() };
            let what = if d.connected {
                "connected"
            } else if d.paired {
                "paired: press its middle button"
            } else {
                "pairing…"
            };
            status.push((name, what.to_owned()));
            if may_pair && !d.paired && !p.paired.contains(&d.path) && p.pending.insert(d.path.clone()) {
                let task = p.bt.pair_only(&d.path);
                let path = d.path.clone();
                cx.spawn(move || Msg::Paired(session, path, task.wait().map_err(|e| e.to_string())));
            }
        }
        p.status = status;
    }

    /// BlueZ answered the request to switch the adapter on. Switched on, the
    /// search still waits for BlueZ to say so
    /// ([`Chanoma::bluetooth_changed`]).
    pub fn switched_on(&mut self, session: u64, result: Result<(), String>) {
        if session != self.pairing_session {
            return;
        }
        let Some(p) = &mut self.pairing else { return };
        if let Err(e) = result {
            log::warn!("chanoma: switching Bluetooth on: {e}");
            if p.search == Search::SwitchingOn {
                p.search = Search::Off;
            }
        }
    }

    /// BlueZ answered the request to let controllers bond.
    pub fn bondable(&mut self, session: u64, result: Result<(), String>, cx: &mut Cx<Msg>) {
        if session != self.pairing_session {
            return;
        }
        let Some(p) = &mut self.pairing else { return };
        p.may_bond = match result {
            Ok(()) => MayBond::Granted { seen: false },
            Err(e) => {
                log::warn!("chanoma: letting controllers bond: {e}; their keys won't be kept");
                MayBond::Refused
            }
        };
        self.bluetooth_changed(session, cx);
    }

    /// BlueZ answered the request to look for controllers.
    pub fn searching(&mut self, session: u64, result: Result<(), String>) {
        if session != self.pairing_session {
            return;
        }
        let Some(p) = &mut self.pairing else { return };
        if p.search != Search::Asked {
            return;
        }
        p.search = match result {
            Ok(()) => Search::Looking,
            Err(e) => {
                log::warn!("chanoma: looking for controllers: {e}");
                Search::Refused
            }
        };
    }

    pub fn paired(&mut self, session: u64, device: String, result: Result<(), String>, cx: &mut Cx<Msg>) {
        if session != self.pairing_session {
            return;
        }
        let Some(p) = &mut self.pairing else { return };
        if !p.pending.remove(&device) {
            return;
        }
        match result {
            Ok(()) => {
                p.paired.insert(device.clone());
                // Trusted, it reconnects by itself whenever it's switched on.
                drop(p.bt.set_trusted(&device, true));
                let task = p.bt.connect(&device);
                cx.spawn(move || {
                    let _ = task.wait();
                    Msg::Bluetooth(session)
                });
            }
            Err(e) => {
                log::warn!("chanoma: pairing {device}: {e}");
            }
        }
    }

    pub fn pairing_message(&self) -> Message {
        let mut m = Message::new(
            Art::Controller,
            "Pair a controller",
            "Put it in pairing mode: hold Share and the PS button on a PlayStation controller, the pair button on top of an Xbox controller, or the sync button on a Switch Pro. It pairs by itself.",
        )
        .actions(&["Done"]);
        let Some(p) = &self.pairing else { return m };
        if p.adapter.is_none() {
            m.lines.push("No Bluetooth here".into());
            return m;
        }
        // What the adapter is doing, while that isn't looking.
        let radio = match p.search {
            Search::Idle | Search::SwitchingOn => Some("Switching Bluetooth on…"),
            Search::Off => Some("Bluetooth is off"),
            Search::Refused => Some("Bluetooth isn't looking for controllers"),
            Search::Asked | Search::Looking => None,
        };
        m.lines.extend(radio.map(str::to_owned));
        m.lines.extend(p.status.iter().map(|(n, s)| format!("{n}: {s}")));
        if m.lines.is_empty() {
            m.lines.push("Looking…".into());
        }
        m
    }

    pub fn pairing_input(&mut self, i: Input, cx: &mut Cx<Msg>) {
        if matches!(i, Input::Ok | Input::Back) {
            self.stop_pairing(cx);
        }
    }

    pub fn stop_pairing(&mut self, cx: &mut Cx<Msg>) {
        self.open_grownups(Some(CONTROLLERS), cx);
    }

    pub(super) fn end_pairing(&mut self) {
        let Some(pairing) = self.pairing.take() else { return };
        if let Some(adapter) = &pairing.adapter {
            drop(pairing.bt.stop_discovery(adapter));
            if matches!(pairing.may_bond, MayBond::Asking | MayBond::Granted { .. }) {
                drop(pairing.bt.set_pairable(adapter, false));
            }
        }
        for device in &pairing.pending {
            drop(pairing.bt.cancel_pairing(device));
        }
    }

    // Setting a controller's buttons up.

    pub fn start_setup(&mut self, pad: u32, cx: &mut Cx<Msg>) {
        let Some(info) = self.controllers.iter().find(|p| p.id == pad).cloned() else { return };
        self.setup = Some(PadSetUp {
            pad,
            guid: info.guid.clone(),
            name: info.name.clone(),
            family: info.family,
            step: 0,
            binds: Vec::new(),
            since: Instant::now(),
            untouched: 0,
        });
        if let Some(p) = &self.pads {
            p.raw(true);
        }
        self.go(Screen::SetUpPad, cx);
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
            format!(
                "Setting up {}: {} of {}. Not there? Wait, and it's skipped. To stop, press Esc, click Stop, \
                 press Back on another controller, or leave it: untouched for three, it stops.",
                s.name,
                s.step + 1,
                STEPS.len()
            ),
        );
        m.actions = vec!["Skip".into(), "Stop".into()];
        m
    }

    pub fn setup_input(&mut self, i: Input, cx: &mut Cx<Msg>) {
        match i {
            Input::Dir(Dir::Left) => self.focus.row = 0,
            Input::Dir(Dir::Right) => self.focus.row = 1,
            Input::Ok if self.focus.row == 0 => self.setup_next(false, cx),
            Input::Ok | Input::Back => self.cancel_setup(cx),
            _ => {}
        }
    }

    /// Stopped: its buttons as they were, back on its page (or the
    /// controllers, where it went).
    pub fn cancel_setup(&mut self, cx: &mut Cx<Msg>) {
        let pad = self.setup.as_ref().map(|s| s.pad);
        self.back_to_controllers(pad, cx);
    }

    /// Back to the controllers, on controller `pad`'s page while it's on.
    fn back_to_controllers(&mut self, pad: Option<u32>, cx: &mut Cx<Msg>) {
        self.open_grownups(Some(CONTROLLERS), cx);
        let Some(id) = pad.filter(|id| self.controllers.iter().any(|p| p.id == *id)) else { return };
        let rows = self.section_rows(CONTROLLERS);
        self.grownups.in_list = true;
        self.grownups.row = rows.iter().position(|(_, a)| *a == Act::Open(Sub::Pad(id))).unwrap_or(0);
        self.open_sub(Sub::Pad(id));
        self.focus = self.grownups.focus();
    }

    /// On to the next step: `untouched`, nothing was pressed for this one.
    /// After the last, or three untouched in a row, it's done with what was
    /// pressed.
    fn setup_next(&mut self, untouched: bool, cx: &mut Cx<Msg>) {
        let Some(s) = &mut self.setup else { return };
        s.step += 1;
        s.since = Instant::now();
        s.untouched = if untouched { s.untouched + 1 } else { 0 };
        if s.step < STEPS.len() && s.untouched < 3 {
            return;
        }
        let s = self.setup.take().expect("set up above");
        let mapping = Mapping { binds: s.binds, source: Source::SetUp };
        self.back_to_controllers(Some(s.pad), cx);
        if mapping.binds.is_empty() {
            self.toast_note(crate::ui::Note::Controller, "Stopped: its buttons are as they were", cx);
            return;
        }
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
        self.setup_next(false, cx);
    }

    /// Skip a step nothing was pressed for.
    pub fn setup_tick(&mut self, cx: &mut Cx<Msg>) {
        if self.setup.as_ref().is_some_and(|s| s.since.elapsed() >= STEP_WAIT) {
            self.setup_next(true, cx);
        }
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

    /// Players are 1, 2, … in the order they were, nobody missing; the
    /// fifth watches.
    #[test]
    fn the_players_close_up_in_their_order() {
        assert_eq!(seating(&[]), []);
        assert_eq!(seating(&[(7, 0), (8, 1)]), []);
        // Player 1 went: player 2 is player 1.
        assert_eq!(seating(&[(8, 1)]), [(8, 0)]);
        assert_eq!(seating(&[(9, 3), (8, 1)]), [(8, 0), (9, 1)]);
        assert_eq!(seating(&[(5, 0), (6, 2), (7, 4)]), [(6, 1)]);
    }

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
        // Off: switched on once, and not asked to look until it is on.
        assert_eq!(Idle.step(false), (SwitchingOn, Some(Ask::SwitchOn)));
        assert_eq!(SwitchingOn.step(false), (SwitchingOn, None));
        assert_eq!(SwitchingOn.step(true), (Asked, Some(Ask::Look)));
        // It wouldn't switch on: left off, and looked with if it comes on.
        assert_eq!(Off.step(false), (Off, None));
        assert_eq!(Off.step(true), (Asked, Some(Ask::Look)));
        // Refused while on: asked again when BlueZ next changes.
        assert_eq!(Refused.step(true), (Asked, Some(Ask::Look)));
        // Switched off under a search: that search is over, and nothing
        // switches it back on.
        for was in [Asked, Looking, Refused] {
            assert_eq!(was.step(false), (Off, None), "{was:?}");
        }
    }
}

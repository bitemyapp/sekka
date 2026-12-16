//! The program: Yukimi's state, the messages that change it, and the work
//! it starts away from the interface thread.
//!
//! Nothing slow happens on the interface thread. Reading the system, the
//! store, the package index and the sources' newest versions all happen on
//! the kit's worker threads, each answering with a message; searching has
//! a thread of its own that answers only the newest query; an operation's
//! steps run in a thread that sends its progress now and then. Answers
//! from an older reading (its `epoch`) are dropped.
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use aizome_kit::prelude::*;
use yukimi_config::lock::Input;
use yukimi_config::sekka::Track;
use yukimi_system::catalog::{self, Application};
use yukimi_system::diff::Diff;
use yukimi_system::generations::Generation;
use yukimi_system::human_size;
use yukimi_system::index::{Package, PackageIndex};
use yukimi_system::setup::{Choice, Kind};

use crate::checks::{self, UpdateCheck};
use crate::job::{Job, JobEvent, Outcome};
use crate::model::{Freeable, Model, Store};
use crate::ops::{self, Operation, Step, SystemChange};
use crate::paths::Paths;

/// How many search results show.
pub const RESULTS: usize = 60;
/// How long a note stays in the status line.
pub const NOTE_FOR: Duration = Duration::from_secs(6);

/// The places in the sidebar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Page {
    #[default]
    Overview,
    Installed,
    Discover,
    Updates,
    History,
    Storage,
    /// The system's own choices: its desktops, login screen and boot splash.
    Desktops,
}

impl Page {
    pub const ALL: [Page; 7] =
        [Page::Overview, Page::Installed, Page::Discover, Page::Updates, Page::History, Page::Storage, Page::Desktops];

    pub fn title(self) -> &'static str {
        match self {
            Page::Overview => "Overview",
            Page::Installed => "Installed",
            Page::Discover => "Discover",
            Page::Updates => "Updates",
            Page::History => "History",
            Page::Storage => "Storage",
            Page::Desktops => "Desktops",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Page::Overview => Icon::Snowflake,
            Page::Installed => Icon::Package,
            Page::Discover => Icon::Compass,
            Page::Updates => Icon::RefreshCw,
            Page::History => Icon::GitCommitHorizontal,
            Page::Storage => Icon::HardDrive,
            Page::Desktops => Icon::Monitor,
        }
    }

    /// Its name on the command line (`--page updates`).
    pub fn id(self) -> &'static str {
        match self {
            Page::Overview => "overview",
            Page::Installed => "installed",
            Page::Discover => "discover",
            Page::Updates => "updates",
            Page::History => "history",
            Page::Storage => "storage",
            Page::Desktops => "desktops",
        }
    }

    pub fn from_id(id: &str) -> Option<Page> {
        Page::ALL.into_iter().find(|p| p.id() == id)
    }
}

/// Where the system comes from: this computer (as [`Paths`] say), or a
/// sample read in full already.
#[derive(Clone)]
pub enum Source {
    System(Paths),
    Sample(Arc<Model>),
}

/// What runs an operation's steps: Nix and the helper, or (in tests)
/// stand-ins that print what they would.
#[derive(Clone)]
pub enum Runner {
    Real,
    Mock(MockSteps),
}

/// A stand-in for Nix and the helper: the steps an operation would run.
pub type MockSteps = Arc<dyn Fn(&Operation) -> Vec<Step> + Send + Sync>;

/// What time it is, for "3 days ago": now, or a sample's fixed moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clock {
    System,
    /// Unix time, and the hour of the day it is there.
    Fixed(i64, u32),
}

impl Clock {
    pub fn now(self) -> i64 {
        match self {
            Clock::System => yukimi_system::now(),
            Clock::Fixed(t, _) => t,
        }
    }

    pub fn hour(self) -> u32 {
        match self {
            Clock::System => aizome_kit::theme::local_hour(),
            Clock::Fixed(_, h) => h,
        }
    }
}

/// What a generation's row shows once opened: being worked out, or what
/// changed from the one before.
#[derive(Clone, Debug, PartialEq)]
pub enum Changes {
    Working,
    Ready {
        /// The helper kept the configuration it was built from.
        kept: bool,
        diff: Option<Diff>,
        store_read: bool,
        has_previous: bool,
    },
}

/// Generations ticked in History, to delete together.
#[derive(Debug, Default)]
pub struct Ticked {
    /// The generations ticked.
    pub numbers: BTreeSet<u32>,
    /// The one last ticked or unticked, where a Shift-click's run starts.
    anchor: Option<u32>,
    /// What deleting them together gives back besides the garbage, and
    /// for which generations, once priced.
    priced: Option<(Vec<u32>, u64)>,
    /// The latest pricing asked for; an earlier one's answer is dropped.
    asked: u64,
}

impl Ticked {
    /// What deleting `numbers` together gives back besides the garbage,
    /// if they are what was priced.
    pub fn frees(&self, numbers: &[u32]) -> Option<u64> {
        self.priced.as_ref().filter(|(priced, _)| priced == numbers).map(|&(_, bytes)| bytes)
    }

    /// What deleting the ticked generations gives back, once priced.
    pub fn priced(&self) -> Option<u64> {
        let numbers: Vec<u32> = self.numbers.iter().copied().collect();
        self.frees(&numbers)
    }
}

pub(crate) fn short_pin(rev: &str) -> &str {
    rev.get(..7).unwrap_or(rev)
}

/// What the input asks for. Only an explicit revision in `original` is a
/// pin. A Git pin can also name a ref, but it doesn't follow that ref.
pub enum BranchSource {
    Branch(Option<String>),
    Pinned(String),
}

impl BranchSource {
    pub fn of(input: &Input) -> Self {
        if let Some(rev) = input.original.as_ref().and_then(|source| source.rev.as_ref()) {
            return Self::Pinned(rev.clone());
        }
        Self::Branch(input.original.as_ref().or(input.locked.as_ref()).and_then(|source| source.reference.clone()))
    }

    pub fn follows(&self, name: &str) -> bool {
        matches!(self, Self::Branch(Some(branch)) if branch == name)
    }

    fn into_label(self) -> String {
        match self {
            Self::Branch(name) => name.unwrap_or_else(|| "the repository's default branch".into()),
            Self::Pinned(rev) => format!("pinned commit {}", short_pin(&rev)),
        }
    }
}

/// Choosing another branch for an input to follow.
pub struct BranchChooser {
    pub sheet: WindowKey,
    pub input: String,
    /// GitHub's owner and repository, whose branches can be listed.
    pub repo: Option<(String, String)>,
    pub current: BranchSource,
    pub typed: String,
    /// GitHub's answer, once it comes.
    pub branches: Option<Result<Vec<String>, String>>,
}

pub struct ComparisonSheet {
    pub sheet: WindowKey,
    pub input: String,
    pub link: crate::update_history::Link,
    pub details: Option<Arc<crate::comparison::Details>>,
    pub path: Vec<usize>,
    pub packages: bool,
    pub query: String,
}

impl ComparisonSheet {
    pub fn node(&self) -> Option<&crate::comparison::Delta> {
        let mut node = &self.details.as_ref()?.root;
        for &index in &self.path {
            node = node.children.get(index)?;
        }
        Some(node)
    }
}

/// Something to take out of the system's packages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removal {
    /// A NixOS program switched on in `yukimi.nix`.
    Program(String),
    /// A package in `yukimi.nix`.
    Package(String),
    /// An entry of `environment.systemPackages` (no user) or of a user's
    /// `packages`.
    Listed { attr: String, user: Option<String> },
    /// An application listed in a system catalog's setting.
    App { setting: String, id: String, name: String },
    /// A package in the current user's own profile.
    ForMe(String),
}

#[derive(Clone)]
pub enum Msg {
    // Reading.
    Reload,
    Read {
        epoch: u64,
        model: Arc<Model>,
    },
    StoreRead {
        epoch: u64,
        store: Arc<Store>,
        problems: Vec<String>,
    },
    /// What deleting generations would give back, measured on disk (none
    /// when nothing was measured).
    Measured {
        epoch: u64,
        freeable: Option<Arc<Freeable>>,
    },
    FlakeNixpkgs {
        epoch: u64,
        path: String,
    },
    IndexCached {
        index: Arc<PackageIndex>,
        current: bool,
    },
    IndexMade(Result<Arc<PackageIndex>, String>),
    /// Make the package index now (Discover's "Make the list").
    MakeIndex,

    // Places.
    Show(Page),

    // Updates.
    CheckUpdates,
    Checked(Result<Arc<UpdateCheck>, String>),
    /// Update these sources.
    Update(Vec<String>),
    ChooseBranch(String),
    InspectChanges(String),
    ComparisonLoaded(WindowKey, Arc<crate::comparison::Details>),
    ComparisonInto(usize),
    ComparisonBack,
    ComparisonPackages(bool),
    ComparisonQuery(String),
    Branches(Result<Vec<String>, String>),
    BranchTyped(String),
    Follow(String),
    /// Update Sekka early (from its main branch), or from the nightly.
    Early(bool),

    // Desktops.
    /// Choose `id` for `setting` (or, for a list, take it out).
    Pick {
        setting: String,
        id: String,
        on: bool,
    },
    /// Put the choices back as the configuration has them.
    RevertChoices,
    /// Put one choice back.
    UndoChoice(String),
    /// Build the system with the choices made.
    ApplyChoices,

    // Discover.
    Search(String),
    Found {
        number: u64,
        query: String,
        index: usize,
        results: Arc<Vec<Package>>,
    },
    Open(Package),
    TryIt(Package),
    InstallForMe(Package),
    InstallForEveryone(String),
    InstallApp(String),

    // Installed.
    Filter(String),
    ShowAll,
    Remove(Removal),
    /// Inspect an entry in the current user's Nix profile.
    InspectUserPackage(String),
    /// Open the user's Nix profile generation history sheet.
    OpenUserProfileHistory,
    /// Upgrade one flake-installed package in the current user's Nix profile.
    UpgradeForMe(String),
    /// Upgrade every upgradeable flake-installed package in the current user's Nix profile.
    UpgradeAllForMe,
    /// Reinstall a user-profile package from the running system's current Nixpkgs.
    MatchSystemNixpkgs(String),
    /// Ask to remove all active user-profile packages currently overriding the system.
    RemoveUserOverrides,
    /// Ask to roll back the current user's Nix profile (previous generation, or `Some(n)`).
    RollbackUserProfile(Option<u32>),
    /// Ask to delete non-current generations of the current user's Nix profile.
    WipeUserProfileHistory,

    // History.
    ToggleGeneration(u32),
    Changes(u32, Changes),
    ReturnTo(u32),
    /// Ask before deleting a generation.
    Delete(u32),
    /// Tick or untick a generation to delete with others; with Shift
    /// (`run`), every one from the last ticked or unticked.
    Tick {
        number: u32,
        on: bool,
        run: bool,
    },
    /// Tick every generation that may be deleted, or none.
    TickAll(bool),
    /// Ask before deleting the ticked generations.
    DeleteTicked,
    /// What deleting the ticked generations together gives back, for the
    /// pricing asked for `asked`.
    Priced {
        asked: u64,
        numbers: Vec<u32>,
        bytes: u64,
    },

    // Storage.
    Older(usize),
    CleanUp,
    ToggleRoots,
    /// Group the heaviest packages' versions by app, or list each version.
    GroupByApp(bool),

    // Operations.
    Confirm {
        heading: String,
        body: String,
        action: String,
        operation: Operation,
    },
    Run(Operation),
    Job(u64, JobEvent),
    StopJob,
    CloseJob,
    RetryAuthentication,
    JobDetails(bool),
    /// Put the log on the clipboard.
    CopyLog,
    /// A finished job's sheet closes by itself.
    JobLinger(u64),
    /// Nix has been quiet: look whether to say so.
    JobQuiet,

    // Finishing an update.
    Restart,
    SignOut,
    Finished(Result<(), String>),

    // Everywhere.
    CloseSheet(WindowKey),
    OpenUrl(String),
    Note(String),
    NoteGone(u64),
    /// A later launch's arguments.
    Launched(Vec<String>),
}

/// A query for the search thread: its number, the text, and the index.
type Query = (u64, String, Arc<PackageIndex>);

/// What a search found: for which query, in which index, and the packages.
pub struct Found {
    pub query: String,
    pub index: usize,
    pub results: Arc<Vec<Package>>,
}

/// An index's identity, so results from an index since replaced aren't
/// shown for the new one.
pub fn index_id(index: &Arc<PackageIndex>) -> usize {
    Arc::as_ptr(index) as usize
}

pub struct Yukimi {
    pub source: Source,
    pub runner: Runner,
    pub clock: Clock,
    pub model: Arc<Model>,
    /// Reading the configuration and generations.
    pub loading: bool,
    /// Reading the store.
    pub reading_store: bool,
    /// Measuring what deleting generations would give back.
    pub measuring: bool,
    epoch: u64,

    pub index: Option<Arc<PackageIndex>>,
    /// The index loaded is for another version of Nixpkgs than the
    /// system's, while the right one is made.
    pub index_stale: bool,
    pub indexing: bool,

    pub check: Option<Arc<UpdateCheck>>,
    pub checking: bool,

    pub page: Page,
    pub window: WindowKey,

    pub query: String,
    asked: u64,
    pub found: Option<Found>,
    searcher: Option<mpsc::Sender<Query>>,
    /// A package's details, in a sheet.
    pub details: Option<(WindowKey, Package)>,
    /// A user-profile package's inspector sheet, keyed by its profile entry name.
    pub user_package: Option<(WindowKey, String)>,
    /// The user's Nix profile generation history sheet.
    pub user_profile_history: Option<WindowKey>,

    pub filter: String,
    pub show_all: bool,

    pub opened: BTreeSet<u32>,
    pub changes: HashMap<u32, Changes>,
    /// Generations ticked to delete together.
    pub ticked: Ticked,

    /// Delete generations older than: a week, a month, three months, or
    /// keep them all.
    pub older: usize,
    pub roots_open: bool,
    /// The heaviest packages with each app's versions grouped.
    pub by_app: bool,

    pub branch: Option<BranchChooser>,
    pub comparison: Option<ComparisonSheet>,

    /// Choices made on the Desktops page and not applied yet: each
    /// setting's values in full.
    pub draft: BTreeMap<String, Vec<String>>,
    /// Choices Yukimi moved by itself (a default desktop whose desktop was
    /// taken out), to put back if what they were comes back.
    moved: BTreeSet<String>,
    /// What the command line asked for, once the system is read.
    pub launch: Option<Launch>,

    pub job: Option<Job>,
    pub job_sheet: Option<WindowKey>,
    jobs: u64,
    quiet_timer: Option<TimerHandle>,

    /// Notes in the status line, newest last.
    pub notes: VecDeque<(u64, String)>,
    notes_made: u64,
    /// Check for updates by itself when Updates opens and the last check
    /// is old (as the GTK Yukimi does).
    pub auto_check: bool,
    /// Where later launches hand over their arguments, until Yukimi
    /// starts listening.
    pub listener: Option<std::os::unix::net::UnixListener>,
    /// Time spent in `update` and `view` over this (`YUKIMI_STALLS`).
    stalls: Option<Duration>,
}

impl Yukimi {
    /// Yukimi for this computer.
    pub fn new() -> Yukimi {
        Yukimi::with(Source::System(Paths::from_env()), Runner::Real, Clock::System)
    }

    /// Yukimi for the sample system: nothing is read or changed.
    pub fn sample() -> Yukimi {
        let model = Arc::new(crate::fixture::model());
        let mut app = Yukimi::with(
            Source::Sample(model.clone()),
            Runner::Mock(Arc::new(|_| Vec::new())),
            Clock::Fixed(crate::fixture::NOW, crate::fixture::HOUR),
        );
        app.check = Some(Arc::new(crate::fixture::check(&model)));
        app.index = Some(Arc::new(crate::fixture::index()));
        app
    }

    pub fn with(source: Source, runner: Runner, clock: Clock) -> Yukimi {
        Yukimi {
            source,
            runner,
            clock,
            model: Arc::new(Model::default()),
            loading: true,
            reading_store: true,
            measuring: false,
            epoch: 0,
            index: None,
            index_stale: false,
            indexing: false,
            check: None,
            checking: false,
            page: Page::Overview,
            window: WindowKey::NONE,
            query: String::new(),
            asked: 0,
            found: None,
            searcher: None,
            details: None,
            user_package: None,
            user_profile_history: None,
            filter: String::new(),
            show_all: false,
            opened: BTreeSet::new(),
            changes: HashMap::new(),
            ticked: Ticked::default(),
            older: 1,
            roots_open: false,
            by_app: false,
            branch: None,
            comparison: None,
            draft: BTreeMap::new(),
            moved: BTreeSet::new(),
            launch: None,
            job: None,
            job_sheet: None,
            jobs: 0,
            quiet_timer: None,
            notes: VecDeque::new(),
            notes_made: 0,
            listener: None,
            auto_check: true,
            stalls: std::env::var("YUKIMI_STALLS").ok().map(|v| Duration::from_millis(v.trim().parse().unwrap_or(50))),
        }
    }

    pub fn now(&self) -> i64 {
        self.clock.now()
    }

    /// Say how long `what` took, if it held up the interface for longer
    /// than `YUKIMI_STALLS` allows.
    pub fn stalled(&self, what: &str, started: Instant) {
        if let Some(limit) = self.stalls {
            let took = started.elapsed();
            if took > limit {
                eprintln!("yukimi: the interface was busy for {} ms ({what})", took.as_millis());
            }
        }
    }

    /// How updating would move each source, as the last check found.
    pub fn movements(&self) -> Option<std::collections::BTreeMap<String, yukimi_config::lock::Movement>> {
        self.check.as_ref().map(|c| checks::movements(&self.model, c))
    }

    /// Whether the configuration is one Sekka's single update knows.
    pub fn sekka(&self) -> bool {
        match &self.source {
            Source::System(_) => checks::is_sekka(&self.model),
            Source::Sample(_) => self.model.inputs.iter().any(|i| i.name == "sekka"),
        }
    }

    fn note(&mut self, text: impl Into<String>, cx: &mut Cx<Msg>) {
        self.notes_made += 1;
        self.notes.push_back((self.notes_made, text.into()));
        while self.notes.len() > 3 {
            self.notes.pop_front();
        }
        cx.after(NOTE_FOR, Msg::NoteGone(self.notes_made));
    }

    // Reading.

    /// Read everything again, away from the interface: the configuration
    /// and generations first, then the store. What was shown stays until
    /// its new version is read.
    fn reload(&mut self, cx: &mut Cx<Msg>) {
        self.epoch += 1;
        self.loading = true;
        let epoch = self.epoch;
        match self.source.clone() {
            Source::System(paths) => cx.spawn(move || Msg::Read { epoch, model: Arc::new(Model::quick(&paths)) }),
            Source::Sample(model) => cx.send(Msg::Read { epoch, model }),
        }
    }

    fn read(&mut self, epoch: u64, model: Arc<Model>, cx: &mut Cx<Msg>) {
        if epoch != self.epoch {
            return;
        }
        let sample = matches!(self.source, Source::Sample(_));
        let mut model = Arc::unwrap_or_clone(model);
        if !sample {
            model.store = self.model.store.clone();
            model.freeable = self.model.freeable.clone();
        }
        if self.check.is_none() && !sample {
            self.check = checks::load(&checks::subject(&model)).map(Arc::new);
        }
        let flake_nixpkgs =
            (model.nixpkgs.is_none() && model.setup.kind == Kind::Flake && !sample).then(|| model.setup.flake());
        let generations = model.generations.clone();
        let store = model.store.clone();
        self.model = Arc::new(model);
        self.loading = false;
        if let Some((_, name)) = &self.user_package
            && !self.model.user_packages.iter().any(|e| e.name == *name)
        {
            self.close_user_package(cx);
        }
        // What has been applied is no longer a change.
        let configured = self.model.configured.choices.clone();
        self.draft.retain(|setting, values| configured.get(setting) != Some(values));
        // Deleted, or now in use, they are no longer ticked.
        let deletable: BTreeSet<u32> = self.deletable().collect();
        self.ticked.numbers.retain(|n| deletable.contains(n));
        self.ticked.anchor = self.ticked.anchor.filter(|n| deletable.contains(n));
        self.price_ticked(cx);
        let draft = &self.draft;
        self.moved.retain(|setting| draft.contains_key(setting));
        if let Some(launch) = self.launch.take() {
            self.propose(launch, cx);
        }
        self.ensure_index(false, cx);
        if self.page == Page::Updates {
            self.check_if_stale(cx);
        }
        if sample {
            self.reading_store = store.is_none();
            return;
        }
        self.reading_store = true;
        // A flake whose facts don't say which Nixpkgs it uses: ask Nix.
        if let Some(flake) = flake_nixpkgs {
            cx.spawn(move || match yukimi_system::nix::flake_nixpkgs(&flake) {
                Ok(path) => Msg::FlakeNixpkgs { epoch, path },
                Err(_) => Msg::FlakeNixpkgs { epoch, path: String::new() },
            });
        }
        // Then what deleting generations would give back, which reads the
        // store's files: only for this computer's own system.
        let measure = matches!(&self.source, Source::System(paths) if !paths.elsewhere);
        self.measuring = measure;
        let tx = cx.stream();
        cx.spawn(move || {
            let (store, problems) = Store::load(&generations);
            let store = Arc::new(store);
            tx.send(Msg::StoreRead { epoch, store: store.clone(), problems });
            let freeable =
                measure.then(|| Arc::new(Freeable::measure(store.clone(), &generations, yukimi_system::now())));
            Msg::Measured { epoch, freeable }
        });
    }

    /// Load the package index for the system's Nixpkgs, or make it (`build`
    /// makes it again even when there is one). While it is made, the index
    /// of an earlier Nixpkgs serves, if there is one. Made only once
    /// Discover has been shown, since it takes a minute and a few gigabytes
    /// of memory.
    fn ensure_index(&mut self, build: bool, cx: &mut Cx<Msg>) {
        if matches!(self.source, Source::Sample(_)) {
            return;
        }
        let wanted = self.page == Page::Discover || self.index.is_some();
        if self.indexing || !wanted || (self.index.is_some() && !self.index_stale && !build) {
            return;
        }
        let (Some(nixpkgs), Some(cache)) = (self.model.nixpkgs.clone(), crate::paths::cache_dir()) else {
            return;
        };
        self.indexing = true;
        let tx = cx.stream();
        cx.spawn(move || {
            // What is cached comes first: this Nixpkgs's index (Yukimi's own,
            // or the GTK Yukimi's), or an older one to use while this one is
            // made.
            let mut current = false;
            if !build {
                let shared = crate::paths::shared_cache_dir();
                let cached = [Some(cache.clone()), shared]
                    .into_iter()
                    .flatten()
                    .filter_map(|dir| yukimi_system::index::load_cached(&dir, &nixpkgs))
                    .max_by_key(|(_, current)| *current);
                if let Some((index, is_current)) = cached {
                    current = is_current;
                    tx.send(Msg::IndexCached { index: Arc::new(index), current });
                }
            }
            if current {
                return Msg::IndexMade(Err(String::new()));
            }
            Msg::IndexMade(yukimi_system::index::make(&cache, &nixpkgs).map(Arc::new))
        });
    }

    // Updates.

    /// Check for updates when the last check is older than a few minutes (or
    /// there hasn't been one), as when Updates is opened.
    fn check_if_stale(&mut self, cx: &mut Cx<Msg>) {
        if !self.auto_check {
            return;
        }
        let stale = self.check.as_ref().is_none_or(|c| c.stale(self.now()));
        let has_sources = !self.model.inputs.is_empty() || !self.model.channels.is_empty();
        if stale && !self.loading && has_sources && !matches!(self.source, Source::Sample(_)) {
            self.check_updates(cx);
        }
    }

    fn check_updates(&mut self, cx: &mut Cx<Msg>) {
        if self.checking {
            return;
        }
        if matches!(self.source, Source::Sample(_)) {
            self.note("The sample system has no sources to ask", cx);
            return;
        }
        self.checking = true;
        let model = self.model.clone();
        cx.spawn(move || Msg::Checked(checks::run(&model).map(Arc::new)));
    }

    // Discover.

    /// Send the current query to the search thread.
    fn ask(&mut self, cx: &mut Cx<Msg>) {
        let Some(index) = self.index.clone() else { return };
        if self.query.trim().is_empty() {
            return;
        }
        if self.found.as_ref().is_some_and(|f| f.query == self.query && f.index == index_id(&index)) {
            return;
        }
        self.asked += 1;
        let searcher = self.searcher.get_or_insert_with(|| {
            let (queries, incoming) = mpsc::channel::<Query>();
            let answer = cx.stream();
            let _ = std::thread::Builder::new().name("yukimi-search".into()).spawn(move || {
                while let Ok(mut query) = incoming.recv() {
                    // Only the newest query is answered.
                    while let Ok(newer) = incoming.try_recv() {
                        query = newer;
                    }
                    let (number, text, index) = query;
                    let results: Vec<Package> = index.search(&text, RESULTS).into_iter().cloned().collect();
                    let id = index_id(&index);
                    if !answer.send(Msg::Found { number, query: text, index: id, results: Arc::new(results) }) {
                        break;
                    }
                }
            });
            queries
        });
        let _ = searcher.send((self.asked, self.query.clone(), index));
    }

    // Operations.

    /// Why nothing can be changed from here, when it can't.
    fn cannot_run(&self, operation: &Operation) -> Option<String> {
        if let Some(job) = &self.job
            && job.running()
        {
            return Some("Yukimi is already changing the system; wait for that to finish".to_owned());
        }
        match &self.source {
            Source::System(paths) if paths.elsewhere => {
                Some(format!("Yukimi is only looking at {}, so it changes nothing", paths.etc.display()))
            }
            _ if matches!(operation, Operation::ChangeSystem { .. } | Operation::Choose { .. }) => {
                self.model.cannot_change_system()
            }
            _ => None,
        }
    }

    /// Run an operation in a sheet showing its progress, then read
    /// everything again.
    fn run(&mut self, operation: Operation, cx: &mut Cx<Msg>) {
        let operation = if self.model.setup.kind == Kind::Flake && operation.needs_preflight() {
            Operation::CheckUpdate { operation: Box::new(operation) }
        } else {
            operation
        };
        if let Some(why) = self.cannot_run(&operation) {
            self.note(why, cx);
            return;
        }
        self.close_details(cx);
        self.close_user_package(cx);
        self.close_user_profile_history(cx);
        if let Some(sheet) = self.job_sheet.take() {
            cx.close_window(sheet);
        }
        self.jobs += 1;
        let id = self.jobs;
        let job = Job::new(operation.clone(), id);
        let stop = job.stop.clone();
        self.job = Some(job);
        self.job_sheet = Some(cx.show_sheet(self.window));
        let steps = match &self.runner {
            Runner::Real => operation.steps(&self.model),
            Runner::Mock(steps) => steps(&operation),
        };
        let tx = cx.stream();
        let system = operation.is_system();
        let _ = std::thread::Builder::new().name("yukimi-job".into()).spawn(move || {
            let sink = tx.clone();
            crate::job::work(
                steps,
                stop,
                move |event| {
                    sink.send(Msg::Job(id, event));
                },
                move |out| if system { crate::job::finish_report(out) } else { out },
            );
        });
        if let Some(t) = self.quiet_timer.take() {
            cx.cancel(t);
        }
        self.quiet_timer = Some(cx.every(Duration::from_secs(5), Msg::JobQuiet));
    }

    fn job_event(&mut self, id: u64, event: JobEvent, cx: &mut Cx<Msg>) {
        let Some(job) = self.job.as_mut().filter(|j| j.id == id) else { return };
        let mut checked = None;
        let event = if let (Operation::CheckUpdate { operation }, JobEvent::Done(Ok(out))) = (&job.operation, &event) {
            if job.stop.requested() {
                JobEvent::Done(Err("Compatibility check stopped. No system configuration was changed.".into()))
            } else {
                match serde_json::from_str::<yukimi_system::preflight::Report>(out) {
                    Ok(report) => {
                        checked = Some(Operation::CheckedUpdate { operation: operation.clone(), report });
                        event
                    }
                    Err(_) => JobEvent::Done(Err(
                        "The compatibility check returned an unreadable result. The update was not started.".into(),
                    )),
                }
            }
        } else {
            event
        };
        let Some(outcome) = job.take(event, Instant::now()).cloned() else { return };
        if let Some(t) = self.quiet_timer.take() {
            cx.cancel(t);
        }
        let update = job.operation.is_update();
        if let Some(operation) = checked {
            let warning = match &operation {
                Operation::CheckedUpdate { report, .. } => report.warning(),
                _ => None,
            };
            self.close_job(cx);
            if let Some(warning) = warning {
                self.confirm(
                    "Some packages need to be built".into(),
                    warning,
                    "Build and Update".into(),
                    operation,
                    cx,
                );
            } else {
                self.run(operation, cx);
            }
            return;
        }
        match outcome {
            Outcome::Done(text) => {
                if update {
                    self.show(Page::Updates, cx);
                } else {
                    self.note(text, cx);
                }
                cx.after(crate::job::LINGER, Msg::JobLinger(id));
            }
            Outcome::Failed(_) => {}
        }
        self.reload(cx);
    }

    fn close_job(&mut self, cx: &mut Cx<Msg>) {
        if self.job.as_ref().is_some_and(Job::running) {
            return;
        }
        if let Some(sheet) = self.job_sheet.take() {
            cx.close_window(sheet);
        }
        self.job = None;
    }

    /// Ask before an operation that changes the whole system.
    fn confirm(&mut self, heading: String, body: String, action: String, operation: Operation, cx: &mut Cx<Msg>) {
        if let Some(why) = self.cannot_run(&operation) {
            self.note(why, cx);
            return;
        }
        let alert = Alert::new(heading, body).cancel_button("Cancel").default_button(action, Msg::Run(operation));
        cx.alert(self.window, alert);
    }

    /// Ask before a destructive operation: the confirming button is marked
    /// destructive (not the default Return action), so an accidental keypress
    /// or misclick can't trigger it immediately.
    fn confirm_destructive(
        &mut self,
        heading: String,
        body: String,
        action: String,
        operation: Operation,
        cx: &mut Cx<Msg>,
    ) {
        if let Some(why) = self.cannot_run(&operation) {
            self.note(why, cx);
            return;
        }
        let alert = Alert::new(heading, body).cancel_button("Cancel").destructive_button(action, Msg::Run(operation));
        cx.alert(self.window, alert);
    }

    /// Ask before deleting generations: what they give back and when, and
    /// whether to collect garbage now to get it.
    fn ask_delete(&mut self, numbers: Vec<u32>, cx: &mut Cx<Msg>) {
        let known: Vec<(u32, bool)> = numbers
            .iter()
            .filter_map(|n| self.model.generations.iter().find(|g| g.number == *n))
            .map(|g| (g.number, g.deletable()))
            .collect();
        if known.is_empty() {
            return;
        }
        let in_use: Vec<u32> = known.iter().filter(|(_, deletable)| !deletable).map(|&(n, _)| n).collect();
        if !in_use.is_empty() {
            let stays = if in_use.len() == 1 { "is in use, so it stays" } else { "are in use, so they stay" };
            self.note(format!("{} {stays}", ops::capitalized(&generation_words(&in_use))), cx);
            return;
        }
        let numbers: Vec<u32> = known.iter().map(|&(n, _)| n).collect();
        let every = self.deletable().all(|n| numbers.contains(&n));
        let delete = |collect| Operation::Delete { generations: numbers.clone(), collect };
        if let Some(why) = self.cannot_run(&delete(false)) {
            self.note(why, cx);
            return;
        }
        let freeable = self.model.freeable.as_deref();
        let bytes = match numbers.as_slice() {
            [one] => freeable.and_then(|f| f.generation(*one)),
            _ => self.ticked.frees(&numbers),
        };
        let one = numbers.len() == 1;
        let frees = match (bytes, one) {
            (Some(0), true) => "Deleting it frees nothing by itself: all it has is shared with other generations or \
                                kept by something else."
                .to_owned(),
            (Some(0), false) => "Deleting them frees nothing by themselves: all they have is shared with other \
                                 generations or kept by something else."
                .to_owned(),
            (Some(bytes), _) => format!(
                "Deleting {} frees about {} once garbage is collected.",
                if one { "it" } else { "them" },
                human_size(bytes)
            ),
            (None, true) => "What only it has goes once garbage is collected.".to_owned(),
            (None, false) => "What only they have goes once garbage is collected.".to_owned(),
        };
        let also = match freeable {
            Some(f) if f.garbage > 0 => format!(", with {} that nothing needs already", human_size(f.garbage)),
            _ => String::new(),
        };
        let leave = if one { "It leaves" } else { "They leave" };
        let last = if every { " Only what's in use stays, with nothing older to go back to." } else { "" };
        let body = format!(
            "{leave} the boot menu, and can't be returned to.{last} {frees} Delete and Clean Up collects it \
             now{also}; Delete leaves it for the next clean-up. Both ask for an administrator password."
        );
        let alert = Alert::new(format!("Delete {}?", generation_words(&numbers)), body)
            .cancel_button("Cancel")
            .button("Delete", Msg::Run(delete(false)))
            .destructive_button("Delete and Clean Up", Msg::Run(delete(true)));
        cx.alert(self.window, alert);
    }

    /// Tick or untick `number`, or with `run` every generation from the one
    /// last ticked or unticked to it, then price them together.
    fn tick(&mut self, number: u32, on: bool, run: bool, cx: &mut Cx<Msg>) {
        let (low, high) = match self.ticked.anchor {
            Some(anchor) if run => (anchor.min(number), anchor.max(number)),
            _ => (number, number),
        };
        let numbers: Vec<u32> = self.deletable().filter(|n| (low..=high).contains(n)).collect();
        for n in numbers {
            if on {
                self.ticked.numbers.insert(n);
            } else {
                self.ticked.numbers.remove(&n);
            }
        }
        self.ticked.anchor = Some(number);
        self.price_ticked(cx);
    }

    /// The generations that may be deleted: not the running one, the one
    /// the next start uses, or the one this computer started with.
    pub fn deletable(&self) -> impl Iterator<Item = u32> + '_ {
        self.model.generations.iter().filter(|g| g.deletable()).map(|g| g.number)
    }

    /// Price the ticked generations together, unless that is known: away
    /// from the interface, since each one's closure is followed.
    fn price_ticked(&mut self, cx: &mut Cx<Msg>) {
        let numbers: Vec<u32> = self.ticked.numbers.iter().copied().collect();
        if self.ticked.frees(&numbers).is_some() {
            return;
        }
        self.ticked.asked += 1;
        self.ticked.priced = None;
        let Some(freeable) = self.model.freeable.clone() else { return };
        match numbers.as_slice() {
            [] => {}
            [one] => self.ticked.priced = freeable.generation(*one).map(|bytes| (numbers, bytes)),
            _ => {
                let asked = self.ticked.asked;
                cx.spawn(move || {
                    let bytes = freeable.together(&numbers);
                    Msg::Priced { asked, numbers, bytes }
                });
            }
        }
    }

    fn close_details(&mut self, cx: &mut Cx<Msg>) {
        if let Some((sheet, _)) = self.details.take() {
            cx.close_window(sheet);
        }
    }

    fn close_user_package(&mut self, cx: &mut Cx<Msg>) {
        if let Some((sheet, _)) = self.user_package.take() {
            cx.close_window(sheet);
        }
    }

    fn close_user_profile_history(&mut self, cx: &mut Cx<Msg>) {
        if let Some(sheet) = self.user_profile_history.take() {
            cx.close_window(sheet);
        }
    }

    fn show(&mut self, page: Page, cx: &mut Cx<Msg>) {
        self.page = page;
        self.ensure_index(false, cx);
        match page {
            Page::Updates => self.check_if_stale(cx),
            Page::Discover => cx.focus("search"),
            _ => {}
        }
    }

    // What installing and removing change.

    fn install_for_everyone(&mut self, attr: String, cx: &mut Cx<Msg>) {
        let mut packages = self.model.configured.yukimi.packages.clone();
        if !packages.contains(&attr) {
            packages.push(attr.clone());
        }
        self.confirm(
            format!("Install {attr} for everyone?"),
            "Yukimi adds it to the system configuration and builds the new system, which asks for an administrator \
             password and can take a few minutes. The current version stays in History."
                .to_owned(),
            "Install".to_owned(),
            Operation::ChangeSystem {
                change: SystemChange { packages: Some(packages), ..SystemChange::default() },
                what: attr,
                adding: true,
            },
            cx,
        );
    }

    fn install_app(&mut self, app: &Application, cx: &mut Cx<Msg>) {
        if app.unavailable.is_some() {
            return;
        }
        let change = app_change(&self.model, app);
        self.confirm(
            format!("Install {}?", app.name),
            "It is installed for everyone on this computer. Yukimi changes the system configuration and builds the \
             new system, which asks for an administrator password. The current version stays in History."
                .to_owned(),
            "Install".to_owned(),
            Operation::ChangeSystem { change, what: app.name.clone(), adding: true },
            cx,
        );
    }

    fn remove(&mut self, removal: Removal, cx: &mut Cx<Msg>) {
        let model = self.model.clone();
        let mine = &model.configured.yukimi;
        let (what, change) = match removal {
            Removal::ForMe(name) => {
                self.close_user_package(cx);
                let found = model.user_packages.iter().find(|e| e.name == name);
                let title = found.map_or(name.as_str(), |e| e.display_name());
                let body = match found {
                    Some(el) if el.shadows_system() => {
                        let names: Vec<String> = el.shadows.iter().map(|s| s.name.clone()).collect();
                        format!(
                            "Takes {title} out of your own Nix profile so the running system's versions take over \
                             again ({}). No password is needed, and the previous profile generation stays in Profile \
                             History.",
                            crate::ui::short_list(&names, 4)
                        )
                    }
                    Some(el) if el.origin() == yukimi_system::profile::Origin::StorePath => {
                        format!(
                            "Takes {title} out of your own Nix profile. It was installed from a pinned Nix store \
                             path, so you can bring this build back from Profile History if needed. No password is \
                             needed."
                        )
                    }
                    _ => format!(
                        "Takes {title} out of your own Nix profile. No password is needed, and the previous profile \
                         generation stays in Profile History."
                    ),
                };
                self.confirm_destructive(
                    format!("Remove {title} from your profile?"),
                    body,
                    "Remove".to_owned(),
                    Operation::RemoveForMe { name },
                    cx,
                );
                return;
            }
            Removal::Program(program) => {
                let name = model
                    .catalog
                    .iter()
                    .find(|a| a.program.as_ref() == Some(&program))
                    .map_or_else(|| program.clone(), |a| a.name.clone());
                let programs = mine.programs.iter().filter(|p| **p != program).cloned().collect();
                (name, SystemChange { programs: Some(programs), ..SystemChange::default() })
            }
            Removal::Package(attr) => {
                let packages = mine.packages.iter().filter(|p| **p != attr).cloned().collect();
                (attr, SystemChange { packages: Some(packages), ..SystemChange::default() })
            }
            Removal::Listed { attr, user: None } => {
                (attr.clone(), SystemChange { unlist_system: vec![attr], ..SystemChange::default() })
            }
            Removal::Listed { attr, user: Some(user) } => {
                (attr.clone(), SystemChange { unlist_user: Some((user, vec![attr])), ..SystemChange::default() })
            }
            Removal::App { setting, id, name } => {
                let ids = model.configured.settings.get(&setting).cloned().unwrap_or_default();
                let ids = ids.into_iter().filter(|i| *i != id).collect();
                (name, SystemChange { applications: Some((setting, ids)), ..SystemChange::default() })
            }
        };
        self.confirm(
            format!("Remove {what}?"),
            "It is removed for everyone on this computer. Yukimi changes the system configuration and builds the \
             new system, which asks for an administrator password. The current version stays in History."
                .to_owned(),
            "Remove".to_owned(),
            Operation::ChangeSystem { change, what, adding: false },
            cx,
        );
    }

    /// Open a generation's row, working out what changed in it.
    fn toggle_generation(&mut self, number: u32, cx: &mut Cx<Msg>) {
        if !self.opened.remove(&number) {
            self.opened.insert(number);
        } else {
            return;
        }
        if matches!(self.changes.get(&number), Some(Changes::Ready { store_read: true, .. })) {
            return;
        }
        let gens = &self.model.generations;
        let Some(i) = gens.iter().position(|g| g.number == number) else { return };
        let this: Generation = gens[i].clone();
        let previous: Option<Generation> = i.checked_sub(1).map(|p| gens[p].clone());
        let store = self.model.store.clone();
        let sample = matches!(self.source, Source::Sample(_));
        self.changes.insert(number, Changes::Working);
        cx.spawn(move || {
            let kept = sample || yukimi_system::saved_configuration(number).is_dir();
            let diff = match (&store, &previous) {
                (Some(store), Some(previous)) => {
                    let (before, after) = (store.closure_of(&previous.target), store.closure_of(&this.target));
                    Some(yukimi_system::diff::diff(&store.graph, &before, &after))
                }
                _ => None,
            };
            Msg::Changes(
                number,
                Changes::Ready { kept, diff, store_read: store.is_some(), has_previous: previous.is_some() },
            )
        });
    }

    fn choose_branch(&mut self, input: String, cx: &mut Cx<Msg>) {
        let Some(found) = self.model.inputs.iter().find(|i| i.name == input) else { return };
        let Some(locked) = &found.locked else { return };
        let current = BranchSource::of(found);
        let repo = locked.github_repo();
        if let Some((owner, name)) = repo.clone()
            && !matches!(self.source, Source::Sample(_))
        {
            cx.spawn(move || Msg::Branches(yukimi_system::updates::github_branches(&owner, &name)));
        }
        let sheet = cx.show_sheet(self.window);
        self.branch = Some(BranchChooser { sheet, input, repo, current, typed: String::new(), branches: None });
        cx.focus("branch");
    }

    fn follow(&mut self, branch: String, cx: &mut Cx<Msg>) {
        let Some(chooser) = self.branch.take() else { return };
        let branch = branch.trim().to_owned();
        if !yukimi_config::branch::valid(&branch) {
            self.note(format!("“{branch}” isn't a branch name Yukimi can use"), cx);
            self.branch = Some(chooser);
            return;
        }
        cx.close_window(chooser.sheet);
        let input = chooser.input;
        if chooser.current.follows(&branch) {
            self.note(format!("{input} already follows {branch}"), cx);
            return;
        }
        let current = chooser.current.into_label();
        self.confirm(
            format!("Follow {branch}?"),
            format!(
                "Yukimi will switch {input} from {current} to {branch} and build your system with its newest commit. \
                 This requires an administrator password. Future updates will follow {branch}. \
                 The current version stays in History."
            ),
            "Follow".to_owned(),
            Operation::FollowBranch { input, branch },
            cx,
        );
    }

    /// Ask before updating Sekka early, or from the nightly again.
    fn ask_early(&mut self, on: bool, cx: &mut Cx<Msg>) {
        if !self.sekka() || self.model.setup.kind != Kind::Flake {
            self.note("Only a Sekka system can update early", cx);
            return;
        }
        // Sekka on another branch or commit isn't on the nightly either.
        let current = match (self.model.track(), on) {
            (Some(Track::Early), true) => return self.note("Sekka updates early already", cx),
            (Some(Track::Nightly), false) => return self.note("Sekka updates from the nightly already", cx),
            (Some(Track::Early), false) => "main".to_owned(),
            (Some(Track::Nightly), true) => "nightly".to_owned(),
            (Some(Track::Pinned(rev)), _) => BranchSource::Pinned(rev).into_label(),
            (Some(Track::Branch(name)), _) => BranchSource::Branch(name).into_label(),
            (None, _) => "its current source".to_owned(),
        };
        let (heading, body, action) = if on {
            // A custom GitHub URL such as /main?dir=sub names main without
            // recording an explicit choice of early updates.
            let change = if current == "main" {
                "Sekka will keep following main with early updates enabled.".to_owned()
            } else {
                format!("Yukimi will switch Sekka from {current} to main.")
            };
            (
                "Turn on early updates?",
                format!(
                    "{change} You'll get changes as soon as they merge, before the nightly checks run. Some \
                     features may stop working. Building packages missing from the cache can take a long time. \
                     Updating now requires an administrator password. The current version stays in History."
                ),
                "Turn On",
            )
        } else {
            (
                "Go back to nightly updates?",
                format!(
                    "Yukimi will switch Sekka from {current} to nightly. The latest nightly has passed its checks \
                     but may be older than what you have. Updating now requires an administrator password. \
                     The current version stays in History."
                ),
                "Go Back",
            )
        };
        self.confirm(heading.to_owned(), body, action.to_owned(), Operation::Early { on }, cx);
    }

    // Desktops.

    /// The system's own choices, as its distribution declares them.
    pub fn choices(&self) -> &[Choice] {
        &self.model.setup.facts.choices
    }

    /// What `setting` is to be: the choice made here, else what the
    /// configuration says.
    pub fn chosen(&self, setting: &str) -> Vec<String> {
        self.draft.get(setting).or_else(|| self.model.configured.choices.get(setting)).cloned().unwrap_or_default()
    }

    /// The choices made here that differ from the configuration, in the
    /// order the system declares them.
    pub fn choice_changes(&self) -> Vec<(String, Vec<String>)> {
        self.choices()
            .iter()
            .filter_map(|c| {
                let values = self.draft.get(&c.setting)?;
                (self.model.configured.choices.get(&c.setting) != Some(values))
                    .then(|| (c.setting.clone(), values.clone()))
            })
            .collect()
    }

    /// Why the choices as made can't be applied: one outside the choice it
    /// must be within, or an option without what it needs.
    pub fn choice_problems(&self) -> Vec<String> {
        let title = |setting: &str| {
            self.choices().iter().find(|c| c.setting == setting).map_or(setting.to_owned(), |c| c.title.clone())
        };
        let mut problems = Vec::new();
        for choice in self.choices() {
            let values = self.chosen(&choice.setting);
            if let Err(e) = choice.allows(&values) {
                problems.push(match (choice.many, values.is_empty()) {
                    (true, true) => format!("Choose at least one of the {}", choice.title.to_lowercase()),
                    _ => e,
                });
                continue;
            }
            if let Some(within) = &choice.within {
                let among = self.chosen(within);
                // With nothing to be among, that is the problem to say.
                if !among.is_empty() && values.iter().any(|v| !among.contains(v)) {
                    problems.push(format!(
                        "The {} has to be one of the {}",
                        choice.title.to_lowercase(),
                        title(within).to_lowercase()
                    ));
                }
            }
            for option in choice.options.iter().filter(|o| values.contains(&o.id)) {
                if let Some((setting, value)) = option.needs()
                    && !self.chosen(setting).iter().any(|v| v == value)
                {
                    problems.push(format!(
                        "{} as the {} needs {} among the {}",
                        option.title,
                        choice.title.to_lowercase(),
                        option_title(self.choices(), setting, value),
                        title(setting).to_lowercase()
                    ));
                }
            }
        }
        problems
    }

    /// Choose `values` for `setting`, as a change unless that is what the
    /// configuration says. A choice that must be within this one and no
    /// longer is moves to its first value, and back when what it was
    /// returns.
    fn set_choice(&mut self, setting: &str, values: Vec<String>) {
        if self.model.configured.choices.get(setting) == Some(&values) {
            self.draft.remove(setting);
        } else {
            self.draft.insert(setting.to_owned(), values.clone());
        }
        let inside: Vec<(String, bool)> = self
            .choices()
            .iter()
            .filter(|c| c.within.as_deref() == Some(setting))
            .map(|c| (c.setting.clone(), c.many))
            .collect();
        for (dependent, many) in inside {
            let configured = self.model.configured.choices.get(&dependent).cloned().unwrap_or_default();
            if self.moved.contains(&dependent) && configured.iter().all(|v| values.contains(v)) {
                self.moved.remove(&dependent);
                self.draft.remove(&dependent);
                continue;
            }
            let now = self.chosen(&dependent);
            if now.iter().all(|v| values.contains(v)) {
                continue;
            }
            let kept: Vec<String> = if many {
                now.into_iter().filter(|v| values.contains(v)).collect()
            } else {
                values.first().cloned().into_iter().collect()
            };
            if !kept.is_empty() {
                self.moved.insert(dependent.clone());
                self.set_choice(&dependent, kept);
            }
        }
    }

    fn pick(&mut self, setting: String, id: String, on: bool) {
        let Some(choice) = self.choices().iter().find(|c| c.setting == setting).cloned() else { return };
        if !choice.options.iter().any(|o| o.id == id) {
            return;
        }
        let values = if choice.many {
            let mut values = self.chosen(&setting);
            values.retain(|v| *v != id);
            if on {
                values.push(id);
            }
            // In the order the system offers them.
            let order = |v: &String| choice.options.iter().position(|o| o.id == *v).unwrap_or(usize::MAX);
            values.sort_by_key(order);
            values
        } else if on {
            vec![id]
        } else {
            return;
        };
        // Chosen now, not moved.
        self.moved.remove(&setting);
        self.set_choice(&setting, values);
    }

    /// Ask before building the system with the choices made.
    fn apply_choices(&mut self, cx: &mut Cx<Msg>) {
        let changes = self.choice_changes();
        if changes.is_empty() {
            return;
        }
        if let Some(problem) = self.choice_problems().into_iter().next() {
            self.note(problem, cx);
            return;
        }
        let mut lines = Vec::new();
        let mut names = Vec::new();
        for (setting, values) in &changes {
            let Some(choice) = self.choices().iter().find(|c| &c.setting == setting) else { continue };
            names.push(format!("the {}", choice.title.to_lowercase()));
            let was = self.model.configured.choices.get(setting).cloned().unwrap_or_default();
            let name = |v: &String| option_title(self.choices(), setting, v);
            if choice.many {
                let added: Vec<String> = values.iter().filter(|v| !was.contains(v)).map(name).collect();
                let removed: Vec<String> = was.iter().filter(|v| !values.contains(v)).map(name).collect();
                let mut parts = Vec::new();
                if !added.is_empty() {
                    parts.push(format!("adding {}", words(&added)));
                }
                if !removed.is_empty() {
                    parts.push(format!("removing {}", words(&removed)));
                }
                lines.push(format!("{}: {}.", choice.title, parts.join("; ")));
            } else {
                let to = values.first().map(name).unwrap_or_default();
                let from = was.first().map(name).unwrap_or_default();
                lines.push(format!("{}: {to}, instead of {from}.", choice.title));
            }
        }
        let what = words(&names);
        let main = self.model.setup.main.as_ref().map_or("the configuration".to_owned(), |m| m.display().to_string());
        let body = format!(
            "{}\n\nYukimi writes this into {main} and builds your system, which asks for an administrator password. \
             A change the running system can't take now, such as another login screen, waits for a restart, and \
             Yukimi offers one. The version you have now stays in History.",
            lines.join("\n")
        );
        self.confirm(
            "Apply these changes?".to_owned(),
            body,
            "Apply".to_owned(),
            Operation::Choose { choices: changes, what },
            cx,
        );
    }

    /// Do what the command line asked: propose choices on the Desktops
    /// page, or ask about early updates. Nothing changes until confirmed.
    fn propose(&mut self, launch: Launch, cx: &mut Cx<Msg>) {
        if let Some(page) = launch.page {
            self.show(page, cx);
        }
        let mut proposed = false;
        for (setting, values) in launch.choose {
            match self.choices().iter().find(|c| c.setting == setting) {
                None => self.note(format!("{setting} isn't one of this system's choices"), cx),
                Some(choice) => match choice.allows(&values) {
                    Ok(()) => {
                        self.set_choice(&setting, values);
                        proposed = true;
                    }
                    Err(e) => self.note(e, cx),
                },
            }
        }
        if proposed {
            self.show(Page::Desktops, cx);
        }
        if let Some(on) = launch.early {
            if launch.page.is_none() && !proposed {
                self.show(Page::Updates, cx);
            }
            self.ask_early(on, cx);
        }
    }

    fn finish(&mut self, reboot: bool, cx: &mut Cx<Msg>) {
        if matches!(self.source, Source::Sample(_)) {
            self.note("The sample system doesn't restart", cx);
            return;
        }
        let expected = self.model.completion.action.clone();
        cx.spawn(move || {
            // Respect logind's inhibitors and authorization: never force a
            // restart past another user's session or a running workload.
            if yukimi_system::completion::read().action != expected {
                return Msg::Finished(Err("The update's status changed; checking again".to_owned()));
            }
            let mut command = if reboot {
                let mut c = std::process::Command::new("systemctl");
                c.args(["--check-inhibitors=yes", "reboot"]);
                c
            } else {
                crate::ops::logout_command(std::env::var("XDG_SESSION_ID").ok().as_deref())
            };
            match command.output() {
                Ok(out) if out.status.success() => Msg::Finished(Ok(())),
                Ok(out) => {
                    Msg::Finished(Err(format!("Could not finish: {}", String::from_utf8_lossy(&out.stderr).trim())))
                }
                Err(_) => Msg::Finished(Err("Could not start that. Your session is still running.".to_owned())),
            }
        });
    }
}

impl Default for Yukimi {
    fn default() -> Yukimi {
        Yukimi::new()
    }
}

/// What installing an application changes: its setting's list for one from
/// a system catalog, otherwise `yukimi.nix`.
pub fn app_change(model: &Model, app: &Application) -> SystemChange {
    if let Some(setting) = &app.setting {
        let mut ids = model.configured.settings.get(setting).cloned().unwrap_or_default();
        for id in std::iter::once(&app.id).chain(&app.requires) {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        return SystemChange { applications: Some((setting.clone(), ids)), ..SystemChange::default() };
    }
    let mine = &model.configured.yukimi;
    let mut change = SystemChange::default();
    if !app.packages.is_empty() {
        let mut packages = mine.packages.clone();
        packages.extend(app.packages.iter().filter(|p| !mine.packages.contains(p)).cloned());
        change.packages = Some(packages);
    }
    if let Some(program) = &app.program {
        let mut programs = mine.programs.clone();
        if !programs.contains(program) {
            programs.push(program.clone());
        }
        change.programs = Some(programs);
    }
    change
}

/// Why something can't be installed for everyone, if it can't.
pub fn blocked(model: &Model, unfree: bool) -> Option<String> {
    model
        .cannot_change_system()
        .or_else(|| (unfree && !model.allow_unfree).then(|| "This system doesn't allow unfree software".to_owned()))
}

impl Program for Yukimi {
    type Msg = Msg;

    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.Yukimi", "Yukimi", "Software").icon(Icon::Snowflake).version(env!("CARGO_PKG_VERSION"))
    }

    fn launched(&mut self, cx: &mut Cx<Msg>) {
        self.window = cx.open_window(WindowSpec::new("Yukimi").size(1120.0, 760.0).min_size(760.0, 520.0));
        self.reload(cx);
        if let Some(listener) = self.listener.take() {
            let tx = cx.stream();
            crate::instance::listen(listener, move |args| tx.send(Msg::Launched(args)));
        }
        self.show(self.page, cx);
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<Msg>) {
        let started = Instant::now();
        match msg {
            Msg::Reload => self.reload(cx),
            Msg::Read { epoch, model } => self.read(epoch, model, cx),
            Msg::Measured { epoch, freeable } => {
                if epoch == self.epoch {
                    self.measuring = false;
                    if freeable.is_some() {
                        self.model = Arc::new(Model { freeable, ..(*self.model).clone() });
                        self.ticked.priced = None;
                        self.price_ticked(cx);
                    }
                }
            }
            Msg::StoreRead { epoch, store, problems } => {
                if epoch == self.epoch {
                    self.model = Arc::new(self.model.with_store(store, problems));
                    self.reading_store = false;
                    // What generations changed is worked out again with the new store.
                    let stale: Vec<u32> = self.changes.keys().copied().collect();
                    self.changes.clear();
                    let reopen: Vec<u32> = stale.into_iter().filter(|n| self.opened.remove(n)).collect();
                    for number in reopen {
                        self.toggle_generation(number, cx);
                    }
                }
            }
            Msg::FlakeNixpkgs { epoch, path } => {
                if epoch == self.epoch && !path.is_empty() {
                    self.model = Arc::new(Model { nixpkgs: Some(path), ..(*self.model).clone() });
                    self.ensure_index(false, cx);
                }
            }
            Msg::IndexCached { index, current } => {
                self.index = Some(index);
                self.index_stale = !current;
                self.ask(cx);
            }
            Msg::IndexMade(made) => {
                self.indexing = false;
                match made {
                    Ok(index) => {
                        self.index = Some(index);
                        self.index_stale = false;
                        self.ask(cx);
                    }
                    Err(e) if !e.is_empty() => self.note(e, cx),
                    Err(_) => {}
                }
            }
            Msg::MakeIndex => self.ensure_index(true, cx),
            Msg::Show(page) => self.show(page, cx),

            Msg::CheckUpdates => self.check_updates(cx),
            Msg::Checked(result) => {
                self.checking = false;
                match result {
                    Ok(check) => self.check = Some(check),
                    Err(e) => self.note(format!("Couldn't check for updates: {e}"), cx),
                }
            }
            Msg::Update(inputs) => {
                let sekka = self.sekka();
                let operation = checks::update_operation(&self.model, inputs, sekka);
                self.run(operation, cx);
            }
            Msg::ChooseBranch(input) => self.choose_branch(input, cx),
            Msg::InspectChanges(input) => {
                let moves = self.movements();
                let Some(found) = self.model.inputs.iter().find(|i| i.name == input) else { return };
                let Some(link) = self.model.update_history.link(found, moves.as_ref().and_then(|m| m.get(&input)))
                else {
                    return;
                };
                if let Some(old) = self.comparison.take() {
                    cx.close_window(old.sheet);
                }
                let sheet = cx.show_sheet(self.window);
                self.comparison = Some(ComparisonSheet {
                    sheet,
                    input: input.clone(),
                    link: link.clone(),
                    details: None,
                    path: vec![],
                    packages: false,
                    query: String::new(),
                });
                let model = self.model.clone();
                let remote = matches!(self.source, Source::System(_));
                cx.spawn(move || {
                    Msg::ComparisonLoaded(sheet, Arc::new(crate::comparison::load(&model, &input, &link, remote)))
                });
            }
            Msg::ComparisonLoaded(sheet, details) => {
                if let Some(comparison) = &mut self.comparison
                    && comparison.sheet == sheet
                {
                    comparison.details = Some(details);
                }
            }
            Msg::ComparisonInto(index) => {
                if let Some(comparison) = &mut self.comparison
                    && comparison.node().is_some_and(|n| index < n.children.len())
                {
                    comparison.path.push(index);
                }
            }
            Msg::ComparisonBack => {
                if let Some(comparison) = &mut self.comparison {
                    comparison.path.pop();
                }
            }
            Msg::ComparisonPackages(packages) => {
                if let Some(comparison) = &mut self.comparison {
                    comparison.packages = packages;
                }
            }
            Msg::ComparisonQuery(query) => {
                if let Some(comparison) = &mut self.comparison {
                    comparison.query = query;
                }
            }
            Msg::Branches(result) => {
                if let Some(chooser) = &mut self.branch {
                    chooser.branches = Some(result);
                }
            }
            Msg::BranchTyped(text) => {
                if let Some(chooser) = &mut self.branch {
                    chooser.typed = text;
                }
            }
            Msg::Follow(branch) => self.follow(branch, cx),
            Msg::Early(on) => self.ask_early(on, cx),

            Msg::Pick { setting, id, on } => self.pick(setting, id, on),
            Msg::RevertChoices => {
                self.draft.clear();
                self.moved.clear();
            }
            Msg::UndoChoice(setting) => {
                self.draft.remove(&setting);
                self.moved.remove(&setting);
            }
            Msg::ApplyChoices => self.apply_choices(cx),

            Msg::Search(text) => {
                self.query = text;
                self.ensure_index(false, cx);
                self.ask(cx);
            }
            Msg::Found { number, query, index, results } => {
                if number == self.asked {
                    self.found = Some(Found { query, index, results });
                }
            }
            Msg::Open(package) => {
                self.close_details(cx);
                self.close_user_package(cx);
                self.close_user_profile_history(cx);
                let sheet = cx.show_sheet(self.window);
                self.details = Some((sheet, package));
            }
            Msg::TryIt(package) => {
                let command =
                    ops::try_command(&self.model.nixpkgs_ref(), &package.attr, &package.main_program, package.unfree);
                let tried = match &self.runner {
                    Runner::Real => ops::open_terminal(&command),
                    Runner::Mock(_) => Ok(()),
                };
                match tried {
                    Ok(()) => self.note(format!("Trying {} in a terminal", package.attr), cx),
                    Err(e) => self.note(e, cx),
                }
            }
            Msg::InstallForMe(package) => {
                self.run(Operation::InstallForMe { attr: package.attr.clone(), unfree: package.unfree }, cx)
            }
            Msg::InstallForEveryone(attr) => {
                self.close_details(cx);
                self.close_user_package(cx);
                self.close_user_profile_history(cx);
                match catalog::needing_system(&self.model.catalog, &attr).cloned() {
                    Some(app) => self.install_app(&app, cx),
                    None => self.install_for_everyone(attr, cx),
                }
            }
            Msg::InstallApp(id) => {
                if let Some(app) = self.model.catalog.iter().find(|a| a.id == id).cloned() {
                    self.install_app(&app, cx);
                }
            }

            Msg::Filter(text) => {
                self.filter = text;
                self.show_all = false;
            }
            Msg::ShowAll => self.show_all = true,
            Msg::Remove(removal) => self.remove(removal, cx),
            Msg::InspectUserPackage(name) => {
                if self.model.user_packages.iter().any(|e| e.name == name) {
                    self.close_user_package(cx);
                    let sheet = cx.show_sheet(self.window);
                    self.user_package = Some((sheet, name));
                }
            }
            Msg::OpenUserProfileHistory => {
                self.close_user_profile_history(cx);
                let sheet = cx.show_sheet(self.window);
                self.user_profile_history = Some(sheet);
            }
            Msg::UpgradeForMe(name) => {
                if self.model.user_packages.iter().any(|e| e.name == name && e.can_upgrade()) {
                    self.run(Operation::UpgradeForMe { names: vec![name] }, cx);
                }
            }
            Msg::UpgradeAllForMe => {
                let names: Vec<String> =
                    self.model.upgradeable_user_packages().into_iter().map(|e| e.name.clone()).collect();
                if !names.is_empty() {
                    self.run(Operation::UpgradeForMe { names }, cx);
                }
            }
            Msg::MatchSystemNixpkgs(name) => {
                let found = self
                    .model
                    .user_packages
                    .iter()
                    .find(|e| e.name == name)
                    .and_then(|e| e.package_attr().map(str::to_owned));
                if let Some(attr) = found {
                    let unfree = self.index.as_ref().and_then(|i| i.get(&attr)).is_some_and(|p| p.unfree);
                    self.run(Operation::MatchSystemNixpkgs { name, attr, unfree }, cx);
                }
            }
            Msg::RemoveUserOverrides => {
                let names: Vec<String> =
                    self.model.shadowing_user_packages().into_iter().map(|e| e.name.clone()).collect();
                if names.is_empty() {
                    return;
                }
                let shadowed = crate::ui::short_list(&self.model.shadowed_names(), 4);
                let heading = if names.len() == 1 {
                    format!("Remove {} from your profile?", names[0])
                } else {
                    format!("Remove {} overriding packages from your profile?", names.len())
                };
                let body = format!(
                    "Takes {} out of your own Nix profile so the running system's versions take over again \
                     ({shadowed}). No password is needed, and the previous profile generation stays in Profile \
                     History.",
                    crate::ui::short_list(&names, 4),
                );
                self.confirm_destructive(
                    heading,
                    body,
                    "Remove".to_owned(),
                    Operation::RemoveUserPackages { names },
                    cx,
                );
            }
            Msg::RollbackUserProfile(generation) => {
                let target = generation.or_else(|| self.model.user_profile_previous_generation().map(|g| g.number));
                let Some(n) = target else {
                    self.note("There is no earlier profile generation to return to", cx);
                    return;
                };
                self.close_user_profile_history(cx);
                self.confirm(
                    format!("Return your profile to generation {n}?"),
                    "Switches your own Nix profile back to this generation. System packages are untouched, newer \
                     profile generations stay available, and no password is needed."
                        .to_owned(),
                    "Return".to_owned(),
                    Operation::RollbackUserProfile { generation },
                    cx,
                );
            }
            Msg::WipeUserProfileHistory => {
                let old = self.model.user_profile_old_generations();
                if old == 0 {
                    self.note("No older profile generations to clear", cx);
                    return;
                }
                self.close_user_profile_history(cx);
                let heading = if old == 1 {
                    "Clear 1 old profile generation?".to_owned()
                } else {
                    format!("Clear {old} old profile generations?")
                };
                self.confirm_destructive(
                    heading,
                    "Removes non-current generations of your own Nix profile so you can no longer roll back to them. \
                     Your current profile packages stay as they are, and no password is needed."
                        .to_owned(),
                    "Clear".to_owned(),
                    Operation::WipeUserProfileHistory,
                    cx,
                );
            }

            Msg::ToggleGeneration(number) => self.toggle_generation(number, cx),
            Msg::Changes(number, changes) => {
                if self.opened.contains(&number) {
                    self.changes.insert(number, changes);
                }
            }
            Msg::ReturnTo(number) => {
                let kept = matches!(self.changes.get(&number), Some(Changes::Ready { kept: true, .. }));
                self.confirm(
                    format!("Return to generation {number}?"),
                    if kept {
                        "The running system switches to this version, after an administrator password, and your \
                         choices go back to what they were then (files you have changed by hand since stay as they \
                         are). Newer generations are kept, so you can come back."
                    } else {
                        "The running system switches to this version, after an administrator password. Yukimi didn't \
                         keep the choices it was made from, so your next change builds on today's choices. Newer \
                         generations are kept, so you can come back."
                    }
                    .to_owned(),
                    "Return".to_owned(),
                    Operation::Rollback { generation: number },
                    cx,
                );
            }

            Msg::Delete(number) => self.ask_delete(vec![number], cx),
            Msg::Tick { number, on, run } => self.tick(number, on, run, cx),
            Msg::TickAll(on) => {
                self.ticked.numbers = if on { self.deletable().collect() } else { BTreeSet::new() };
                self.ticked.anchor = None;
                self.price_ticked(cx);
            }
            Msg::DeleteTicked => self.ask_delete(self.ticked.numbers.iter().copied().collect(), cx),
            Msg::Priced { asked, numbers, bytes } => {
                if asked == self.ticked.asked {
                    self.ticked.priced = Some((numbers, bytes));
                }
            }
            Msg::Older(choice) => self.older = choice.min(3),
            Msg::CleanUp => {
                let days = [Some(7), Some(30), Some(90), None][self.older.min(3)];
                let freeable = self.model.freeable.clone();
                let comes_back = |extra: u64| match &freeable {
                    Some(f) => format!(" About {} comes back.", human_size(f.garbage + extra)),
                    None => String::new(),
                };
                self.confirm(
                    "Clean up the store?".to_owned(),
                    match days {
                        Some(d) => {
                            let (numbers, extra) = freeable.as_ref().map_or((&[][..], 0), |f| f.older(d));
                            let which = if freeable.is_some() && numbers.is_empty() {
                                " (none is old enough to go)".to_owned()
                            } else if numbers.is_empty() {
                                String::new()
                            } else {
                                format!(" ({})", generation_words(numbers))
                            };
                            format!(
                                "System generations older than {d} days are deleted{which}, then everything nothing \
                                 needs is removed.{} This asks for an administrator password.",
                                comes_back(extra)
                            )
                        }
                        None => format!(
                            "Everything nothing needs is removed; all generations are kept.{} This asks for an \
                             administrator password.",
                            comes_back(0)
                        ),
                    },
                    "Clean up".to_owned(),
                    Operation::Clean { older_than_days: days },
                    cx,
                );
            }
            Msg::ToggleRoots => self.roots_open = !self.roots_open,
            Msg::GroupByApp(on) => self.by_app = on,

            Msg::Confirm { heading, body, action, operation } => self.confirm(heading, body, action, operation, cx),
            Msg::Run(operation) => self.run(operation, cx),
            Msg::Job(id, event) => self.job_event(id, event, cx),
            Msg::StopJob => {
                if let Some(job) = &mut self.job {
                    job.request_stop();
                }
            }
            Msg::CloseJob => self.close_job(cx),
            Msg::RetryAuthentication => {
                if let Some(job) = &self.job
                    && !job.running()
                    && job.retry_authentication
                {
                    let operation = job.operation.clone();
                    self.run(operation, cx);
                }
            }
            Msg::CopyLog => {
                if let Some(job) = &self.job {
                    let log: Vec<&str> = job.log.iter().map(String::as_str).collect();
                    cx.set_clipboard_text(&log.join("\n"));
                    self.note("Nix's log is on the clipboard", cx);
                }
            }
            Msg::JobDetails(on) => {
                if let Some(job) = &mut self.job {
                    job.details = on;
                }
            }
            Msg::JobLinger(id) => {
                if self.job.as_ref().is_some_and(|j| j.id == id && matches!(j.outcome, Some(Outcome::Done(_)))) {
                    self.close_job(cx);
                }
            }
            Msg::JobQuiet => {}

            Msg::Restart => self.finish(true, cx),
            Msg::SignOut => self.finish(false, cx),
            Msg::Finished(result) => {
                if let Err(e) = result {
                    self.note(e, cx);
                }
                self.reload(cx);
            }

            Msg::CloseSheet(sheet) => {
                if self.comparison.as_ref().is_some_and(|c| c.sheet == sheet) {
                    self.comparison = None;
                }
                if self.details.as_ref().is_some_and(|(s, _)| *s == sheet) {
                    self.details = None;
                }
                if self.user_package.as_ref().is_some_and(|(s, _)| *s == sheet) {
                    self.user_package = None;
                }
                if self.user_profile_history == Some(sheet) {
                    self.user_profile_history = None;
                }
                if self.branch.as_ref().is_some_and(|b| b.sheet == sheet) {
                    self.branch = None;
                }
                cx.close_window(sheet);
            }
            Msg::OpenUrl(url) => {
                if matches!(self.runner, Runner::Real) {
                    cx.open_url(&url);
                }
            }
            Msg::Note(text) => self.note(text, cx),
            Msg::NoteGone(id) => self.notes.retain(|(n, _)| *n != id),
            Msg::Launched(args) => {
                match launch_from_args(&args) {
                    // Proposed once read, with the people read with it.
                    Ok(launch) if self.loading => self.launch = Some(launch),
                    Ok(launch) => {
                        // Settei may propose someone added (or removed)
                        // since Yukimi read the accounts.
                        let choices = self.choices();
                        if launch.choose.iter().any(|(s, _)| choices.iter().any(|c| c.people && &c.setting == s)) {
                            let people = self.model.paths.people();
                            Arc::make_mut(&mut self.model).setup.facts.offer_people(&people);
                        }
                        self.propose(launch, cx)
                    }
                    Err(e) => self.note(e, cx),
                }
                cx.activate(self.window);
            }
        }
        self.stalled("update", started);
    }

    fn view(&self, window: WindowKey) -> Element<Msg> {
        let started = Instant::now();
        let view = crate::ui::view(self, window);
        self.stalled("view", started);
        view
    }

    fn menus(&self) -> MenuBar<Msg> {
        crate::ui::menus(self)
    }

    fn close_requested(&mut self, window: WindowKey, cx: &mut Cx<Msg>) -> bool {
        if window == self.window && self.job.as_ref().is_some_and(Job::running) {
            cx.alert(
                self.window,
                Alert::new(
                    "Yukimi is changing the system",
                    "Wait for it to finish, or ask it to stop first. Check the result before closing Yukimi.",
                )
                .cancel_button("Keep Going")
                .destructive_button("Stop", Msg::StopJob),
            );
            return false;
        }
        if self.details.as_ref().is_some_and(|(s, _)| *s == window) {
            self.details = None;
        }
        if self.user_package.as_ref().is_some_and(|(s, _)| *s == window) {
            self.user_package = None;
        }
        if self.user_profile_history == Some(window) {
            self.user_profile_history = None;
        }
        if self.comparison.as_ref().is_some_and(|c| c.sheet == window) {
            self.comparison = None;
        }
        if self.branch.as_ref().is_some_and(|b| b.sheet == window) {
            self.branch = None;
        }
        if self.job_sheet == Some(window) {
            if self.job.as_ref().is_some_and(Job::running) {
                return false;
            }
            self.job_sheet = None;
            self.job = None;
        }
        true
    }

    fn open(&mut self, paths: Vec<PathBuf>, cx: &mut Cx<Msg>) {
        let _ = (paths, cx);
    }
}

/// What a launch asks for: a page, choices to propose, early updates on or
/// off. Proposing changes nothing: each change still waits for a click
/// and an administrator password.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    pub page: Option<Page>,
    /// `--choose calamares.loginScreen=aizome`: each setting's values in
    /// full, checked against the system's choices once it is read.
    pub choose: Vec<(String, Vec<String>)>,
    /// `--early` (true) or `--nightly` (false).
    pub early: Option<bool>,
}

/// What the command line asks for.
pub fn launch_from_args(args: &[String]) -> Result<Launch, String> {
    let mut launch = Launch::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--page" => match it.next().and_then(|p| Page::from_id(p)) {
                Some(p) => launch.page = Some(p),
                None => {
                    let ids: Vec<&str> = Page::ALL.iter().map(|p| p.id()).collect();
                    return Err(format!("--page takes one of {}", ids.join(", ")));
                }
            },
            "--choose" => {
                let value = it.next().ok_or("--choose takes SETTING=VALUE[,VALUE]")?;
                let (setting, values) = value.split_once('=').ok_or("--choose takes SETTING=VALUE[,VALUE]")?;
                let mut values: Vec<String> =
                    values.split(',').map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned).collect();
                // No value: the empty one, which is no one for who logs in by
                // themselves (other choices refuse it once read).
                if values.is_empty() {
                    values.push(String::new());
                }
                let named = |s: &str| {
                    !s.is_empty()
                        && s.split('.')
                            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
                };
                if !named(setting) || launch.choose.iter().any(|(s, _)| s == setting) {
                    return Err(format!("--choose {value:?} isn't SETTING=VALUE[,VALUE]"));
                }
                launch.choose.push((setting.to_owned(), values));
            }
            "--early" | "--nightly" if launch.early.is_none() => launch.early = Some(a == "--early"),
            "--sample" => {}
            other if other.starts_with('-') => return Err(format!("unknown option {other}")),
            _ => {}
        }
    }
    Ok(launch)
}

/// The page asked for on the command line (`--page updates`), if any.
pub fn page_from_args(args: &[String]) -> Result<Option<Page>, String> {
    launch_from_args(args).map(|l| l.page)
}

/// What an option of a choice is called: "Aizome" for `aizome`.
pub fn option_title(choices: &[Choice], setting: &str, id: &str) -> String {
    choices
        .iter()
        .find(|c| c.setting == setting)
        .and_then(|c| c.options.iter().find(|o| o.id == id))
        .map_or_else(|| id.to_owned(), |o| o.title.clone())
}

/// `a`, `a and b`, `a, b and c`.
pub fn words(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// "generation 24", "generations 24 and 25", "generations 20, 24–27 and 30":
/// three or more in a row as a range.
pub fn generation_words(numbers: &[u32]) -> String {
    let mut sorted = numbers.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for n in sorted {
        match runs.last_mut() {
            Some((_, last)) if n == *last + 1 => *last = n,
            _ => runs.push((n, n)),
        }
    }
    let parts: Vec<String> = runs
        .iter()
        .flat_map(|&(first, last)| match last - first {
            0 => vec![first.to_string()],
            1 => vec![first.to_string(), last.to_string()],
            _ => vec![format!("{first}–{last}")],
        })
        .collect();
    match (parts.as_slice(), runs.as_slice()) {
        ([one], [(first, last)]) if first == last => format!("generation {one}"),
        _ => format!("generations {}", words(&parts)),
    }
}

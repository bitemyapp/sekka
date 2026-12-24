//! Hako, the program: its state, its messages, and what they do.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::KeyEvent;
use aizome_kit::{MsgSender, Point};

use super::browser::{Browser, Load, Loc, Rename};
use super::dnd::{Dest, DragEvent, Target};
use super::fileview::{Layout, Thumbs, ViewKey};
use super::jobs::{self, Answer, Done, Job, JobEvent, Work};
use super::menus::SideRow;
use super::program::thumbs_mut;
use super::settings::Settings;
use crate::fsops::archive::{self, Format};
use crate::fsops::create;
use crate::fsops::names;
use crate::fsops::sys;
use crate::fsops::transfer::Mode;
use crate::fsops::transfer::OrdinaryPaths;
use crate::fsops::trash::{self, Trash};
use crate::fsops::undo::{History, Record, Step};
use crate::model::bookmarks;
use crate::model::entry::{self, Entry, Sort, SortKey, Version};
use crate::model::mime::MimeDb;
use crate::model::places::{self, Place};
use crate::model::templates;
use crate::model::thumbnailer::Programs;
use crate::model::thumbs::{self, Maker, ThumbSize, Thumbnails};
use crate::model::uri;

/// What Hako is started with: where things are, and which of the
/// system's services it talks to (tests talk to none).
#[derive(Clone, Debug)]
pub struct Options {
    pub home: PathBuf,
    pub trash: Trash,
    pub thumbnails: Option<Thumbnails>,
    /// What draws the thumbnails Hako can't.
    pub programs: Programs,
    /// The compositor (Desks), UDisks (volumes), the app index (Open
    /// With), recent files.
    pub services: bool,
    /// Watch folders on screen for changes.
    pub watch: bool,
    /// Where settings are kept (none: not kept).
    pub settings: Option<PathBuf>,
    /// GTK's bookmarks, the folders the person added to the sidebar (none:
    /// no such folders, and no adding them).
    pub bookmarks: Option<PathBuf>,
    /// The present, for pictures that mustn't change with the day (none:
    /// the clock's).
    pub now: Option<i64>,
}

impl Options {
    pub fn from_env() -> Options {
        Options {
            home: crate::home_dir(),
            trash: Trash::from_env(),
            thumbnails: Some(Thumbnails::from_env()),
            programs: Programs::from_env(),
            services: true,
            watch: true,
            settings: Some(crate::xdg_dir("XDG_CONFIG_HOME", ".config").join("aizome/hako.toml")),
            bookmarks: Some(crate::xdg_dir("XDG_CONFIG_HOME", ".config").join("gtk-3.0/bookmarks")),
            now: None,
        }
    }

    /// Everything under `root`, nothing of the system's.
    pub fn sandbox(root: &Path) -> Options {
        Options {
            home: root.join("home"),
            trash: Trash {
                home: root.join("data/Trash"),
                home_dir: Some(root.join("home")),
                uid: sys::uid(),
                topdirs: Some(Vec::new()),
            },
            thumbnails: Some(Thumbnails { root: root.join("cache/thumbnails") }),
            programs: Programs::none(),
            services: false,
            watch: false,
            settings: None,
            bookmarks: None,
            now: None,
        }
    }
}

/// What a launch asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// A window at a folder (or at a file's folder, with the file
    /// selected).
    Open(PathBuf),
    /// A window showing `FILE` selected in its folder.
    Reveal(PathBuf),
}

/// Requests from a command line: `PATH…`, `--select FILE`. Unix names
/// needn't be UTF-8, so neither need the arguments.
pub fn parse_args(args: &[OsString], cwd: &Path) -> Vec<Request> {
    let mut out = Vec::new();
    let mut it = args.iter();
    let abs = |s: &OsStr| {
        let p = s.to_str().and_then(uri::path_of).unwrap_or_else(|| PathBuf::from(s));
        names::normalize(&if p.is_absolute() { p } else { cwd.join(p) })
    };
    while let Some(a) = it.next() {
        let bytes = a.as_bytes();
        if a == "--select" || a == "-s" {
            if let Some(f) = it.next() {
                out.push(Request::Reveal(abs(f)));
            }
        } else if let Some(f) = bytes.strip_prefix(b"--select=") {
            out.push(Request::Reveal(abs(OsStr::from_bytes(f))));
        } else if !bytes.starts_with(b"-") {
            out.push(Request::Open(abs(a)));
        }
    }
    out
}

/// A sheet over a window, and what it's for.
#[derive(Clone, Debug)]
pub enum Sheet {
    Info { window: WindowKey, entry: Box<Entry> },
    QuickLook { window: WindowKey, entry: Box<Entry> },
    Ask { job: u64, all: bool },
    Confirm { window: WindowKey, what: Confirm },
    Message { title: String, body: String },
    Unlock { window: WindowKey, block: String, name: String, pass: String, error: String, busy: bool },
}

/// Something asked before it's done.
#[derive(Clone, Debug)]
pub enum Confirm {
    Erase(Vec<trash::Entry>),
    Delete(OrdinaryPaths),
    EmptyTrash,
}

/// Files cut or copied.
#[derive(Clone, Debug, PartialEq)]
pub struct FileClip {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
    /// The clipboard's text as Hako set it (to know it's still ours).
    pub text: String,
}

/// A preview's contents.
#[derive(Clone, Debug, Default)]
pub struct Preview {
    pub image: Option<Image>,
    pub text: Option<String>,
    pub mime: Option<String>,
    /// Made for Quick Look (the picture itself, more of the text), not
    /// just the preview column.
    pub full: bool,
    /// Quick Look's larger picture of a video, music file or PDF has been
    /// tried.
    pub drawn: bool,
    /// The version of the file it was read for.
    pub version: Version,
}

/// Something big that messages share, which says nothing of itself in
/// debug output.
pub struct Shared<T>(pub Arc<T>);

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Shared(self.0.clone())
    }
}

impl<T> std::fmt::Debug for Shared<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Shared")
    }
}

#[derive(Clone, Debug)]
pub enum Msg {
    /// Nothing: a test's way to let background work arrive.
    Nop,
    // Windows.
    NewWindow,
    CloseWindow(WindowKey),
    /// A later launch's requests, and its activation token.
    Requests(Vec<Request>, Option<String>),
    // Going places.
    Go(WindowKey, Loc),
    GoPath(WindowKey, PathBuf),
    Back(WindowKey),
    Forward(WindowKey),
    Up(WindowKey),
    OpenSelection(WindowKey),
    Loaded(WindowKey, u64, Arc<Result<Vec<Entry>, String>>),
    DirChanged(PathBuf),
    Reload(PathBuf, u64),
    // Columns and views.
    Select(WindowKey, usize, Vec<usize>),
    Activate(WindowKey, usize, usize),
    ViewKey(WindowKey, usize, ViewKey),
    ContextMenu(WindowKey, usize, Option<usize>, Point),
    Drag(WindowKey, usize, DragEvent),
    /// A drag has waited over a folder: open it (if it still waits there).
    Spring(WindowKey, Target, u64),
    DropUrls(WindowKey, Dest, Vec<String>),
    /// A drag began on the picture in the window's preview: the file it
    /// previews goes out of the window.
    DragPreview(WindowKey),
    SetLayout(WindowKey, Layout),
    SortBy(SortKey),
    SortAscending(bool),
    FoldersFirst(bool),
    ToggleHidden,
    ColumnWidth(f64),
    /// The icons of the view shown, this many steps bigger (negative:
    /// smaller).
    IconStep(WindowKey, i32),
    DefaultIconSize(WindowKey),
    SidebarWidth(f64),
    // The location bar.
    /// Type a location: starting from the folder shown, with the caret at
    /// its end, or from this path, selected whole.
    EditPath(WindowKey, Option<PathBuf>),
    FocusSearch(WindowKey),
    PathText(WindowKey, String),
    PathSubmit(WindowKey),
    PathCancel(WindowKey),
    /// A press elsewhere closed the field: the keyboard stays where the
    /// press put it.
    PathDismiss(WindowKey),
    // Renaming.
    StartRename(WindowKey),
    RenameText(WindowKey, String),
    RenameCommit(WindowKey),
    RenameCancel(WindowKey),
    // Search.
    Search(WindowKey, String),
    SearchSelect(WindowKey, Vec<usize>),
    SearchActivate(WindowKey, usize),
    SearchMenu(WindowKey, Option<usize>, Point),
    SearchDone(WindowKey, u64, Arc<Vec<Entry>>),
    SearchIndex(PathBuf, Shared<aizome_search::files::FileIndex>),
    EndSearch(WindowKey),
    // Files.
    NewFolder(WindowKey),
    /// A new file in the folder shown: empty, or a copy of this template.
    NewDocument(WindowKey, Option<PathBuf>),
    /// The file made for it in this folder, or why there is none.
    DocumentMade(WindowKey, PathBuf, Result<PathBuf, String>),
    /// The templates as just read.
    Templates(Arc<templates::Listed>),
    Duplicate(WindowKey),
    Trash(WindowKey),
    PutBack(WindowKey),
    AskErase(WindowKey),
    /// Delete the selection for good, where it isn't the Trash's listing.
    AskDelete(WindowKey),
    /// What to ask, or why not, now the selection has been looked at.
    DeleteChecked(WindowKey, Box<Sheet>),
    AskEmptyTrash(WindowKey),
    Confirmed(WindowKey),
    Compress(WindowKey, Format),
    Extract(WindowKey),
    Copy(WindowKey),
    Cut(WindowKey),
    Paste(WindowKey, bool),
    /// Paste into this folder, not the one shown.
    PasteInto(WindowKey, PathBuf),
    CopyPath(WindowKey),
    /// This path's text, whatever is selected.
    CopyPathOf(PathBuf),
    SelectAll(WindowKey),
    Undo,
    Redo,
    OpenWith(WindowKey, PathBuf, String),
    ShowInFolder(WindowKey, PathBuf),
    /// The default terminal, started in this folder.
    OpenTerminal(WindowKey, PathBuf),
    /// A window of its own, showing this.
    OpenInNewWindow(Loc),
    /// The menu of a sidebar row.
    PlaceMenu(WindowKey, SideRow, Point),
    /// Mount a volume and show it in a window of its own.
    MountInNewWindow(String),
    /// Add a folder to the sidebar's places.
    AddPlace(WindowKey, PathBuf),
    RemovePlace(WindowKey, PathBuf),
    /// The bookmarks as just read.
    Bookmarks(Arc<bookmarks::Listed>),
    /// They couldn't be changed, and why.
    BookmarksNotSaved(WindowKey, String),
    GetInfo(WindowKey),
    QuickLook(WindowKey),
    CloseSheet(WindowKey),
    // Background results.
    Thumb(PathBuf, Version, Option<Image>),
    /// A file has been left alone long enough for its thumbnail.
    ThumbSettled(PathBuf, String, Version),
    /// And for Quick Look's picture of it.
    QuickLookSettled(PathBuf, Version),
    QuickLookDrawn(PathBuf, Version, Option<Image>),
    Preview(PathBuf, Arc<Preview>),
    FolderSize(PathBuf, u64, u64),
    Apps(Arc<aizome_sys::apps::AppIndex>),
    /// The terminal was started, or why not, with the applications as
    /// read for it.
    TerminalStarted(WindowKey, Option<Arc<aizome_sys::apps::AppIndex>>, Result<(), String>),
    Desks(Vec<aizome_ipc::DeskInfo>),
    DisksChanged,
    Mount(String),
    UnlockPass(WindowKey, String),
    UnlockSubmit(WindowKey),
    Eject(String),
    // Jobs.
    Job(u64, JobEvent),
    Answer(u64, Answer),
    AskAll(u64, bool),
    PauseJob(u64),
    CancelJob(u64),
    ShowOperations,
    /// A job has run a while: if it still runs, show the operations.
    JobSlow(u64),
    // The keyboard.
    Key(WindowKey, KeyEvent),
}

/// The program.
pub struct Hako {
    pub opts: Options,
    pub settings: Settings,
    pub windows: BTreeMap<WindowKey, Browser>,
    pub sheets: HashMap<WindowKey, Sheet>,
    pub jobs: Vec<Job>,
    pub(crate) next_job: u64,
    pub ops_window: Option<WindowKey>,
    pub history: History,
    pub clip: Option<FileClip>,
    pub places: Vec<Place>,
    /// The folders the person added, listed under `places`.
    pub own_places: Vec<Place>,
    /// Which read of the bookmarks `own_places` is from, and the folder
    /// watched for the next.
    pub(crate) bookmarks_order: u64,
    pub(crate) bookmarks_watch: Option<PathBuf>,
    /// The files "New Document" offers to copy, which read of their folder
    /// they're from, and the folder watched for the next.
    pub templates: Vec<PathBuf>,
    pub(crate) templates_order: u64,
    pub(crate) templates_watch: Option<PathBuf>,
    pub system_disk: Option<Place>,
    pub desk: Option<aizome_ipc::DeskInfo>,
    pub disks: Option<aizome_sys::disks::Disks>,
    pub volumes: Vec<aizome_sys::disks::Volume>,
    pub mounting: HashSet<String>,
    pub(crate) mount_tasks: Vec<(String, WindowKey, aizome_sys::Task<String>)>,
    pub(crate) unlock_tasks: Vec<(WindowKey, String, aizome_sys::Task<String>)>,
    /// Volumes being ejected: the drive to eject once the unmount is done.
    pub(crate) eject_tasks: Vec<(String, Option<String>, aizome_sys::Task<()>)>,
    pub apps: Option<Arc<aizome_sys::apps::AppIndex>>,
    pub thumbs: Rc<Thumbs>,
    pub(crate) thumb_wanted: VecDeque<(PathBuf, String)>,
    /// The version of each file whose thumbnail was asked for, and the
    /// files whose thumbnails are being made now.
    pub(crate) thumb_asked: HashMap<PathBuf, Version>,
    pub(crate) thumb_running: HashSet<PathBuf>,
    /// Files changed too lately for a program to be run on them.
    pub(crate) thumb_settling: HashMap<PathBuf, Version>,
    pub(crate) quick_look_settling: HashSet<(PathBuf, Version)>,
    pub(crate) quick_look_drawing: HashSet<PathBuf>,
    pub previews: HashMap<PathBuf, Arc<Preview>>,
    /// The version of each file a preview was last asked of, and those
    /// being read now (the path, and whether for Quick Look).
    pub(crate) preview_asked: HashMap<PathBuf, Version>,
    pub(crate) preview_loading: HashSet<(PathBuf, bool)>,
    pub sizes: HashMap<PathBuf, (u64, u64)>,
    pub(crate) watcher: Option<crate::model::watch::Watcher>,
    pub(crate) reloads: HashMap<PathBuf, u64>,
    pub(crate) sender: Option<MsgSender<Msg>>,
    pub(crate) generation: u64,
    pub(crate) pending: Vec<Request>,
    pub instance: Option<std::os::unix::net::UnixListener>,
    pub(crate) search_index: HashMap<PathBuf, (Instant, Arc<aizome_search::files::FileIndex>)>,
    /// Faded rows' paths (cut), shared with the views.
    pub(crate) cut_paths: HashSet<PathBuf>,
    /// A folder or file just made, to rename once its listing shows it.
    pub(crate) rename_when_loaded: Option<(WindowKey, PathBuf)>,
    /// How many items the Trash holds, as last counted.
    pub trash_count: usize,
    /// The window that last had the keyboard: menu commands are for it.
    pub focus_window: Option<WindowKey>,
    /// What a sandbox would have opened in other apps.
    pub opened: Vec<PathBuf>,
    /// Hako's own drag gone out to the desktop, and its files, to know
    /// them if they're dropped back on one of its windows before it ends.
    pub outbound: Option<(DragId, Vec<PathBuf>)>,
    /// Free space by folder, as last asked (views ask often).
    pub(crate) space: std::cell::RefCell<HashMap<PathBuf, (Instant, Option<u64>)>>,
}

/// The sidebar's width at first.
pub const SIDEBAR: f64 = 200.0;

impl Hako {
    pub fn new(opts: Options) -> Hako {
        let settings = opts.settings.as_deref().map(Settings::load).unwrap_or_default();
        let places = places::standard_places(&opts.home);
        Hako {
            settings,
            windows: BTreeMap::new(),
            sheets: HashMap::new(),
            jobs: Vec::new(),
            next_job: 1,
            ops_window: None,
            history: History::default(),
            clip: None,
            places,
            own_places: Vec::new(),
            bookmarks_order: 0,
            bookmarks_watch: None,
            templates: Vec::new(),
            templates_order: 0,
            templates_watch: None,
            system_disk: None,
            desk: None,
            disks: None,
            volumes: Vec::new(),
            mounting: HashSet::new(),
            mount_tasks: Vec::new(),
            unlock_tasks: Vec::new(),
            eject_tasks: Vec::new(),
            apps: None,
            thumbs: Rc::new(Thumbs::default()),
            thumb_wanted: VecDeque::new(),
            thumb_asked: HashMap::new(),
            thumb_running: HashSet::new(),
            thumb_settling: HashMap::new(),
            quick_look_settling: HashSet::new(),
            quick_look_drawing: HashSet::new(),
            previews: HashMap::new(),
            preview_asked: HashMap::new(),
            preview_loading: HashSet::new(),
            sizes: HashMap::new(),
            watcher: None,
            reloads: HashMap::new(),
            sender: None,
            generation: 1,
            pending: Vec::new(),
            instance: None,
            search_index: HashMap::new(),
            cut_paths: HashSet::new(),
            rename_when_loaded: None,
            trash_count: 0,
            focus_window: None,
            opened: Vec::new(),
            outbound: None,
            space: Default::default(),
            opts,
        }
    }

    /// Open these on launch.
    pub fn with_requests(mut self, r: Vec<Request>) -> Hako {
        self.pending = r;
        self
    }

    pub(crate) fn next_gen(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    pub fn browser(&self, w: WindowKey) -> Option<&Browser> {
        self.windows.get(&w)
    }

    /// The browser window a key means: a sheet's window, or (for
    /// [`WindowKey::NONE`], what menu commands carry) the window with the
    /// keyboard.
    pub(crate) fn owner(&self, key: WindowKey) -> WindowKey {
        if key == WindowKey::NONE {
            return self
                .focus_window
                .filter(|w| self.windows.contains_key(w))
                .or_else(|| self.windows.keys().next_back().copied())
                .unwrap_or(WindowKey::NONE);
        }
        match self.sheets.get(&key) {
            Some(
                Sheet::Info { window, .. }
                | Sheet::QuickLook { window, .. }
                | Sheet::Confirm { window, .. }
                | Sheet::Unlock { window, .. },
            ) => *window,
            _ => key,
        }
    }

    /// Show `sheet` over window `w`, its default button with the keyboard
    /// (so Return and Escape answer it, not what's behind).
    pub(crate) fn open_sheet(&mut self, cx: &mut Cx<Msg>, w: WindowKey, sheet: Sheet) -> WindowKey {
        let s = cx.show_sheet(w);
        self.sheets.insert(s, sheet);
        cx.focus("sheet-default");
        s
    }

    // Windows.

    pub(crate) fn open_window(
        &mut self,
        cx: &mut Cx<Msg>,
        loc: Loc,
        select: impl IntoIterator<Item = OsString>,
    ) -> WindowKey {
        let (w, h) = self.settings.window;
        let key = cx.open_window(WindowSpec::new("Files").size(w, h).min_size(520.0, 320.0));
        self.windows.insert(key, Browser::new(self.settings.layout));
        self.go(cx, key, loc, select, false);
        key
    }

    /// A window for each folder asked for. Files shown in the same folder
    /// share its window, all selected, as a file manager's ShowItems asks.
    /// The last window opened takes the launcher's token.
    pub(crate) fn handle_requests(&mut self, cx: &mut Cx<Msg>, requests: Vec<Request>, token: Option<&str>) {
        let mut windows: Vec<(Loc, Vec<OsString>)> = Vec::new();
        for r in &requests {
            let (loc, select) = match r {
                Request::Open(p) if p.is_dir() => (self.loc_for(p), None),
                Request::Open(p) | Request::Reveal(p) => match (p.parent(), p.file_name()) {
                    (Some(dir), Some(name)) => (self.loc_for(dir), Some(name.to_os_string())),
                    _ => (Loc::Folder(p.clone()), None),
                },
            };
            let shared = windows.iter_mut().find(|(l, names)| select.is_some() && !names.is_empty() && *l == loc);
            match shared {
                Some((_, names)) => names.extend(select.filter(|n| !names.contains(n))),
                None => windows.push((loc, select.into_iter().collect())),
            }
        }
        let last = windows.len().saturating_sub(1);
        for (i, (loc, select)) in windows.into_iter().enumerate() {
            let w = self.open_window(cx, loc, select);
            match token {
                Some(token) if i == last => cx.activate_with_token(w, token),
                _ => cx.activate(w),
            }
        }
    }

    /// How window `w` shows its items now: search results are a list.
    pub(crate) fn shown_layout(&self, w: WindowKey) -> Option<Layout> {
        self.windows.get(&w).map(|b| if b.search.is_some() { Layout::List } else { b.layout })
    }

    /// A folder as a place: the Trash's files folder is the Trash.
    pub(crate) fn loc_for(&self, dir: &Path) -> Loc {
        if self.opts.trash.cans().iter().any(|c| c.files() == dir) {
            Loc::Trash
        } else {
            Loc::Folder(dir.to_path_buf())
        }
    }

    /// Where the columns start for `loc`: the deepest of the places, the
    /// home folder and the volumes that holds it, else `/`.
    pub(crate) fn root_for(&self, loc: &Loc) -> Loc {
        let Loc::Folder(p) = loc else { return loc.clone() };
        let mut roots: Vec<PathBuf> = self.places.iter().chain(&self.own_places).map(|pl| pl.path.clone()).collect();
        roots.extend(self.volumes.iter().filter_map(|v| v.mount_point.as_ref().map(PathBuf::from)));
        if let Some(d) = self.desk.as_ref().and_then(|d| d.folder.as_ref()) {
            roots.push(PathBuf::from(d));
        }
        roots.push(PathBuf::from("/"));
        roots
            .into_iter()
            .filter(|r| p.starts_with(r))
            .max_by_key(|r| r.as_os_str().len())
            .map(Loc::Folder)
            .unwrap_or(Loc::Folder(PathBuf::from("/")))
    }

    /// Show `loc` in window `w`.
    pub(crate) fn go(
        &mut self,
        cx: &mut Cx<Msg>,
        w: WindowKey,
        loc: Loc,
        select: impl IntoIterator<Item = OsString>,
        history: bool,
    ) {
        let root = self.root_for(&loc);
        let g = self.next_gen();
        let Some(b) = self.windows.get_mut(&w) else { return };
        if history {
            b.push_history();
        }
        b.go(root, &loc, select, g);
        self.start_loads(cx, w);
        self.after_change(cx, w);
        cx.focus(&format!("col-{}", self.windows.get(&w).map_or(0, |b| b.focus)));
    }

    /// Read the columns that want reading.
    pub(crate) fn start_loads(&mut self, cx: &mut Cx<Msg>, w: WindowKey) {
        let sort = self.settings.sort;
        let trash = self.opts.trash.clone();
        let services = self.opts.services;
        let mut gens = Vec::new();
        if let Some(b) = self.windows.get(&w) {
            for (i, c) in b.columns.iter().enumerate() {
                if c.load == Load::Wanted {
                    gens.push((i, c.loc.clone()));
                }
            }
        }
        for (i, loc) in gens {
            let g = self.next_gen();
            if let Some(c) = self.windows.get_mut(&w).and_then(|b| b.columns.get_mut(i)) {
                c.load = Load::Loading(g);
            }
            let trash = trash.clone();
            cx.spawn(move || Msg::Loaded(w, g, Arc::new(read_loc(&loc, sort, &trash, services))));
        }
    }

    /// After the columns changed: the title, what's watched, thumbnails
    /// and previews wanted.
    pub(crate) fn after_change(&mut self, cx: &mut Cx<Msg>, w: WindowKey) {
        self.update_title(cx, w);
        self.update_watch();
        self.want_preview(cx, w);
    }

    pub(crate) fn update_title(&self, cx: &mut Cx<Msg>, w: WindowKey) {
        let Some(b) = self.windows.get(&w) else { return };
        let title = if let Some(s) = &b.search {
            format!("Search: {}", s.query)
        } else {
            match b.location() {
                Some(Loc::Folder(p)) if *p == self.opts.home => "Home".to_owned(),
                Some(Loc::Folder(p)) => {
                    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
                }
                Some(Loc::Trash) => "Trash".into(),
                Some(Loc::Recent) => "Recent".into(),
                None => "Files".into(),
            }
        };
        cx.set_title(w, title);
    }

    pub(crate) fn update_watch(&mut self) {
        let Some(watcher) = &self.watcher else { return };
        let mut dirs: Vec<PathBuf> = self.windows.values().flat_map(Browser::folders).collect();
        // The home Trash always, for the sidebar's Empty Trash.
        dirs.push(self.opts.trash.home_can().files());
        for b in self.windows.values() {
            if b.columns.iter().any(|c| c.loc == Loc::Trash) {
                dirs.extend(self.opts.trash.cans().iter().map(|c| c.files()));
            }
        }
        dirs.extend(self.bookmarks_watch.clone());
        dirs.extend(self.templates_watch.clone());
        dirs.sort();
        dirs.dedup();
        watcher.set(&dirs);
    }

    pub(crate) fn loaded(&mut self, cx: &mut Cx<Msg>, w: WindowKey, g: u64, result: Arc<Result<Vec<Entry>, String>>) {
        let hidden = self.settings.hidden;
        let fresh = self.next_gen();
        let Some(b) = self.windows.get_mut(&w) else { return };
        let Some(i) = b.columns.iter().position(|c| c.load == Load::Loading(g)) else { return };
        let c = &mut b.columns[i];
        match &*result {
            Ok(entries) => {
                let pending = c.pending.is_some();
                c.set_entries(Arc::new(entries.clone()), hidden);
                c.load = Load::Ready;
                if pending && let Some(&row) = c.selected.first() {
                    c.scroll = Some((row, fresh));
                }
            }
            Err(e) => {
                c.load = Load::Failed(e.clone());
                c.all = Arc::new(Vec::new());
                c.rows = Rc::new(Vec::new());
                c.selected = Rc::new(Vec::new());
            }
        }
        // Keep valid descendants on refresh, and close those whose
        // selected parent moved out of this listing (including Put Back).
        // A failed read does not prove that a known child disappeared:
        // an explicit path may pass through an unlistable directory.
        if result.is_ok() && b.refresh_after(i, fresh) {
            self.start_loads(cx, w);
        }
        // A rename asked for (a new folder) starts once it's there.
        let rows = self.windows.get(&w).and_then(|b| b.columns.get(i)).map(|c| c.rows.clone()).unwrap_or_default();
        self.drop_changed(cx, &rows);
        let entries: Vec<(PathBuf, String, Version)> = rows
            .iter()
            .filter(|e| thumbs::can_thumbnail(&e.mime))
            .map(|e| (e.path.clone(), e.mime.to_string(), e.version()))
            .collect();
        self.want_thumbs(cx, entries);
        // After going somewhere, the column with the selection takes the
        // keyboard once it's read.
        if let Some(b) = self.windows.get_mut(&w)
            && b.focus_pending
            && b.focus == i
        {
            b.focus_pending = false;
            cx.focus(&format!("col-{i}"));
        }
        self.after_change(cx, w);
    }

    pub(crate) fn reload_dir(&mut self, cx: &mut Cx<Msg>, dir: &Path) {
        let windows: Vec<WindowKey> = self.windows.keys().copied().collect();
        let in_trash = self.opts.trash.cans().iter().any(|c| c.files() == dir);
        if in_trash {
            self.trash_changed();
        }
        for w in windows {
            let mut any = false;
            if let Some(b) = self.windows.get_mut(&w) {
                for c in &mut b.columns {
                    let hit = match &c.loc {
                        Loc::Folder(p) => p == dir,
                        Loc::Trash => in_trash,
                        Loc::Recent => false,
                    };
                    if hit && matches!(c.load, Load::Ready | Load::Failed(_)) {
                        c.load = Load::Wanted;
                        any = true;
                    }
                }
            }
            if any {
                self.start_loads(cx, w);
            }
        }
    }

    /// Select `names` in the folder `dir` shows (in every window that
    /// has the focus there), once it's read again.
    pub(crate) fn select_after(&mut self, dir: &Path, names: Vec<OsString>) {
        for b in self.windows.values_mut() {
            let focus = b.focus;
            if let Some(c) = b.columns.get_mut(focus)
                && c.loc.folder() == Some(dir)
            {
                c.pending = Some(names.clone());
            }
        }
    }

    // Thumbnails and previews.

    pub(crate) fn want_thumbs(&mut self, cx: &mut Cx<Msg>, entries: Vec<(PathBuf, String, Version)>) {
        if self.opts.thumbnails.is_none() {
            return;
        }
        for (p, m, version) in entries.into_iter().take(2000) {
            match self.thumb_asked.insert(p.clone(), version) {
                Some(old) if old == version => continue,
                // Changed: the picture of what it was goes.
                Some(_) => {
                    if self.thumbs.images.contains_key(&p) {
                        let t = thumbs_mut(&mut self.thumbs);
                        t.images.remove(&p);
                        t.generation += 1;
                    }
                    if self.thumb_wanted.iter().any(|(queued, _)| *queued == p) {
                        continue;
                    }
                }
                None => {}
            }
            self.thumb_wanted.push_back((p, m));
        }
        self.run_thumbs(cx);
    }

    pub(crate) fn run_thumbs(&mut self, cx: &mut Cx<Msg>) {
        let Some(cache) = self.opts.thumbnails.clone() else { return };
        while self.thumb_running.len() < 2 {
            // One run a file at a time: one that changed while its picture
            // was being made waits for that to end.
            let Some(next) = self.thumb_wanted.iter().position(|(p, _)| !self.thumb_running.contains(p)) else { break };
            let Some((p, m)) = self.thumb_wanted.remove(next) else { break };
            let Some(&version) = self.thumb_asked.get(&p) else { continue };
            // A program reading a file still being written would fail, or
            // show only part of it.
            if thumbs::maker(&m).is_some_and(|maker| maker != Maker::Image)
                && let Some(wait) = settle_wait(version.0)
            {
                self.thumb_settling.insert(p.clone(), version);
                cx.after(wait, Msg::ThumbSettled(p, m, version));
                continue;
            }
            self.thumb_running.insert(p.clone());
            let (cache, programs) = (cache.clone(), self.opts.programs.clone());
            cx.spawn(move || {
                let made = thumbs::make(&cache, &programs, &p, &m).ok();
                let img = made.and_then(|t| Image::open(t).ok()).map(|i| i.with_scale(0.5));
                Msg::Thumb(p, version, img)
            });
        }
    }

    /// A file waited for is queued, unless it changed meanwhile: then it's
    /// waiting again, under the version it has now.
    pub(crate) fn thumb_settled(&mut self, cx: &mut Cx<Msg>, path: PathBuf, mime: String, version: Version) {
        if self.thumb_settling.get(&path) != Some(&version) {
            return;
        }
        self.thumb_settling.remove(&path);
        if self.thumb_asked.get(&path) == Some(&version) && !self.thumb_wanted.iter().any(|(p, _)| *p == path) {
            self.thumb_wanted.push_back((path, mime));
        }
        self.run_thumbs_again(cx);
    }

    /// Draw the larger picture for each Quick Look showing a video, music
    /// file or PDF that lacks one. Only what's shown is started, and two at
    /// most, so going quickly through many files doesn't pile up programs.
    pub(crate) fn draw_quick_looks(&mut self, cx: &mut Cx<Msg>) {
        let Some(cache) = self.opts.thumbnails.clone() else { return };
        for sheet in self.sheets.values() {
            let Sheet::QuickLook { entry, .. } = sheet else { continue };
            if self.quick_look_drawing.len() >= 2 {
                return;
            }
            let version = entry.version();
            let Some(mime) = self
                .previews
                .get(&entry.path)
                .filter(|p| p.full && !p.drawn && p.version == version)
                .and_then(|p| p.mime.clone())
                .filter(|m| thumbs::maker(m).is_some_and(|maker| maker != Maker::Image))
            else {
                continue;
            };
            let path = entry.path.clone();
            if self.quick_look_drawing.contains(&path) {
                continue;
            }
            if let Some(wait) = settle_wait(version.0) {
                if self.quick_look_settling.insert((path.clone(), version)) {
                    cx.after(wait, Msg::QuickLookSettled(path, version));
                }
                continue;
            }
            self.quick_look_drawing.insert(path.clone());
            let (cache, programs) = (cache.clone(), self.opts.programs.clone());
            cx.spawn(move || {
                let img = thumbs::draw_uncached(&cache, &programs, &path, &mime, 1024).ok();
                Msg::QuickLookDrawn(path, version, img)
            });
        }
    }

    pub(crate) fn quick_look_drawn(&mut self, cx: &mut Cx<Msg>, path: PathBuf, version: Version, img: Option<Image>) {
        self.quick_look_drawing.remove(&path);
        if let Some(old) = self.previews.get(&path).filter(|p| p.full && p.version == version) {
            let mut new = Preview::clone(old);
            new.drawn = true;
            new.image = img.or(new.image);
            self.previews.insert(path, Arc::new(new));
        }
        self.draw_quick_looks(cx);
    }

    /// What a listing just read shows changed since it was previewed: the
    /// old preview goes, and Quick Look reads the file again.
    fn drop_changed(&mut self, cx: &mut Cx<Msg>, rows: &[Entry]) {
        let mut reread = Vec::new();
        for e in rows.iter().filter(|e| !e.is_folder()) {
            if self.previews.get(&e.path).is_some_and(|p| p.version != e.version()) {
                self.previews.remove(&e.path);
            }
            for sheet in self.sheets.values_mut() {
                if let Sheet::QuickLook { entry, .. } = sheet
                    && entry.path == e.path
                    && entry.version() != e.version()
                {
                    **entry = e.clone();
                    reread.push(e.clone());
                }
            }
        }
        for e in reread {
            self.load_full_preview(cx, &e);
        }
    }

    /// The entry the preview column (or Quick Look) shows for window `w`.
    pub fn preview_entry(&self, w: WindowKey) -> Option<Entry> {
        let b = self.windows.get(&w)?;
        if b.search.is_some() {
            return None;
        }
        let c = b.columns.last()?;
        let e = c.single()?;
        (!e.is_folder()).then(|| e.clone())
    }

    pub(crate) fn want_preview(&mut self, cx: &mut Cx<Msg>, w: WindowKey) {
        let Some(e) = self.preview_entry(w) else { return };
        self.load_preview(cx, &e, false);
    }

    pub(crate) fn load_preview(&mut self, cx: &mut Cx<Msg>, e: &Entry, full: bool) {
        let version = e.version();
        self.preview_asked.insert(e.path.clone(), version);
        match self.previews.get(&e.path) {
            Some(p) if p.version != version => {
                self.previews.remove(&e.path);
            }
            Some(p) if !full => {
                // Its thumbnail may have been dropped unmade since.
                if let Some(mime) = p.mime.clone() {
                    self.want_preview_thumb(cx, e.path.clone(), mime, version);
                }
                return;
            }
            // What was drawn for Quick Look is kept.
            Some(p) if p.full && p.drawn => return,
            _ => {}
        }
        if self.previews.len() > 32 {
            self.previews.clear();
            self.preview_asked.retain(|p, _| *p == e.path);
        }
        // One read of a file at a time: what it brings back is checked
        // against what was asked for since.
        if !self.preview_loading.insert((e.path.clone(), full)) {
            return;
        }
        let (path, size, cache) = (e.path.clone(), e.size, self.opts.thumbnails.clone());
        let programs = self.opts.programs.clone();
        let mime = e.mime.to_string();
        cx.spawn(move || {
            let db = MimeDb::get();
            let mime = if mime == crate::model::mime::UNKNOWN { db.for_file(&path, true).to_string() } else { mime };
            let mut p = Preview { mime: Some(mime.clone()), full, version, ..Default::default() };
            if let Some(maker) = thumbs::maker(&mime)
                && maker != Maker::Image
            {
                // Drawn by a program, from the queue or for Quick Look; here
                // only what's already kept.
                p.image = cache.filter(|_| full).and_then(|c| {
                    use std::os::unix::fs::MetadataExt;
                    let (_, meta) = thumbs::open_regular(&path).ok()?;
                    let kept = c.lookup(&path, meta.mtime(), meta.len(), ThumbSize::Large)?;
                    Image::open(kept).ok().map(|i| i.with_scale(0.5))
                });
            } else if thumbs::can_thumbnail(&mime) {
                p.image = if full && size < 12 << 20 {
                    thumbs::open_regular(&path)
                        .and_then(|(f, _)| thumbs::read_at_most(f, 12 << 20))
                        .ok()
                        .and_then(Image::decode)
                } else {
                    cache
                        .as_ref()
                        .and_then(|c| thumbs::make(c, &programs, &path, &mime).ok())
                        .and_then(|t| Image::open(t).ok())
                        .map(|i| i.with_scale(0.5))
                };
            } else if db.is_text(&mime) || mime == crate::model::mime::EMPTY {
                p.text = read_head(&path, if full { 64 << 10 } else { 4 << 10 });
            }
            Msg::Preview(path, Arc::new(p))
        });
    }

    /// A preview has been read. One of a version of the file since
    /// replaced is dropped, and the file read again where it still shows.
    pub(crate) fn preview_read(&mut self, cx: &mut Cx<Msg>, path: PathBuf, preview: Arc<Preview>) {
        let full = preview.full;
        self.preview_loading.remove(&(path.clone(), full));
        if self.preview_asked.get(&path).is_some_and(|v| *v != preview.version) {
            let shown = if full {
                self.sheets.values().find_map(|s| match s {
                    Sheet::QuickLook { entry, .. } if entry.path == path => Some((**entry).clone()),
                    _ => None,
                })
            } else {
                self.windows.keys().find_map(|&w| self.preview_entry(w).filter(|e| e.path == path))
            };
            if let Some(e) = shown {
                self.load_preview(cx, &e, full);
            }
            return;
        }
        if !full && let Some(mime) = preview.mime.clone() {
            self.want_preview_thumb(cx, path.clone(), mime, preview.version);
        }
        // A preview for the column doesn't replace one for Quick Look.
        if !self.previews.get(&path).is_some_and(|old| old.full && !full) {
            self.previews.insert(path, preview);
        }
        self.draw_quick_looks(cx);
    }

    /// The preview column shows the queue's thumbnail of what a program
    /// draws, rather than running it a second time.
    fn want_preview_thumb(&mut self, cx: &mut Cx<Msg>, path: PathBuf, mime: String, version: Version) {
        if thumbs::maker(&mime).is_some_and(|maker| maker != Maker::Image) {
            self.want_thumbs(cx, vec![(path, mime, version)]);
        }
    }

    // Jobs.

    pub(crate) fn start_job(&mut self, cx: &mut Cx<Msg>, w: WindowKey, work: Work) {
        let id = self.next_job;
        self.next_job += 1;
        let title = work.title();
        let tx = cx.stream();
        let (control, answers) = jobs::start(id, work, self.opts.trash.clone(), tx, Msg::Job);
        self.jobs.push(Job {
            id,
            title,
            window: w,
            control,
            progress: Default::default(),
            question: None,
            sheet: None,
            answers,
            started: Instant::now(),
            cut: None,
        });
        cx.after(Duration::from_millis(600), Msg::JobSlow(id));
    }

    pub(crate) fn on_job(&mut self, cx: &mut Cx<Msg>, id: u64, ev: JobEvent) {
        match ev {
            JobEvent::Accepted => {
                let cut = self.jobs.iter_mut().find(|j| j.id == id).and_then(|j| j.cut.take());
                // Something cut or copied since stays.
                if cut.is_some_and(|text| cx.clipboard_text().unwrap_or_default() == text) {
                    self.clip = None;
                    self.cut_paths.clear();
                }
            }
            JobEvent::Progress(p) => {
                if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) {
                    j.progress = p;
                }
            }
            JobEvent::Ask(q) => {
                let window = self.jobs.iter().find(|j| j.id == id).map(|j| j.window);
                let parent = window
                    .filter(|w| self.windows.contains_key(w))
                    .or(self.ops_window)
                    .or_else(|| self.windows.keys().next().copied());
                if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) {
                    j.question = Some(q);
                }
                if let Some(p) = parent {
                    let s = self.open_sheet(cx, p, Sheet::Ask { job: id, all: false });
                    if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) {
                        j.sheet = Some(s);
                    }
                }
            }
            JobEvent::Done(done) => {
                let Some(pos) = self.jobs.iter().position(|j| j.id == id) else { return };
                let job = self.jobs.remove(pos);
                if let Some(s) = job.sheet {
                    self.sheets.remove(&s);
                    cx.close_window(s);
                }
                self.finished(cx, job.window, &job.title, &done);
                if self.jobs.is_empty()
                    && let Some(ops) = self.ops_window.take()
                {
                    cx.close_window(ops);
                }
            }
        }
    }

    pub(crate) fn finished(&mut self, cx: &mut Cx<Msg>, w: WindowKey, title: &str, done: &Done) {
        if let Some(step) = &done.step {
            match done.inverted {
                None => self.history.push(step.clone()),
                Some(false) => self.history.undone(step.clone()),
                Some(true) => self.history.redone(step.clone()),
            }
        }
        // Select what came where the person is.
        let mut by_dir: HashMap<PathBuf, Vec<OsString>> = HashMap::new();
        for (_, to) in &done.report.done {
            if let (Some(d), Some(n)) = (to.parent(), to.file_name()) {
                by_dir.entry(d.to_path_buf()).or_default().push(n.to_os_string());
            }
        }
        for (d, ns) in by_dir {
            self.select_after(&d, ns);
        }
        for d in &done.changed {
            self.reload_dir(cx, d);
        }
        self.trash_changed();
        let r = &done.report;
        let mut problems: Vec<(PathBuf, String)> = r.failed.clone();
        problems.extend(r.problems.iter().cloned());
        if !problems.is_empty() && self.windows.contains_key(&w) {
            let n = problems.len();
            let shown: Vec<String> = problems
                .iter()
                .take(6)
                .map(|(p, why)| {
                    format!(
                        "“{}”: {why}",
                        p.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| p.display().to_string())
                    )
                })
                .collect();
            let more = if n > 6 { format!("\n…and {} more.", n - 6) } else { String::new() };
            let head =
                if n == 1 { "An item couldn't be done.".to_owned() } else { format!("{n} items couldn't be done.") };
            self.open_sheet(
                cx,
                w,
                Sheet::Message { title: format!("{title}: {head}"), body: shown.join("\n") + &more },
            );
        }
    }

    /// The Trash's contents may have changed: count them again (for the
    /// sidebar and Empty Trash, which views mustn't read the disk for).
    pub(crate) fn trash_changed(&mut self) {
        self.trash_count = self.opts.trash.list().len();
    }

    /// The present (or the test's).
    pub fn now(&self) -> i64 {
        self.opts.now.unwrap_or_else(crate::model::format::now)
    }

    /// Whether thumbnails are still being made or waited for.
    pub fn thumbs_pending(&self) -> bool {
        !self.thumb_running.is_empty() || !self.thumb_wanted.is_empty() || !self.thumb_settling.is_empty()
    }

    pub fn trash_is_empty(&self) -> bool {
        self.trash_count == 0
    }

    /// The space free where `dir` is, asked of the system at most every
    /// ten seconds.
    pub fn free_space(&self, dir: &Path) -> Option<u64> {
        if !self.opts.services {
            return None;
        }
        let mut cache = self.space.borrow_mut();
        if let Some((at, v)) = cache.get(dir)
            && at.elapsed() < Duration::from_secs(10)
        {
            return *v;
        }
        let v = sys::space(dir).map(|(free, _)| free);
        cache.insert(dir.to_path_buf(), (Instant::now(), v));
        v
    }

    // The selection, and the column it's in.

    pub(crate) fn focused_folder(&self, w: WindowKey) -> Option<PathBuf> {
        let b = self.windows.get(&w)?;
        if b.search.is_some() {
            return None;
        }
        b.target_folder().map(Path::to_path_buf)
    }

    pub(crate) fn in_trash(&self, w: WindowKey) -> bool {
        self.windows.get(&w).is_some_and(|b| b.search.is_none() && b.focused().is_some_and(|c| c.loc == Loc::Trash))
    }

    /// The Trash's entries for the selection, where it's in the Trash.
    pub(crate) fn trash_selection(&self, w: WindowKey) -> Vec<trash::Entry> {
        let Some(b) = self.windows.get(&w) else { return Vec::new() };
        let list = self.opts.trash.list();
        b.selection().iter().filter_map(|p| list.iter().find(|e| &e.file == p).cloned()).collect()
    }

    // Opening.

    pub(crate) fn open_entry(&mut self, cx: &mut Cx<Msg>, w: WindowKey, e: &Entry) {
        if e.is_folder() {
            if e.trashed.is_some() || self.in_trash(w) {
                // Folders in the Trash open as folders, read-only in spirit.
                self.go(cx, w, Loc::Folder(e.path.clone()), None, true);
            } else {
                self.go(cx, w, Loc::Folder(e.path.clone()), None, true);
            }
            return;
        }
        if archive::is_archive(&e.display) && !e.display.to_ascii_lowercase().ends_with(".iso") {
            // Archives open into themselves, as Finder's do.
            if let Some(dest) = e.path.parent() {
                let work = Work::Extract { archive: e.path.clone(), dest: dest.to_path_buf() };
                self.start_job(cx, w, work);
            }
            return;
        }
        self.launch_default(cx, &e.path, &e.mime);
    }

    pub(crate) fn launch_default(&mut self, cx: &mut Cx<Msg>, path: &Path, mime: &str) {
        if !self.opts.services {
            // A sandbox (tests) starts nothing: it notes what it would open.
            self.opened.push(path.to_path_buf());
            return;
        }
        let mime = if mime == crate::model::mime::UNKNOWN {
            MimeDb::get().for_file(path, true).to_string()
        } else {
            mime.to_owned()
        };
        if let Some(apps) = &self.apps
            && let Some(id) = apps.default_for(&mime)
            && let Some(app) = apps.get(&id)
        {
            launch_app(app.clone(), path);
            return;
        }
        cx.open_url(&uri::file_uri(path));
    }

    pub(crate) fn open_selection(&mut self, cx: &mut Cx<Msg>, w: WindowKey) {
        let Some(b) = self.windows.get(&w) else { return };
        let es = b.selected_entries();
        match es.as_slice() {
            [one] => {
                let one = one.clone();
                self.open_entry(cx, w, &one);
            }
            many => {
                for e in many.iter().filter(|e| !e.is_folder()).cloned().collect::<Vec<_>>() {
                    self.launch_default(cx, &e.path, &e.mime);
                }
            }
        }
    }

    // The clipboard.

    pub(crate) fn copy(&mut self, cx: &mut Cx<Msg>, w: WindowKey, cut: bool) {
        let Some(b) = self.windows.get(&w) else { return };
        let paths = b.selection();
        if paths.is_empty() || (cut && self.in_trash(w)) {
            return;
        }
        let text = uri::plain_paths(&paths);
        cx.set_clipboard_text(&text);
        super::clipboard::offer_files(&paths, cut, &text);
        self.cut_paths = if cut { paths.iter().cloned().collect() } else { HashSet::new() };
        self.clip = Some(FileClip { paths, cut, text });
    }

    pub(crate) fn paste(&mut self, cx: &mut Cx<Msg>, w: WindowKey, dest: PathBuf, force_move: bool) {
        let text = cx.clipboard_text().unwrap_or_default();
        let (paths, cut) = match &self.clip {
            Some(c) if c.text == text => (c.paths.clone(), c.cut),
            _ => {
                // Another program's: files as a file manager puts them (a
                // cut moves), else paths or file URIs as text, a line each.
                let (cut, ps) =
                    super::clipboard::foreign_files().unwrap_or_else(|| (false, uri::parse_uri_list(&text)));
                let ps: Vec<PathBuf> = ps.into_iter().filter(|p| std::fs::symlink_metadata(p).is_ok()).collect();
                if ps.is_empty() {
                    return;
                }
                (ps, cut)
            }
        };
        let mode = if cut || force_move { Mode::Move } else { Mode::Copy };
        // The cut is kept until the job accepts the folder; meanwhile it
        // isn't pasted a second time.
        if cut && self.jobs.iter().any(|j| j.cut.as_ref() == Some(&text)) {
            return;
        }
        self.start_job(cx, w, Work::Paste { sources: paths, dest, mode });
        if cut && let Some(j) = self.jobs.last_mut() {
            j.cut = Some(text);
        }
    }

    // Renaming.

    pub(crate) fn start_rename(&mut self, cx: &mut Cx<Msg>, w: WindowKey) {
        let in_trash = self.in_trash(w);
        let Some(b) = self.windows.get_mut(&w) else { return };
        if b.search.is_some() || in_trash {
            return;
        }
        let col = b.focus;
        let Some(c) = b.columns.get(col) else { return };
        let (Some(e), [row]) = (c.single(), c.selected.as_slice()) else { return };
        b.rename = Some(Rename { column: col, row: *row, path: e.path.clone(), text: e.display.clone(), error: None });
        cx.focus("rename");
    }

    pub(crate) fn commit_rename(&mut self, cx: &mut Cx<Msg>, w: WindowKey) {
        let Some(b) = self.windows.get_mut(&w) else { return };
        let Some(r) = b.rename.clone() else { return };
        let text = r.text.trim().to_owned();
        let old = r.path.file_name().map(names::display).unwrap_or_default();
        if text == old {
            b.rename = None;
            cx.focus(&format!("col-{}", r.column));
            return;
        }
        if let Some(why) = names::check_name(&text) {
            b.rename.as_mut().unwrap().error = Some(why.into());
            return;
        }
        let Some(dir) = r.path.parent() else { return };
        let to = dir.join(&text);
        match sys::rename_noreplace(&r.path, &to) {
            Ok(()) => {
                b.rename = None;
                self.history.push(Step {
                    record: Record::Rename { from: r.path.clone(), to: to.clone() },
                    label: "Rename".into(),
                });
                let dir = dir.to_path_buf();
                self.select_after(&dir, vec![OsString::from(&text)]);
                self.reload_dir(cx, &dir);
                cx.focus(&format!("col-{}", r.column));
            }
            Err(e) => {
                let why = if e.kind() == std::io::ErrorKind::AlreadyExists {
                    format!("“{text}” is taken. Choose another name.")
                } else {
                    format!("It can't be renamed: {}.", crate::fsops::describe(&e))
                };
                b.rename.as_mut().unwrap().error = Some(why);
            }
        }
    }

    pub(crate) fn new_folder(&mut self, cx: &mut Cx<Msg>, w: WindowKey) {
        let Some(dir) = self.focused_folder(w) else { return };
        let name = names::free_name(&dir, std::ffi::OsStr::new("untitled folder"), true);
        let path = dir.join(&name);
        match std::fs::create_dir(&path) {
            Ok(()) => self.made(cx, w, &dir, path, "New Folder"),
            Err(e) => {
                self.open_sheet(
                    cx,
                    w,
                    Sheet::Message { title: "The folder couldn't be made.".into(), body: crate::fsops::describe(&e) },
                );
            }
        }
    }

    /// Off the interface thread: a template can be large.
    pub(crate) fn new_document(&mut self, cx: &mut Cx<Msg>, w: WindowKey, template: Option<PathBuf>) {
        let Some(dir) = self.focused_folder(w) else { return };
        cx.spawn(move || {
            let name = template.as_deref().and_then(Path::file_name).unwrap_or(OsStr::new("Untitled"));
            let made = create::new_file(&dir, name, template.as_deref()).map_err(|e| crate::fsops::describe(&e));
            Msg::DocumentMade(w, dir, made)
        });
    }

    /// `path` was just made in `dir` for window `w`: it can be undone, and,
    /// if the window still shows the folder, it's selected to be named.
    pub(crate) fn made(&mut self, cx: &mut Cx<Msg>, w: WindowKey, dir: &Path, path: PathBuf, label: &str) {
        self.history.push(Step { record: Record::Made { paths: vec![path.clone()] }, label: label.into() });
        if self.focused_folder(w).as_deref() == Some(dir)
            && let Some(b) = self.windows.get_mut(&w)
            && let Some(name) = path.file_name()
        {
            let focus = b.focus;
            b.columns.truncate(focus + 1);
            if let Some(c) = b.columns.get_mut(focus) {
                c.pending = Some(vec![name.to_os_string()]);
            }
            self.rename_when_loaded = Some((w, path));
        }
        self.reload_dir(cx, dir);
    }
}

/// How long until a file modified at `modified` has been left alone for
/// long enough to run a program on it. A time ahead of the clock counts as
/// old.
fn settle_wait(modified: Option<i64>) -> Option<Duration> {
    const STILL: i64 = 3;
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs() as i64;
    let age = now.checked_sub(modified?)?;
    (0..STILL).contains(&age).then(|| Duration::from_secs((STILL - age) as u64))
}

/// The first `limit` bytes of a file as text (up to a whole character).
fn read_head(path: &Path, limit: usize) -> Option<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; limit];
    let n = f.read(&mut buf).ok()?;
    buf.truncate(n);
    let s = match String::from_utf8(buf) {
        Ok(s) => s,
        Err(e) => {
            let valid = e.utf8_error().valid_up_to();
            let mut b = e.into_bytes();
            b.truncate(valid);
            String::from_utf8(b).ok()?
        }
    };
    Some(s.replace('\t', "    "))
}

/// Read what a column lists.
pub fn read_loc(loc: &Loc, sort: Sort, trash: &Trash, services: bool) -> Result<Vec<Entry>, String> {
    let mut entries = match loc {
        Loc::Folder(d) => entry::read_folder(d).map_err(|e| crate::fsops::describe(&e))?,
        Loc::Trash => trash
            .list()
            .into_iter()
            .filter_map(|t| {
                let mut e = Entry::read(&t.file).ok()?;
                e.display = t.display_name();
                if let Some(orig) = &t.original
                    && !e.is_folder()
                {
                    let name = orig.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    if let Some(m) = MimeDb::get().by_name(&name) {
                        e.kind_name = MimeDb::get().kind_name(&m);
                        e.mime = m;
                    }
                }
                e.hidden = false;
                e.trashed = Some(entry::Trashed { original: t.original.clone(), deleted: t.deleted.clone() });
                Some(e)
            })
            .collect(),
        Loc::Recent => {
            if !services {
                Vec::new()
            } else {
                aizome_search::recent::load(aizome_search::recent::default_path())
                    .into_iter()
                    .take(200)
                    .filter_map(|r| Entry::read(&r.path).ok())
                    .collect()
            }
        }
    };
    if *loc != Loc::Recent {
        entry::sort_entries(&mut entries, sort);
    }
    Ok(entries)
}

/// Launch `app` on `path` (in the background).
pub(crate) fn launch_app(app: aizome_sys::apps::App, path: &Path) {
    let options =
        aizome_sys::apps::LaunchOptions { targets: vec![path.to_string_lossy().into_owned()], ..Default::default() };
    std::thread::spawn(move || {
        if let Err(e) = aizome_sys::apps::launch(&app, &options) {
            log::warn!("{}: {e}", app.id);
        }
    });
}

/// Start the default terminal in `dir`, as a process of its own.
pub(crate) fn start_terminal(apps: &aizome_sys::apps::AppIndex, dir: PathBuf, systemd: bool) -> Result<(), String> {
    // Not `terminal_command`: that ends ready for a program to run, and
    // Hotaru refuses it with none.
    let argv = apps.terminal_exec().ok_or("No terminal is installed.")?;
    let id = apps.role_default(aizome_sys::apps::DefaultRole::Terminal);
    let id = id.as_deref().map(|id| id.strip_suffix(".desktop").unwrap_or(id));
    let options =
        aizome_sys::apps::LaunchOptions { working_dir: Some(dir), use_systemd: systemd, ..Default::default() };
    let observer = aizome_sys::apps::LaunchObserver::new(|_| {});
    aizome_sys::apps::launch_command_observed(&argv, id, &options, &observer).map_err(|e| e.to_string())?;
    Ok(())
}

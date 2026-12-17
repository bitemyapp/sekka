//! What's on the disk to play and watch: games in the games folders (each
//! known by its system's folder name or its file's extension), the cores
//! that play them, and films and shows in the video folders.
//!
//! Folders are read on a worker thread, through the files index Aizome's
//! apps share ([`aizome_index`]): a second look reads only folders that
//! changed, and what was found shows before it does. The result is one
//! [`Library`].

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use aizome_index::{Index, Kind, Refresh};

/// A games system Chanoma plays.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct System {
    pub id: &'static str,
    pub name: &'static str,
    /// What a tile says.
    pub short: &'static str,
    /// Folder names that mean it, lower case, letters and digits only.
    pub folders: &'static [&'static str],
    pub extensions: &'static [&'static str],
    /// libretro cores that play it, best first, by file stem
    /// (`snes9x` for `snes9x_libretro.so`).
    pub cores: &'static [&'static str],
    /// The tile's colour (0xRRGGBB).
    pub color: u32,
    /// Players it takes at most.
    pub players: usize,
    /// Core settings Chanoma prefers over the core's defaults.
    pub prefer: &'static [(&'static str, &'static str)],
}

impl System {
    /// Whether a file with extension `ext` (lower case) in a folder named
    /// for this system is one of its games: its own extensions, and zips,
    /// as cartridge sets come (a disc isn't played zipped). A zip elsewhere
    /// could be anything's, and isn't opened to see.
    pub fn takes(&self, ext: &str) -> bool {
        self.extensions.contains(&ext) || (ext == "zip" && !self.is_disc())
    }

    /// Whether its games are discs (cue sheets, CHDs).
    pub fn is_disc(&self) -> bool {
        self.extensions.iter().any(|e| DISC_PARTS.contains(e))
    }
}

pub const SYSTEMS: &[System] = &[
    System {
        id: "nes",
        name: "Nintendo Entertainment System",
        short: "NES",
        folders: &["nes", "famicom", "fc", "nintendo"],
        extensions: &["nes", "fds", "unf", "unif"],
        cores: &["mesen", "nestopia", "fceumm", "quicknes"],
        color: 0xb8312f,
        players: 2,
        prefer: &[],
    },
    System {
        id: "snes",
        name: "Super Nintendo",
        short: "Super NES",
        folders: &["snes", "sfc", "superfamicom", "supernintendo", "supernes"],
        extensions: &["sfc", "smc", "fig", "swc", "bs"],
        cores: &["snes9x", "bsnes", "bsnes_mercury_balanced", "snes9x2010"],
        color: 0x5b4ea8,
        players: 2,
        prefer: &[],
    },
    System {
        id: "n64",
        name: "Nintendo 64",
        short: "Nintendo 64",
        folders: &["n64", "nintendo64"],
        extensions: &["z64", "n64", "v64"],
        cores: &["mupen64plus_next"],
        color: 0x339348,
        players: 4,
        // GLideN64 uses the frontend's OpenGL context; ParaLLEl-RDP
        // needs Vulkan, which Chanoma doesn't provide.
        prefer: &[("mupen64plus-rdp-plugin", "gliden64"), ("mupen64plus-rsp-plugin", "hle")],
    },
    System {
        id: "gb",
        name: "Game Boy",
        short: "Game Boy",
        folders: &["gb", "gameboy"],
        extensions: &["gb", "dmg"],
        cores: &["gambatte", "sameboy", "mgba"],
        color: 0x7c8a3a,
        players: 1,
        // The green screen it had.
        prefer: &[("gambatte_gb_colorization", "internal"), ("gambatte_gb_internal_palette", "GB - DMG")],
    },
    System {
        id: "gbc",
        name: "Game Boy Color",
        short: "Game Boy Color",
        folders: &["gbc", "gameboycolor", "gameboycolour"],
        extensions: &["gbc"],
        cores: &["gambatte", "sameboy", "mgba"],
        color: 0x9b3b8c,
        players: 1,
        prefer: &[],
    },
    System {
        id: "gba",
        name: "Game Boy Advance",
        short: "Game Boy Advance",
        folders: &["gba", "gameboyadvance"],
        extensions: &["gba"],
        cores: &["mgba", "vbam", "vba_next", "gpsp"],
        color: 0x3b4fa0,
        players: 1,
        prefer: &[],
    },
    System {
        id: "genesis",
        name: "Sega Genesis",
        short: "Genesis",
        folders: &["genesis", "megadrive", "md", "segagenesis"],
        extensions: &["md", "gen", "smd", "68k"],
        cores: &["genesis_plus_gx", "picodrive"],
        color: 0x1d1d1d,
        players: 2,
        prefer: &[],
    },
    System {
        id: "sms",
        name: "Sega Master System",
        short: "Master System",
        folders: &["sms", "mastersystem", "segamastersystem"],
        extensions: &["sms"],
        cores: &["genesis_plus_gx", "picodrive", "smsplus"],
        color: 0xc0392b,
        players: 2,
        prefer: &[],
    },
    System {
        id: "gg",
        name: "Sega Game Gear",
        short: "Game Gear",
        folders: &["gg", "gamegear"],
        extensions: &["gg"],
        cores: &["genesis_plus_gx", "picodrive"],
        color: 0x2c3e50,
        players: 1,
        prefer: &[],
    },
    System {
        id: "pce",
        name: "PC Engine",
        short: "PC Engine",
        folders: &["pce", "pcengine", "tg16", "turbografx", "turbografx16"],
        extensions: &["pce"],
        cores: &["mednafen_pce_fast", "mednafen_pce", "mednafen_supergrafx"],
        color: 0xd35400,
        players: 2,
        prefer: &[],
    },
    System {
        id: "psx",
        name: "PlayStation",
        short: "PlayStation",
        folders: &["psx", "ps1", "playstation", "psone", "sonyplaystation"],
        extensions: &["chd", "cue", "pbp", "m3u"],
        // PCSX-ReARMed first: it plays without a BIOS image of the console's.
        cores: &["pcsx_rearmed", "swanstation", "mednafen_psx"],
        color: 0x5f6b7a,
        players: 2,
        prefer: &[("swanstation_GPU_Renderer", "Software")],
    },
    System {
        id: "saturn",
        name: "Sega Saturn",
        short: "Saturn",
        folders: &["saturn", "segasaturn", "saturnjp"],
        extensions: &["cue", "chd", "ccd", "m3u"],
        // Beetle Saturn where the console's BIOS is there (it plays with
        // nothing else), else Yabause, which stands in for it.
        cores: &["mednafen_saturn", "yabause"],
        color: 0x34405a,
        players: 2,
        prefer: &[],
    },
    System {
        id: "dreamcast",
        name: "Sega Dreamcast",
        short: "Dreamcast",
        folders: &["dreamcast", "dc", "segadreamcast"],
        extensions: &["gdi", "cdi", "chd", "cue", "m3u"],
        // Through OpenGL ([`crate::retro::gl`]).
        cores: &["flycast"],
        color: 0xd6601e,
        players: 4,
        // Twice the console's 640 by 480, for a television. Translucent
        // polygons sorted a pixel at a time, as the console does: only that
        // renderer has the console's second accumulation buffer, which
        // bump-mapped games draw through (the Doom 64 port's guns are flat
        // boxes without it). It asks for OpenGL 4.3; where that can't be
        // made, the core goes back to OpenGL 3 and sorting per triangle.
        //
        // One vblank a run. Chanoma runs the core at the console's rate
        // by the clock, but Flycast's run otherwise lasts until the game
        // next draws: two vblanks for a game drawing at 30 frames a
        // second, more on a loading screen, so those played twice as fast
        // or more. Its vblank pacing ends each run at the next vblank,
        // drawn or not, and needs its rendering on the caller's thread.
        prefer: &[
            ("reicast_internal_resolution", "1280x960"),
            ("reicast_alpha_sorting", "per-pixel (accurate)"),
            ("reicast_threaded_rendering", "disabled"),
            ("reicast_vblank_pacing", "enabled"),
        ],
    },
    System {
        id: "ps2",
        name: "PlayStation 2",
        short: "PlayStation 2",
        folders: &["ps2", "playstation2", "sonyplaystation2"],
        extensions: &["iso", "chd", "cso", "cue", "m3u"],
        // PCSX2 where the console's BIOS is there (it plays with nothing
        // else), else Play!, which stands in for it; both through OpenGL.
        cores: &["pcsx2", "play"],
        color: 0x23408e,
        players: 2,
        prefer: &[("pcsx2_renderer", "OpenGL")],
    },
    System {
        id: "atari2600",
        name: "Atari 2600",
        short: "Atari 2600",
        folders: &["atari2600", "a2600", "atari"],
        extensions: &["a26"],
        cores: &["stella", "stella2014"],
        color: 0x8e5b2e,
        players: 2,
        prefer: &[],
    },
    System {
        id: "lynx",
        name: "Atari Lynx",
        short: "Lynx",
        folders: &["lynx", "atarilynx"],
        extensions: &["lnx"],
        cores: &["handy", "mednafen_lynx"],
        color: 0x6d6d6d,
        players: 1,
        prefer: &[],
    },
    System {
        id: "ngp",
        name: "Neo Geo Pocket",
        short: "Neo Geo Pocket",
        folders: &["ngp", "ngpc", "neogeopocket", "neogeopocketcolor"],
        extensions: &["ngp", "ngc"],
        cores: &["mednafen_ngp"],
        color: 0x2471a3,
        players: 1,
        prefer: &[],
    },
    System {
        id: "wswan",
        name: "WonderSwan",
        short: "WonderSwan",
        folders: &["wswan", "wonderswan", "wonderswancolor", "wsc"],
        extensions: &["ws", "wsc"],
        cores: &["mednafen_wswan"],
        color: 0x16a085,
        players: 1,
        prefer: &[],
    },
];

pub fn system(id: &str) -> Option<&'static System> {
    SYSTEMS.iter().find(|s| s.id == id)
}

/// A folder name as `System::folders` writes them.
fn folder_key(name: &str) -> String {
    name.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect()
}

/// The system a folder's name says (`snes`, `Super Nintendo`).
pub fn system_named(name: &str) -> Option<&'static System> {
    let key = folder_key(name);
    SYSTEMS.iter().find(|s| s.folders.contains(&key.as_str()))
}

/// Says which system's a disc is ([`crate::disc`]), for one that several
/// systems' come as (a cue sheet, a CHD); none when it can't be told.
pub type Discs<'a> = &'a mut dyn FnMut(&Path) -> Option<&'static str>;

/// Disc images only one system's games come as: a GDI or a CDI is a
/// Dreamcast's, a PBP a PlayStation's. Others (an ISO, a CHD, a cue
/// sheet) may be another system's, or no game's.
const OWN_DISCS: &[&str] = &["gdi", "cdi", "pbp"];

/// The system a file is for: its nearest folder that names one, else its
/// extension when only one system uses it, else (a disc any of several
/// systems' could be) what `discs` says is on it.
pub fn system_of(path: &Path, root: &Path, discs: Discs) -> Option<&'static System> {
    system_for(path, folder_system(path, root, root), discs)
}

fn system_for(path: &Path, named: Option<&'static System>, discs: Discs) -> Option<&'static System> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    if let Some(s) = named {
        // A system's folder holds its games; other files there aren't.
        return s.takes(&ext).then_some(s);
    }
    let mut by_ext = SYSTEMS.iter().filter(|s| s.extensions.contains(&ext.as_str()));
    let first = by_ext.next()?;
    if by_ext.next().is_none() && (!first.is_disc() || OWN_DISCS.contains(&ext.as_str())) {
        return Some(first);
    }
    let id = discs(path)?;
    SYSTEMS.iter().find(|s| s.id == id && s.extensions.contains(&ext.as_str()))
}

/// The system named by the nearest folder. If the whole drive was selected,
/// its original mount name can itself be a system ("SNES", now "SNES1").
fn folder_system(path: &Path, root: &Path, saved_root: &Path) -> Option<&'static System> {
    path.ancestors()
        .skip(1)
        .take_while(|d| d.starts_with(root))
        .map(|d| if d == root { saved_root } else { d })
        .find_map(|d| d.file_name().and_then(|n| system_named(&n.to_string_lossy())))
}

/// The system a file is for where games are looked for rather than chosen
/// (every drive searched, a folder's games counted in the picker): as
/// [`system_of`], except that outside a system's folder an extension other
/// files go by too ([`crate::disc::shared`]: Markdown's `.md`) isn't
/// enough, and `discs` says whether it's a cartridge. A folder of notes
/// isn't a Mega Drive collection. A folder someone chose keeps every file
/// its extension names ([`system_of`]).
fn system_found(path: &Path, root: &Path, discs: Discs) -> Option<&'static System> {
    let system = system_of(path, root, discs)?;
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    let told =
        !crate::disc::shared(&ext) || folder_system(path, root, root).is_some() || discs(path) == Some(system.id);
    told.then_some(system)
}

/// Whether `path` may be a game: one [`system_found`] would find, or a
/// disc of one. Nothing is read for it but the header of a file whose
/// extension other files go by too.
pub fn is_game_file(path: &Path, root: &Path) -> bool {
    system_found(path, root, &mut |p| {
        let ext = p.extension()?.to_string_lossy().to_ascii_lowercase();
        if crate::disc::shared(&ext) {
            return crate::disc::look(p).system;
        }
        SYSTEMS.iter().find(|s| s.extensions.contains(&ext.as_str())).map(|s| s.id)
    })
    .is_some()
}

/// A game's name from its file's: without the extension, the dump's
/// tags (`(USA)`, `[!]`), or a trailing `, The` moved to the front.
pub fn title_of(path: &Path) -> String {
    clean(&path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
}

/// A name without its tags, as [`title_of`] makes them (folders' names).
pub fn clean(stem: &str) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    for c in stem.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let mut t = out.split_whitespace().collect::<Vec<_>>().join(" ").replace('_', " ");
    // "Legend of Zelda, The - A Link to the Past"
    if let Some(i) = t.find(", The") {
        let after = &t[i + 5..];
        if after.is_empty() || after.starts_with(' ') {
            t = format!("The {}{}", &t[..i], after);
        }
    }
    let t = t.trim().to_owned();
    if t.is_empty() { stem.to_owned() } else { t }
}

/// A game on the disk.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Game {
    /// `<system>/<path in its games folder>`: what rules and saves go by.
    pub key: String,
    pub title: String,
    pub path: PathBuf,
    pub system: &'static System,
    /// Box art found beside it (or that its folder's `gamelist.xml` names).
    pub art: Option<PathBuf>,
    /// What the databases say of it.
    pub info: Option<crate::metadata::Info>,
    /// The name its database knows it by, when it's in one: its box art's
    /// name in libretro-thumbnails.
    pub known_as: Option<String>,
}

impl Game {
    /// The full game key, including its separators, hashed to a bounded filename.
    pub fn file_key(&self) -> String {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(self.key.as_bytes()))
    }

    /// The name previous versions used for saved games. Only read it.
    pub fn legacy_file_key(&self) -> String {
        self.key.chars().map(|c| if c == '/' || c == '\\' { '~' } else { c }).collect()
    }
}

/// A video on the disk.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Video {
    pub title: String,
    /// Its saved identity, used for recent items and playback positions.
    pub path: PathBuf,
    /// The file to open at the drive's current mount point.
    pub source: PathBuf,
}

/// A film, or a show's folder of episodes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Shelf {
    /// Its folder (a show, or a film in a folder of its own) or its file,
    /// as kids' rules keep it.
    pub key: String,
    pub title: String,
    /// One for a film; a show's episodes in order.
    pub videos: Vec<Video>,
    pub poster: Option<PathBuf>,
}

/// Folders of console BIOS images to offer the cores: `$CHANOMA_BIOS`
/// (several, colon-separated), which the module points at OpenBIOS.
pub fn bios_dirs() -> Vec<PathBuf> {
    std::env::var_os("CHANOMA_BIOS").map(|v| std::env::split_paths(&v).collect()).unwrap_or_default()
}

/// Cores found, by stem.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cores {
    pub found: Vec<(String, PathBuf)>,
}

impl Cores {
    /// The folders cores are looked for in: `$CHANOMA_CORES` (several,
    /// colon-separated), then the usual places.
    pub fn search_path() -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> =
            std::env::var_os("CHANOMA_CORES").map(|v| std::env::split_paths(&v).collect()).unwrap_or_default();
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            dirs.push(home.join(".local/share/aizome/chanoma/cores"));
            dirs.push(home.join(".nix-profile/lib/retroarch/cores"));
        }
        for d in [
            "/run/current-system/sw/lib/retroarch/cores",
            "/run/current-system/sw/lib/libretro",
            "/usr/lib/libretro",
            "/usr/lib/x86_64-linux-gnu/libretro",
            "/usr/lib64/libretro",
        ] {
            dirs.push(PathBuf::from(d));
        }
        dirs
    }

    pub fn scan(dirs: &[PathBuf]) -> Cores {
        let mut found = Vec::new();
        for d in dirs {
            let Ok(entries) = std::fs::read_dir(d) else { continue };
            let mut here: Vec<(String, PathBuf)> = entries
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let stem = name.strip_suffix("_libretro.so")?.to_owned();
                    Some((stem, e.path()))
                })
                .collect();
            here.sort();
            for (stem, path) in here {
                if !found.iter().any(|(s, _)| *s == stem) {
                    found.push((stem, path));
                }
            }
        }
        Cores { found }
    }

    /// The best core here for `system`.
    pub fn for_system(&self, system: &System) -> Option<&Path> {
        self.first(system.cores.iter().copied())
    }

    /// The best core here for a game of `system` whose console's BIOS, if
    /// it needs one, `has` says is there ([`crate::retro::bios::NEEDS`]);
    /// else the best of all, which says why it can't start.
    pub fn for_game(&self, system: &System, has: impl Fn(&str) -> bool) -> Option<&Path> {
        self.first(crate::retro::bios::playable(system.cores.iter().copied(), has)).or_else(|| self.for_system(system))
    }

    fn first<'a>(&self, cores: impl IntoIterator<Item = &'a str>) -> Option<&Path> {
        cores.into_iter().find_map(|c| self.found.iter().find(|(s, _)| s == c).map(|(_, p)| p.as_path()))
    }
}

/// Everything found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Library {
    pub games: Vec<Game>,
    pub shelves: Vec<Shelf>,
    pub cores: Cores,
    /// Games found whose system has no core here.
    pub unplayable: usize,
    /// What each folder holds, in the settings' order.
    pub held: Vec<Held>,
}

/// What one of the folders holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub folder: PathBuf,
    /// Whether it's there: a drive's folder isn't while the drive is out.
    pub here: bool,
    pub games: usize,
    pub systems: usize,
    /// Games for systems with no core here.
    pub unplayable: usize,
    /// Of its games, those another folder has by the same name (system and
    /// path): one game to Chanoma, shown once, from the other folder.
    pub shared: usize,
    pub shows: usize,
    pub films: usize,
}

const ART_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp"];
/// After a picture's game's name: none, or as Batocera's scraper names
/// them (the box first).
const ART_SUFFIXES: &[&str] = &["", "-thumb", "-boxart", "-box", "-cover", "-image"];
/// What's in a folder, as the shared index has it ([`aizome_index`]),
/// brought up to date first when `refresh` (only what changed is read
/// again): its files' paths, and its pictures' for box art. A folder
/// that isn't there (its drive is out) has nothing.
pub struct Read {
    pub root: PathBuf,
    /// The canonical root as it was named when the folder was added.
    key_root: PathBuf,
    pub files: Vec<PathBuf>,
    pub pictures: HashSet<PathBuf>,
    /// The pictures' names without their extensions.
    pub picture_names: HashSet<std::ffi::OsString>,
}

impl Read {
    fn saved_path<'a>(&self, path: &'a Path) -> Cow<'a, Path> {
        if self.root != self.key_root
            && let Ok(rel) = path.strip_prefix(&self.root)
        {
            Cow::Owned(self.key_root.join(rel))
        } else {
            Cow::Borrowed(path)
        }
    }
}

/// How much of the index to refresh for a library scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanMode {
    Cached,
    Changed,
    /// An explicit rescan verifies listings even when directory timestamps match.
    Full,
}

impl ScanMode {
    fn from_refresh(refresh: bool) -> Self {
        if refresh { Self::Changed } else { Self::Cached }
    }
}

/// How a look at the folders goes, for the screens that show it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Look {
    /// The folder being read, as the settings have it; none once they're
    /// all read and the games are being recognised.
    pub folder: Option<PathBuf>,
    /// Folders and files read in it so far.
    pub folders: usize,
    pub files: usize,
    /// Its own folders read, of how many: how far through it is. The index
    /// reads them one whole at a time, so this only grows. None where it
    /// has none.
    pub parts: Option<(usize, usize)>,
    /// Its read is over.
    pub over: bool,
}

/// Hears how a look goes.
pub type Progress<'a> = &'a dyn Fn(&Look);

/// `progress` hears how far the look at `root` has got.
pub fn read(index: &mut Index, root: &Path, refresh: bool, progress: Progress) -> Read {
    read_at(index, root, root, ScanMode::from_refresh(refresh), progress)
}

fn read_at(index: &mut Index, given: &Path, source: &Path, mode: ScanMode, progress: Progress) -> Read {
    let root = source.canonicalize().unwrap_or_else(|_| source.to_path_buf());
    let key_root = saved_root(given, source, &root);
    // Its own folders, as the index will read them (not hidden ones).
    let parts = std::fs::read_dir(&root)
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    e.file_type().is_ok_and(|t| t.is_dir()) && !e.file_name().as_encoded_bytes().starts_with(b".")
                })
                .count()
        })
        .unwrap_or(0);
    let seen = std::cell::RefCell::new(HashSet::new());
    let tell = |r: &aizome_index::Report| {
        let over = r.took > std::time::Duration::ZERO;
        let mut seen = seen.borrow_mut();
        if let Some(part) = r.at.strip_prefix(&root).ok().and_then(|p| p.components().next()) {
            seen.insert(part.as_os_str().to_owned());
        }
        // The one being read isn't done yet.
        let done = if over { parts } else { seen.len().saturating_sub(1).min(parts) };
        progress(&Look {
            folder: Some(given.to_path_buf()),
            folders: r.folders,
            files: r.files,
            parts: (parts > 0).then_some((done, parts)),
            over,
        });
    };
    let how = Refresh { progress: Some(&tell), force_list: mode == ScanMode::Full, ..Refresh::default() };
    if mode != ScanMode::Cached
        && let Err(e) = index.refresh(&root, &how)
    {
        log::warn!("chanoma: reading {}: {e}", root.display());
    }
    let mut files: Vec<PathBuf> = Vec::new();
    let mut pictures = HashSet::new();
    let mut picture_names = HashSet::new();
    for e in index.entries(&root).unwrap_or_default() {
        // Hidden files aren't games: a Mac leaves `._Game.sfc` (its
        // resource fork) beside every file it copies to a FAT drive.
        if e.kind != Kind::File || e.path.file_name().is_some_and(|n| n.as_encoded_bytes().starts_with(b".")) {
            continue;
        }
        if e.ext.as_deref().is_some_and(|x| ART_EXTENSIONS.contains(&x)) {
            pictures.insert(e.path.clone());
            picture_names.extend(e.path.file_stem().map(ToOwned::to_owned));
        }
        files.push(e.path);
    }
    files.sort();
    Read { root, key_root, files, pictures, picture_names }
}

/// Older film keys used the canonical path. If the chosen folder is a link,
/// translate its target back through the same change of mount point.
fn saved_root(given: &Path, source: &Path, canonical: &Path) -> PathBuf {
    if given == source {
        return canonical.to_path_buf();
    }
    if source == canonical {
        return given.to_path_buf();
    }
    let (mut saved_mount, mut live_mount) = (given, source);
    while saved_mount.file_name().is_some() && saved_mount.file_name() == live_mount.file_name() {
        saved_mount = saved_mount.parent().unwrap();
        live_mount = live_mount.parent().unwrap();
    }
    match canonical.strip_prefix(live_mount) {
        Ok(target) => saved_mount.join(target),
        Err(_) => canonical.to_path_buf(),
    }
}

/// A picture for `path`'s stem in its own folder or a pictures folder
/// beside it (`media`, `boxart`, `Named_Boxarts`, `images`, `covers`),
/// among the folder's `pictures` (nothing more is read for it).
fn art_for(path: &Path, root: &Path, read: &Read) -> Option<PathBuf> {
    let stem = path.file_stem()?.to_string_lossy().into_owned();
    // Only the names a picture has: most games have none, and every place
    // looked in for every name was most of a big collection's start.
    let suffixes: Vec<&str> = ART_SUFFIXES
        .iter()
        .copied()
        .filter(|s| read.picture_names.contains(std::ffi::OsStr::new(&format!("{stem}{s}"))))
        .collect();
    if suffixes.is_empty() {
        return None;
    }
    let dir = path.parent()?;
    let mut places = vec![dir.to_path_buf()];
    let mut d = Some(dir);
    while let Some(here) = d {
        for sub in ["media", "boxart", "Named_Boxarts", "images", "covers"] {
            places.push(here.join(sub));
        }
        if here == root {
            break;
        }
        d = here.parent();
    }
    for place in places {
        for suffix in &suffixes {
            for ext in ART_EXTENSIONS {
                let p = place.join(format!("{stem}{suffix}.{ext}"));
                if read.pictures.contains(&p) {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Each of `folders` read (refreshed first when `refresh`), with its place
/// in `folders`: the deepest first, so a file in two (a folder added inside
/// another) is the nearer one's alone, and keeps the key it had there.
pub fn read_all(index: &mut Index, folders: &[PathBuf], refresh: bool, progress: Progress) -> Vec<(usize, Read)> {
    let sources = folders.iter().enumerate().map(|(i, f)| (i, f.as_path(), f.as_path()));
    read_folders(index, sources, ScanMode::from_refresh(refresh), progress)
}

fn read_folders<'a>(
    index: &mut Index,
    sources: impl Iterator<Item = (usize, &'a Path, &'a Path)>,
    mode: ScanMode,
    progress: Progress,
) -> Vec<(usize, Read)> {
    let mut order: Vec<_> = sources.collect();
    order.sort_by_cached_key(|(_, _, source)| {
        std::cmp::Reverse(source.canonicalize().as_deref().unwrap_or(source).components().count())
    });
    let mut seen = HashSet::new();
    order
        .into_iter()
        .map(|(i, given, source)| {
            let mut r = read_at(index, given, source, mode, progress);
            r.files.retain(|f| seen.insert(f.clone()));
            (i, r)
        })
        .collect()
}

/// What a disc's sheet may name: its tracks' images, or (a playlist) its
/// discs' sheets.
const DISC_PARTS: &[&str] =
    &["bin", "img", "iso", "chd", "cue", "ccd", "pbp", "ecm", "mdf", "m3u", "gdi", "cdi", "cso"];

/// The games in folders read, each counted in its folder's `held`.
fn games_of(reads: &[(usize, Read)], cores: &Cores, held: &mut [Held], discs: Discs) -> (Vec<Game>, usize) {
    // Each with its folder's place in `held`.
    let mut found: Vec<(usize, Game)> = Vec::new();
    let mut unplayable = 0;
    for (i, read) in reads {
        let Read { root, files, pictures, .. } = read;
        // A disc's tracks are named by its sheet: they aren't games of
        // their own.
        let sheets: Vec<(&PathBuf, Vec<PathBuf>)> = files
            .iter()
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("cue") || e.eq_ignore_ascii_case("m3u")))
            .map(|p| (p, referenced(p)))
            .collect();
        let listed: HashSet<&Path> = sheets.iter().flat_map(|(_, r)| r.iter().map(PathBuf::as_path)).collect();
        // What EmulationStation's lists say the games' pictures are.
        let listed_art: std::collections::HashMap<PathBuf, PathBuf> = files
            .iter()
            .filter(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("gamelist.xml")))
            .flat_map(|p| crate::art::gamelist(p))
            .filter(|(_, picture)| pictures.contains(picture))
            .collect();
        let mut systems = HashSet::new();
        for path in files {
            if listed.contains(path.as_path()) {
                continue;
            }
            let named = folder_system(path, root, &read.key_root);
            let Some(system) = system_for(path, named, discs) else { continue };
            // A sheet known only by its extension is a disc's if it names
            // one: an album's names its music, a playlist its videos.
            if named.is_none()
                && let Some((_, parts)) = sheets.iter().find(|(s, _)| *s == path)
                && !parts.iter().any(|p| {
                    p.extension()
                        .is_some_and(|e| DISC_PARTS.contains(&e.to_string_lossy().to_ascii_lowercase().as_str()))
                })
            {
                continue;
            }
            if cores.for_system(system).is_none() {
                unplayable += 1;
                held[*i].unplayable += 1;
                continue;
            }
            held[*i].games += 1;
            systems.insert(system.id);
            // Decided on purpose (docs/chanoma.md, "Decided on purpose"): a
            // game is its system and its path in its folder, not the
            // folder too and not what is in the file, so the same
            // collection on another drive is the same games, with their
            // saves and what kids may play. Two different files can then
            // go by one name: one shows, counted below, and each keeps its
            // own saves (saves.rs). Do not change the key as a fix: raise
            // it with the owner.
            let rel = path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned();
            found.push((
                *i,
                Game {
                    key: format!("{}/{}", system.id, rel),
                    title: title_of(path),
                    art: listed_art.get(path).cloned().or_else(|| art_for(path, root, read)),
                    info: None,
                    known_as: None,
                    path: path.clone(),
                    system,
                },
            ));
        }
        held[*i].systems = systems.len();
    }
    // Each title lowered once, not at each comparison.
    found.sort_by_cached_key(|(_, g)| (g.title.to_lowercase(), g.key.clone()));
    // The same name in two folders is one game: the first read's shows
    // (the sort keeps their order), and the others are counted in their
    // folders, for the settings to say so.
    let mut games: Vec<Game> = Vec::with_capacity(found.len());
    for (i, game) in found {
        if games.last().is_some_and(|shown| shown.key == game.key) {
            held[i].shared += 1;
        } else {
            games.push(game);
        }
    }
    (games, unplayable)
}

/// What each folder read holds, found by `games_of` and `shelves_of`.
fn held_of<'a>(folders: impl IntoIterator<Item = &'a PathBuf>, reads: &[(usize, Read)]) -> Vec<Held> {
    let mut held: Vec<Held> = folders.into_iter().map(|f| Held { folder: f.clone(), ..Held::default() }).collect();
    for (i, r) in reads {
        held[*i].here = r.root.is_dir();
    }
    held
}

/// The games under `folders`, as the index has them (refreshed first
/// when `refresh`).
pub fn scan_games(index: &mut Index, folders: &[PathBuf], cores: &Cores, refresh: bool) -> (Vec<Game>, usize) {
    let reads = read_all(index, folders, refresh, &|_| {});
    let mut facts = crate::metadata::Facts::new(index, refresh);
    games_of(&reads, cores, &mut held_of(folders, &reads), &mut |p| crate::disc::seen(&mut facts, p, refresh)?.system)
}

/// A folder of games found on a drive (or at home), for a grown-up to add.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundFolder {
    /// The drive's name ("Home" for home).
    pub place: String,
    pub folder: PathBuf,
    pub system: &'static System,
    pub games: usize,
}

/// The folders of games under `places` (named), as the files index has
/// them, brought up to date first when `refresh` (`progress` hears which
/// place and how many folders so far). A system's games are counted at
/// the folder named for it (`roms/psx`, holding a folder a disc); others
/// at their own folder, if it holds a few: a stray `.bin` isn't a
/// collection. Nor is a folder of Markdown a Mega Drive's: outside a
/// system's folder, a file whose extension other files go by too counts
/// by what its header says ([`system_found`]), read on the refreshing
/// look and kept in the index as a disc's is.
pub fn find_games(
    index: &mut Index,
    places: &[(String, PathBuf)],
    refresh: bool,
    progress: &dyn Fn(&str, usize),
) -> Vec<FoundFolder> {
    let mut out: Vec<FoundFolder> = Vec::new();
    for (name, path) in places {
        if refresh {
            let tell = |r: &aizome_index::Report| progress(name, r.folders);
            let how = Refresh { progress: Some(&tell), ..Refresh::default() };
            if let Err(e) = index.refresh(path, &how) {
                log::warn!("chanoma: looking for games in {}: {e}", path.display());
            }
        }
        let Read { root, files, .. } = read(index, path, false, &|_| {});
        let mut facts = crate::metadata::Facts::new(index, refresh);
        let mut discs = |p: &Path| crate::disc::seen(&mut facts, p, refresh)?.system;
        let mut counts: std::collections::BTreeMap<(PathBuf, &'static str), (usize, bool)> = Default::default();
        for f in &files {
            let Some(system) = system_found(f, &root, &mut discs) else { continue };
            // The nearest folder named for the system, else the game's own.
            let named = f.ancestors().skip(1).take_while(|d| d.starts_with(&root)).find(|d| {
                d.file_name().is_some_and(|n| system.folders.contains(&folder_key(&n.to_string_lossy()).as_str()))
            });
            let folder = named.or(f.parent()).unwrap_or(&root).to_path_buf();
            let c = counts.entry((folder, system.id)).or_insert((0, named.is_some()));
            c.0 += 1;
        }
        for ((folder, id), (games, named)) in counts {
            if !named && games < 3 {
                continue;
            }
            let Some(system) = SYSTEMS.iter().find(|s| s.id == id) else { continue };
            out.push(FoundFolder { place: name.clone(), folder, system, games });
        }
    }
    out.sort_by(|a, b| a.place.cmp(&b.place).then(a.system.name.cmp(b.system.name)).then(a.folder.cmp(&b.folder)));
    out
}

/// The files a cue sheet or playlist names, beside it.
pub(crate) fn referenced(sheet: &Path) -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(sheet) else { return Vec::new() };
    let dir = sheet.parent().unwrap_or(Path::new("."));
    let m3u = sheet.extension().is_some_and(|e| e.eq_ignore_ascii_case("m3u"));
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            if m3u {
                (!l.is_empty() && !l.starts_with('#')).then(|| dir.join(l))
            } else {
                let rest = l.strip_prefix("FILE ")?;
                let name = rest
                    .strip_prefix('"')
                    .and_then(|r| r.split('"').next())
                    .unwrap_or_else(|| rest.rsplit_once(' ').map_or(rest, |(n, _)| n));
                Some(dir.join(name))
            }
        })
        .collect()
}

fn poster_in(dir: &Path, pictures: &HashSet<PathBuf>) -> Option<PathBuf> {
    for name in ["poster", "folder", "cover", "show"] {
        for ext in ART_EXTENSIONS {
            let p = dir.join(format!("{name}.{ext}"));
            if pictures.contains(&p) {
                return Some(p);
            }
        }
    }
    None
}

/// Folders that hold films and shows rather than being one: each video
/// straight in one is a film of its own.
const VIDEO_SHELVES: &[&str] = &[
    "movies",
    "movie",
    "films",
    "film",
    "videos",
    "video",
    "tv",
    "tvshows",
    "shows",
    "series",
    "cartoons",
    "anime",
    "kids",
    "documentaries",
    "clips",
    "media",
    "downloads",
    "homevideos",
];

/// A folder within a show, not a show of its own: a season, a disc,
/// extras.
fn within_a_show(name: &str) -> bool {
    let key = folder_key(name);
    if ["specials", "extras", "bonus", "featurettes"].contains(&key.as_str()) {
        return true;
    }
    ["season", "series", "disc", "volume", "vol", "s"]
        .iter()
        .any(|p| key.strip_prefix(p).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
}

/// The shelf a video under `root` is on: the folder it's in, past
/// seasons and discs (a show, or a film in a folder of its own), or
/// itself (a film), when that folder is `root` or holds films
/// (`Movies`).
fn shelf_of(video: &Path, root: &Path) -> PathBuf {
    let mut dir = video.parent();
    while let Some(d) = dir {
        if d == root || !d.starts_with(root) {
            break;
        }
        let name = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if within_a_show(&name) {
            dir = d.parent();
            continue;
        }
        if VIDEO_SHELVES.contains(&folder_key(&name).as_str()) {
            break;
        }
        return d.to_path_buf();
    }
    video.to_path_buf()
}

/// The films and shows in folders read, each counted in its folder's
/// `held`. Videos in a collection of games (`roms/snes/videos`) are its
/// games' clips, and left out.
fn shelves_of(reads: &[(usize, Read)], held: &mut [Held]) -> Vec<Shelf> {
    let mut shelves: Vec<Shelf> = Vec::new();
    for (i, read) in reads {
        let Read { root, files, pictures, .. } = read;
        let videos = files
            .iter()
            .filter(|p| aizome_media::is_video(p) && folder_system(p, root, &read.key_root).is_none())
            .cloned();
        let mut groups: std::collections::BTreeMap<PathBuf, Vec<PathBuf>> = Default::default();
        for v in videos {
            groups.entry(shelf_of(&v, root)).or_default().push(v);
        }
        for (key, mut vids) in groups {
            if vids.len() > 1 {
                held[*i].shows += 1;
            } else {
                held[*i].films += 1;
            }
            vids.sort_by(|a, b| natural(&a.to_string_lossy(), &b.to_string_lossy()));
            // A video by itself at the top is its own key; a folder's aren't.
            let folder = vids[0] != key;
            let title = if folder {
                clean(&key.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
            } else {
                title_of(&key)
            };
            let poster = if folder {
                poster_in(&key, pictures).or_else(|| art_for(&vids[0], root, read))
            } else {
                art_for(&key, root, read)
            };
            let several = vids.len() > 1;
            let videos = vids
                .iter()
                .map(|p| {
                    let t = title_of(p);
                    Video {
                        title: if several { episode_title(&title, &t) } else { t },
                        path: read.saved_path(p).into_owned(),
                        source: p.clone(),
                    }
                })
                .collect();
            shelves.push(Shelf { key: read.saved_path(&key).to_string_lossy().into_owned(), title, videos, poster });
        }
    }
    shelves.sort_by(|a, b| natural(&a.title.to_lowercase(), &b.title.to_lowercase()));
    shelves
}

/// Films and shows under `folders`: a folder of several videos is a show,
/// a lone video (or a folder of one) a film. As the index has them
/// (refreshed first when `refresh`).
pub fn scan_videos(index: &mut Index, folders: &[PathBuf], refresh: bool) -> Vec<Shelf> {
    let reads = read_all(index, folders, refresh, &|_| {});
    shelves_of(&reads, &mut held_of(folders, &reads))
}

/// What each of `folders` holds, counted as [`scan`] counts (refreshed
/// first when `refresh`).
pub fn held_in(index: &mut Index, folders: &[PathBuf], cores: &Cores, refresh: bool) -> Vec<Held> {
    let reads = read_all(index, folders, refresh, &|_| {});
    let mut held = held_of(folders, &reads);
    let mut facts = crate::metadata::Facts::new(index, refresh);
    games_of(&reads, cores, &mut held, &mut |p| crate::disc::seen(&mut facts, p, refresh)?.system);
    shelves_of(&reads, &mut held);
    held
}

/// An episode's name within its show: without the show's name before it,
/// and `S01E03` said as people say it.
pub fn episode_title(show: &str, title: &str) -> String {
    let rest = match title.get(..show.len()) {
        Some(head) if head.eq_ignore_ascii_case(show) => &title[show.len()..],
        _ => title,
    };
    let rest = rest.trim_start_matches([' ', '-', '.', '_', '·']).trim();
    // S01E03, perhaps followed by the episode's own name: the letters and
    // digits are ASCII, so byte offsets in `rest` are its characters'.
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let b = rest.as_bytes();
    if b.first().is_some_and(|c| c.eq_ignore_ascii_case(&b's')) {
        let s = digits(&rest[1..]);
        if s > 0 && b.get(1 + s).is_some_and(|c| c.eq_ignore_ascii_case(&b'e')) {
            let e = digits(&rest[2 + s..]);
            if e > 0 {
                let season: u32 = rest[1..1 + s].parse().unwrap_or(1);
                let episode: u32 = rest[2 + s..2 + s + e].parse().unwrap_or(1);
                let name = rest[2 + s + e..].trim_start_matches([' ', '-', '.', '_']).trim();
                let said = if season > 1 {
                    format!("Season {season}, Episode {episode}")
                } else {
                    format!("Episode {episode}")
                };
                return if name.is_empty() { said } else { format!("{said}: {name}") };
            }
        }
    }
    if rest.is_empty() { title.to_owned() } else { rest.to_owned() }
}

/// Order with numbers by their value: episode 2 before episode 10.
pub fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = a.peek().copied().filter(char::is_ascii_digit) {
                    na.push(c);
                    a.next();
                }
                let mut nb = String::new();
                while let Some(c) = b.peek().copied().filter(char::is_ascii_digit) {
                    nb.push(c);
                    b.next();
                }
                let (na, nb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = na.len().cmp(&nb.len()).then(na.cmp(nb));
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                a.next();
                b.next();
            }
        }
    }
}

/// Everything to play and watch, as the shared index has it: brought up to
/// date first when `refresh`, the games found in the databases in
/// `metadata` (by what's in them too when `refresh`: [`crate::metadata`]),
/// those read before kept in `catalogs` for the next look.
pub fn scan(
    index: &mut Index,
    folders: &[PathBuf],
    core_dirs: &[PathBuf],
    metadata: Option<&Path>,
    catalogs: &mut crate::metadata::Catalogs,
    refresh: bool,
    progress: Progress,
) -> Library {
    let folders: Vec<_> = folders.iter().map(|f| (f.clone(), Some(f.clone()))).collect();
    scan_resolved(index, &folders, core_dirs, metadata, catalogs, ScanMode::from_refresh(refresh), progress)
}

/// Scan saved folders at their current locations. An absent drive keeps its
/// settings row but contributes no files, even if its old mount is readable.
pub fn scan_resolved(
    index: &mut Index,
    folders: &[(PathBuf, Option<PathBuf>)],
    core_dirs: &[PathBuf],
    metadata: Option<&Path>,
    catalogs: &mut crate::metadata::Catalogs,
    mode: ScanMode,
    progress: Progress,
) -> Library {
    let refresh = mode != ScanMode::Cached;
    let began = std::time::Instant::now();
    let cores = Cores::scan(core_dirs);
    // Whether a read took long enough to be shown going (an unfinished
    // folder was told of): then recognising the games is shown too.
    let shown = std::cell::Cell::new(false);
    let tell = |l: &Look| {
        shown.set(shown.get() || !l.over);
        progress(l);
    };
    let sources =
        folders.iter().enumerate().filter_map(|(i, (saved, source))| Some((i, saved.as_path(), source.as_deref()?)));
    let reads = read_folders(index, sources, mode, &tell);
    let read = began.elapsed();
    let mut held = held_of(folders.iter().map(|(saved, _)| saved), &reads);
    // A disc whose folder doesn't say its system is read for it once, at a
    // look after refreshing; the index keeps what it is.
    let mut facts = crate::metadata::Facts::new(index, refresh);
    let (mut games, unplayable) =
        games_of(&reads, &cores, &mut held, &mut |p| crate::disc::seen(&mut facts, p, refresh)?.system);
    log::debug!("chanoma: the folders read in {read:.0?}, their games recognised in {:.0?}", began.elapsed() - read);
    if shown.get() {
        progress(&Look::default());
    }
    if let Some(dir) = metadata {
        let began = std::time::Instant::now();
        let (by_name, by_content) = crate::metadata::describe(&mut games, index, dir, refresh, catalogs);
        log::info!(
            "chanoma: {by_name} of {} games found in the databases by name, {by_content} more by what's in them ({:.0?})",
            games.len(),
            began.elapsed()
        );
    }
    let shelves = shelves_of(&reads, &mut held);
    Library { games, shelves, cores, unplayable, held }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_lose_their_dump_tags() {
        assert_eq!(title_of(Path::new("Super Mario World (USA).sfc")), "Super Mario World");
        assert_eq!(title_of(Path::new("Tetris (World) (Rev 1) [!].gb")), "Tetris");
        assert_eq!(
            title_of(Path::new("Legend of Zelda, The - A Link to the Past (USA).sfc")),
            "The Legend of Zelda - A Link to the Past"
        );
        assert_eq!(title_of(Path::new("Kirby's_Dream_Land.gb")), "Kirby's Dream Land");
        assert_eq!(title_of(Path::new("(Proto).nes")), "(Proto)");
    }

    #[test]
    fn systems_by_folder_then_by_extension_then_by_whats_on_a_disc() {
        let root = Path::new("/games");
        let of = |p: &str| system_of(Path::new(p), root, &mut |_| None).map(|s| s.id);
        // A whole drive can be the selected system folder. Its cartridge
        // archives are still recognised if UDisks adds a numeric suffix.
        let zip = Path::new("/media/SNES1/Kirby.zip");
        let named = folder_system(zip, zip.parent().unwrap(), Path::new("/media/SNES"));
        assert_eq!(system_for(zip, named, &mut |_| None).map(|s| s.id), Some("snes"));
        assert_eq!(of("/games/Super Nintendo/Kirby.sfc"), Some("snes"));
        assert_eq!(of("/games/whatever/Tetris.gb"), Some("gb"));
        assert_eq!(of("/games/GBC/Pokemon.gbc"), Some("gbc"));
        // A system's folder holds only its own games.
        assert_eq!(of("/games/snes/readme.txt"), None);
        assert_eq!(of("/games/snes/Tetris.gb"), None);
        // Discs in their systems' folders, as collections name them.
        assert_eq!(of("/games/saturn/Nights (USA).cue"), Some("saturn"));
        assert_eq!(of("/games/Sega - Dreamcast/Shenmue/Shenmue (Disc 1).chd"), Some("dreamcast"));
        assert_eq!(of("/games/Sony - PlayStation 2/Ico (USA).iso"), Some("ps2"));
        assert_eq!(of("/games/Sony - PlayStation/Crash (USA).chd"), Some("psx"));
        // Only the Dreamcast's come as GDIs.
        assert_eq!(of("/games/misc/Sonic Adventure.gdi"), Some("dreamcast"));
        // A cue sheet elsewhere could be any of four systems': not the
        // PlayStation's unless it says so.
        assert_eq!(of("/games/misc/Disc.cue"), None);
        let said = |p: &str, id: &'static str| system_of(Path::new(p), root, &mut |_| Some(id)).map(|s| s.id);
        assert_eq!(said("/games/misc/Disc.cue", "saturn"), Some("saturn"));
        assert_eq!(said("/games/misc/Disc.cue", "psx"), Some("psx"));
        // An ISO is a PlayStation 2's only when it says so: it may be a
        // PSP's, or a computer's.
        assert_eq!(of("/games/misc/Ico (USA).iso"), None);
        assert_eq!(said("/games/misc/Ico (USA).iso", "ps2"), Some("ps2"));
        assert_eq!(of("/games/psp/Lumines (USA).cso"), None);
        // A system whose games don't come so isn't taken from the disc.
        assert_eq!(said("/games/misc/Disc.iso", "saturn"), None);
        assert!(is_game_file(Path::new("/games/misc/Disc.cue"), root));
        assert!(!is_game_file(Path::new("/games/misc/notes.txt"), root));
    }

    #[test]
    fn episodes_are_named_as_people_say_them() {
        assert_eq!(episode_title("Bluey", "Bluey S01E03"), "Episode 3");
        assert_eq!(episode_title("Bluey", "Bluey - S02E10 - Camping"), "Season 2, Episode 10: Camping");
        assert_eq!(episode_title("Bluey", "Magic Xylophone"), "Magic Xylophone");
        assert_eq!(episode_title("Bluey", "Bluey"), "Bluey");
    }

    #[test]
    fn episodes_sort_by_number() {
        let mut v = vec!["Ep 10", "Ep 2", "Ep 1"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["Ep 1", "Ep 2", "Ep 10"]);
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("chanoma-library-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // As the files index gives paths back.
        d.canonicalize().unwrap()
    }

    /// A files index of the test's own.
    fn index(d: &Path) -> Index {
        Index::open_at(&d.join("index.sqlite")).unwrap()
    }

    #[test]
    fn a_folder_of_games_reads_with_its_art_and_discs() {
        let d = tmp("games");
        let cores_dir = d.join("cores");
        std::fs::create_dir_all(&cores_dir).unwrap();
        for core in ["snes9x", "gambatte", "swanstation"] {
            std::fs::write(cores_dir.join(format!("{core}_libretro.so")), b"").unwrap();
        }
        let games = d.join("Games");
        for f in [
            "SNES/Kirby (USA).sfc",
            // A Mac's resource fork, copied beside it: not a game.
            "SNES/._Kirby (USA).sfc",
            "SNES/media/Kirby (USA).png",
            "GB/Tetris.gb",
            "PS1/Disc.cue",
            "PS1/Disc (Track 1).bin",
            "N64/Mario.z64",
            "nes/Zelda.nes",
        ] {
            let p = games.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"x").unwrap();
        }
        std::fs::write(games.join("PS1/Disc.cue"), "FILE \"Disc (Track 1).bin\" BINARY\n  TRACK 01 MODE2/2352\n")
            .unwrap();
        let lib = scan(
            &mut index(&d),
            std::slice::from_ref(&games),
            &[cores_dir],
            None,
            &mut Default::default(),
            true,
            &|_| {},
        );
        let keys: Vec<&str> = lib.games.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(keys, ["psx/PS1/Disc.cue", "snes/SNES/Kirby (USA).sfc", "gb/GB/Tetris.gb"]);
        assert_eq!(lib.games[1].title, "Kirby");
        assert_eq!(lib.games[1].art.as_deref(), Some(games.join("SNES/media/Kirby (USA).png").as_path()));
        // The NES and Nintendo 64 games have no cores here.
        assert_eq!(lib.unplayable, 2);
        assert_eq!(lib.games[0].legacy_file_key(), "psx~PS1~Disc.cue");
        let mut game = lib.games[0].clone();
        game.key = "psx/PS1~Disc.cue".into();
        assert_eq!(game.legacy_file_key(), lib.games[0].legacy_file_key());
        assert_ne!(game.file_key(), lib.games[0].file_key());
        game.key = "nested/".repeat(80);
        assert_eq!(game.file_key().len(), 64);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn nintendo_64_cartridges_and_zips_are_found_with_their_core() {
        let d = tmp("n64");
        let cores = d.join("cores");
        std::fs::create_dir_all(&cores).unwrap();
        std::fs::write(cores.join("mupen64plus_next_libretro.so"), b"").unwrap();
        let games = d.join("Games");
        for f in ["N64/First.z64", "Nintendo 64/Second.v64", "misc/Third.N64"] {
            let p = games.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"cartridge").unwrap();
        }
        std::fs::write(games.join("N64/Fourth.zip"), crate::zip::tests::zip(&[("Fourth.z64", b"cartridge")], true))
            .unwrap();
        let mut idx = index(&d);
        let found = find_games(&mut idx, &[("Drive".into(), games.clone())], true, &|_, _| {});
        let suggested = found.iter().find(|f| f.folder == games.join("N64")).unwrap();
        let installed = Cores::scan(std::slice::from_ref(&cores));
        let (picked, _) = scan_games(&mut idx, std::slice::from_ref(&suggested.folder), &installed, true);
        assert!(picked.iter().any(|game| game.path.ends_with("Fourth.zip")));
        let lib = scan(&mut idx, &[games], &[cores], None, &mut Default::default(), true, &|_| {});
        assert_eq!(lib.games.len(), 4);
        assert_eq!(lib.unplayable, 0);
        for g in &lib.games {
            assert_eq!(g.system.id, "n64");
            assert_eq!(g.system.players, 4);
            assert_eq!(crate::metadata::databases(g.system.id), &["Nintendo - Nintendo 64"]);
        }
        let zipped = lib.games.iter().find(|g| g.title == "Fourth").unwrap();
        let unpacked = crate::zip::unpack(&zipped.path, zipped.system.extensions, &d.join("unpacked"), 4).unwrap();
        assert_eq!(std::fs::read(unpacked).unwrap(), b"cartridge");
        let _ = std::fs::remove_dir_all(d);
    }

    /// Decided on purpose (docs/chanoma.md, "Decided on purpose"): a game is
    /// its system and its path in its folder. The same path in two folders
    /// is one game, whatever is in the two files: it shows once, from the
    /// first folder read, and the other folder counts its own as shared. A
    /// change that gives the two different keys is not a fix, and fails here.
    #[test]
    fn the_same_path_in_two_folders_is_one_game() {
        let d = tmp("same-path");
        let cores = d.join("cores");
        std::fs::create_dir_all(&cores).unwrap();
        std::fs::write(cores.join("gambatte_libretro.so"), b"").unwrap();
        let (home, stick) = (d.join("home/Games"), d.join("stick/roms"));
        for (folder, bytes) in [(&home, &b"one game"[..]), (&stick, &b"another!"[..])] {
            std::fs::create_dir_all(folder.join("gb")).unwrap();
            std::fs::write(folder.join("gb/Demo.gb"), bytes).unwrap();
        }
        std::fs::write(stick.join("gb/Only Here.gb"), b"a third").unwrap();
        let mut idx = index(&d);
        let folders = [home.clone(), stick.clone()];
        let lib = scan(&mut idx, &folders, &[cores], None, &mut Default::default(), true, &|_| {});
        let keys: Vec<&str> = lib.games.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(keys, ["gb/gb/Demo.gb", "gb/gb/Only Here.gb"]);
        assert_eq!(lib.games[0].path, home.join("gb/Demo.gb"), "the first folder's shows");
        let held = |folder: &Path| lib.held.iter().find(|h| h.folder == folder).unwrap();
        assert_eq!((held(&home).games, held(&home).shared), (1, 0));
        assert_eq!((held(&stick).games, held(&stick).shared), (2, 1));
        // With the first folder away, the other's goes by the same name.
        std::fs::remove_dir_all(d.join("home")).unwrap();
        let lib = scan(&mut idx, &folders, &[d.join("cores")], None, &mut Default::default(), true, &|_| {});
        assert_eq!(lib.games[0].key, "gb/gb/Demo.gb");
        assert_eq!(lib.games[0].path, stick.join("gb/Demo.gb"));
        let held = |folder: &Path| lib.held.iter().find(|h| h.folder == folder).unwrap();
        assert_eq!(held(&stick).shared, 0);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_remounted_collection_keeps_keys_and_reads_only_its_live_files() {
        let d = tmp("remounted");
        let saved = d.join("Stick");
        let live = d.join("Stick1");
        let cores = d.join("cores");
        std::fs::create_dir_all(&cores).unwrap();
        std::fs::write(cores.join("gambatte_libretro.so"), b"").unwrap();
        for name in ["roms/gb/Tetris.gb", "roms/gb/Tetris.png", "Movies/Show/Episode.mkv", "Movies/Show/poster.jpg"] {
            let path = saved.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"original").unwrap();
        }

        // The picker accepts a folder reached by a link. Its old video keys
        // contain the link's target, as returned by the files index.
        std::os::unix::fs::symlink("Movies", saved.join("Film Link")).unwrap();
        let folders = [saved.clone(), saved.join("roms"), saved.join("Film Link")];
        let mut index = index(&d);
        let mut catalogs = Default::default();
        let cores = [cores];
        let before = scan(&mut index, &folders, &cores, None, &mut catalogs, true, &|_| {});
        assert_eq!(before.games[0].key, "gb/gb/Tetris.gb", "the nested folder owns the game");
        let key = before.games[0].file_key();
        let shelf = &before.shelves[0];
        assert_eq!(shelf.key, saved.join("Movies/Show").to_string_lossy());
        std::fs::rename(&saved, &live).unwrap();
        std::fs::create_dir_all(saved.join("roms/gb")).unwrap();
        std::fs::write(saved.join("roms/gb/Wrong.gb"), b"stale").unwrap();

        let offline: Vec<_> = folders.iter().map(|f| (f.clone(), None)).collect();
        let absent = scan_resolved(&mut index, &offline, &cores, None, &mut catalogs, ScanMode::Full, &|_| {});
        assert!(absent.games.is_empty() && absent.shelves.is_empty());
        assert!(absent.held.iter().all(|h| !h.here));

        let mounted = [
            (saved.clone(), Some(live.clone())),
            (saved.join("roms"), Some(live.join("roms"))),
            (saved.join("Film Link"), Some(live.join("Film Link"))),
        ];
        let looks = std::cell::RefCell::new(Vec::new());
        let after = scan_resolved(&mut index, &mounted, &cores, None, &mut catalogs, ScanMode::Full, &|progress| {
            if let Some(folder) = &progress.folder {
                looks.borrow_mut().push(folder.clone());
            }
        });
        assert!(folders.iter().all(|f| looks.borrow().contains(f)));
        assert!(looks.borrow().iter().all(|f| folders.contains(f)));
        assert_eq!(after.held, before.held);
        assert_eq!(after.games.len(), 1);
        let game = &after.games[0];
        assert_eq!(game.file_key(), key);
        assert_eq!(game.path, live.join("roms/gb/Tetris.gb"));
        assert_eq!(game.art, Some(live.join("roms/gb/Tetris.png")));
        assert_eq!(after.shelves.len(), 1);
        let film = &after.shelves[0];
        assert_eq!(film.key, shelf.key, "keep film permissions");
        assert_eq!(film.poster, Some(live.join("Movies/Show/poster.jpg")));
        assert_eq!(film.videos[0].path, shelf.videos[0].path, "keep playback history");
        assert_eq!(film.videos[0].source, live.join("Movies/Show/Episode.mkv"));
        std::fs::remove_dir_all(d).unwrap();
    }

    /// Issue 437: *Search every drive for games* listed a package's notes
    /// as Sega Genesis games, folder after folder. Markdown goes by a Mega
    /// Drive cartridge's extension, and a Mac's disk image by a Game Boy's.
    #[test]
    fn notes_arent_games_where_every_drive_is_searched() {
        let d = tmp("notes");
        let home = d.join("home");
        let put = |file: &str, bytes: &[u8]| {
            let p = home.join(file);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        };
        // Longer than a cartridge's header, and shorter.
        let notes = "# Building\n\nSee the backend's own page.\n".repeat(12);
        for f in ["README.md", "docs/build.md", "docs/install.md", "docs/docker.md", "docs/backend/CUDA.md"] {
            put(&format!("modelrun/cpp-cuda/{f}"), notes.as_bytes());
        }
        for f in ["a.md", "b.md", "c.md"] {
            put(&format!("modelrun/cpp-cuda/docs/development/{f}"), b"- [ ] write this\n");
        }
        for f in ["One.dmg", "Two.dmg", "Three.dmg"] {
            put(&format!("Installers/{f}"), &[0u8; 0x200]);
        }
        // Cartridges in a folder that names no system say what they are,
        // where their console looks: a few a byte later.
        let cartridge = |at: usize| {
            let mut rom = vec![0u8; 0x200];
            rom[at..at + 15].copy_from_slice(b"SEGA MEGA DRIVE");
            rom
        };
        put("Sega - Mega Drive - Genesis/Columns (World).md", &cartridge(0x100));
        put("Sega - Mega Drive - Genesis/Sonic (World).md", &cartridge(0x100));
        put("Sega - Mega Drive - Genesis/Streets of Rage (World).md", &cartridge(0x101));
        let mut game_boy = vec![0u8; 0x200];
        game_boy[0x104..0x108].copy_from_slice(&[0xce, 0xed, 0x66, 0x66]);
        put("Dumps/Tetris.dmg", &game_boy);
        // In a folder named for their system, nothing is read to know.
        put("roms/Mega Drive/Homebrew.md", b"x");
        // One that says nothing, in no system's folder.
        put("Hacks/Headerless.md", b"x");

        let mut idx = index(&d);
        let places = [("Home".to_owned(), home.clone())];
        let found = |idx: &mut Index, refresh: bool| -> Vec<(String, &'static str, usize)> {
            find_games(idx, &places, refresh, &|_, _| {})
                .iter()
                .map(|f| (f.folder.strip_prefix(&home).unwrap().display().to_string(), f.system.id, f.games))
                .collect()
        };
        let folders =
            [("Sega - Mega Drive - Genesis".to_owned(), "genesis", 3), ("roms/Mega Drive".to_owned(), "genesis", 1)];
        assert_eq!(found(&mut idx, true), folders);

        // The picker's counts go by the same.
        let game = |file: &str| is_game_file(&home.join(file), &home);
        assert!(!game("modelrun/cpp-cuda/README.md") && !game("modelrun/cpp-cuda/docs/development/a.md"));
        assert!(!game("Installers/One.dmg") && !game("Hacks/Headerless.md"));
        assert!(game("Sega - Mega Drive - Genesis/Sonic (World).md"));
        assert!(game("Sega - Mega Drive - Genesis/Streets of Rage (World).md"));
        assert!(game("Dumps/Tetris.dmg") && game("roms/Mega Drive/Homebrew.md"));

        // What each file said is kept: the look at what the index knows
        // reads none of them again.
        put("Sega - Mega Drive - Genesis/Sonic (World).md", notes.as_bytes());
        assert_eq!(found(&mut idx, false), folders);
        // A file that changed is read again: two loose games aren't a
        // collection.
        assert_eq!(found(&mut idx, true), folders[1..]);

        // A folder someone chose keeps every file its extension names, as
        // before: a cartridge that says nothing still plays.
        let cores = d.join("cores");
        std::fs::create_dir_all(&cores).unwrap();
        std::fs::write(cores.join("genesis_plus_gx_libretro.so"), b"").unwrap();
        let (games, _) = scan_games(&mut idx, &[home.join("Hacks")], &Cores::scan(&[cores]), true);
        let keys: Vec<&str> = games.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(keys, ["genesis/Headerless.md"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn loose_discs_are_known_by_whats_on_them_read_once() {
        use crate::disc::tests::{iso_sectors, raw, sega};
        let d = tmp("discs");
        let cores_dir = d.join("cores");
        std::fs::create_dir_all(&cores_dir).unwrap();
        for core in ["pcsx_rearmed", "yabause", "flycast", "play"] {
            std::fs::write(cores_dir.join(format!("{core}_libretro.so")), b"").unwrap();
        }
        let games = d.join("Games/Discs");
        std::fs::create_dir_all(&games).unwrap();
        let cue = |bin: &str, mode: &str| format!("FILE \"{bin}\" BINARY\n  TRACK 01 {mode}\n    INDEX 01 00:00:00\n");
        let saturn = raw(&iso_sectors(&sega(b"SEGA SEGASATURN ", 0x20, b"MK-81009  "), b"SEGA SEGASATURN", ""), 1);
        std::fs::write(games.join("Nights (USA).bin"), saturn).unwrap();
        std::fs::write(games.join("Nights (USA).cue"), cue("Nights (USA).bin", "MODE1/2352")).unwrap();
        let ps1 = raw(&iso_sectors(b"", b"PLAYSTATION", "BOOT = cdrom:\\SCUS_949.00;1\r\n"), 2);
        std::fs::write(games.join("Crash Bandicoot (USA).bin"), ps1).unwrap();
        std::fs::write(games.join("Crash Bandicoot (USA).cue"), cue("Crash Bandicoot (USA).bin", "MODE2/2352"))
            .unwrap();
        let ps2 = iso_sectors(b"", b"PLAYSTATION", "BOOT2 = cdrom0:\\SCUS_971.13;1\r\n");
        std::fs::write(games.join("Ico (USA).iso"), ps2.concat()).unwrap();
        // A computer's disc, and a Mega-CD's: no games of Chanoma's.
        std::fs::write(games.join("installer.iso"), vec![0u8; 20 * 2048]).unwrap();
        let mega = raw(&iso_sectors(b"SEGADISCSYSTEM  ", b"", ""), 1);
        std::fs::write(games.join("Sonic CD (USA).bin"), &mega[..16 * 2352]).unwrap();
        std::fs::write(games.join("Sonic CD (USA).cue"), cue("Sonic CD (USA).bin", "MODE1/2352")).unwrap();
        let mut index = index(&d);
        let look = |index: &mut Index, refresh: bool| {
            let lib = scan(
                index,
                std::slice::from_ref(&games),
                std::slice::from_ref(&cores_dir),
                None,
                &mut Default::default(),
                refresh,
                &|_| {},
            );
            lib.games.iter().map(|g| g.key.clone()).collect::<Vec<_>>()
        };
        // A look at what the index knows reads no disc: none known yet.
        assert!(look(&mut index, false).is_empty());
        let found = ["psx/Crash Bandicoot (USA).cue", "ps2/Ico (USA).iso", "saturn/Nights (USA).cue"];
        assert_eq!(look(&mut index, true), found);
        // Kept: the next start knows them without reading a disc.
        std::fs::write(games.join("Nights (USA).bin"), vec![0u8; 24 * 2352]).unwrap();
        assert_eq!(look(&mut index, false), found);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_folder_of_episodes_is_a_show() {
        let d = tmp("videos");
        for f in [
            "Bluey/Bluey S01E10.mkv",
            "Bluey/Bluey S01E02.mkv",
            "Bluey/poster.jpg",
            "My Neighbour Totoro (1988).mp4",
            "notes.txt",
        ] {
            let p = d.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"x").unwrap();
        }
        let shelves = scan_videos(&mut index(&tmp("videos-index")), std::slice::from_ref(&d), true);
        assert_eq!(shelves.len(), 2);
        assert_eq!(shelves[0].title, "Bluey");
        assert_eq!(shelves[0].videos.iter().map(|v| v.title.as_str()).collect::<Vec<_>>(), ["Episode 2", "Episode 10"]);
        assert_eq!(shelves[0].poster.as_deref(), Some(d.join("Bluey/poster.jpg").as_path()));
        assert_eq!(shelves[1].title, "My Neighbour Totoro");
        assert_eq!(shelves[1].videos.len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }
}

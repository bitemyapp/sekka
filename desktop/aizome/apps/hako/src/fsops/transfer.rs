//! Copying and moving items, duplicating them, and the Trash's errands
//! (trashing, restoring, deleting from it): see the module above for the
//! rules they keep.

// Typestate code: every state and every case is named, so a new one
// added later can't fall into an arm written for others.
#![deny(clippy::wildcard_enum_match_arm)]

use std::ffi::OsStr;
use std::fs::{self, File, FileTimes, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::delete;
use super::names;
use super::place::{self, InPlace, Item as CopyItem, Move};
use super::replace::{self, Answer, NotSetAside, Occupant, Replaced, SetAside};
use super::sys;
use super::trash::{self, Trash};
use super::{Cancelled, Conflict, Env, ErrorChoice, Failure, Report, is_within};

/// Copy, or move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Copy,
    Move,
}

/// An item and where it's to go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub source: PathBuf,
    pub target: PathBuf,
}

/// An empty folder removed while merging a move. Its inverse recreates
/// this container, never moves the destination folder and its other items.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RemovedDir {
    pub path: PathBuf,
    pub mode: u32,
}

/// A container we may remove only if it is still this directory and empty.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct KeptDir {
    pub path: PathBuf,
    dev: u64,
    ino: u64,
}

impl KeptDir {
    pub fn at(path: &Path, meta: &fs::Metadata) -> Self {
        Self { path: path.to_path_buf(), dev: meta.dev(), ino: meta.ino() }
    }

    pub fn matches(&self, meta: &fs::Metadata) -> bool {
        meta.is_dir() && self.dev == meta.dev() && self.ino == meta.ino()
    }
}

/// Actual move boundaries, separate from the top-level progress report.
/// A merge replaces its pending parent with the children it found; only a
/// placement whose source went away is recorded as moved.
#[derive(Default)]
pub(crate) struct Moves {
    pub moved: Vec<Item>,
    pub pending: Vec<Item>,
    pub removed: Vec<RemovedDir>,
    pub merge_parents: Vec<KeptDir>,
    pub skipped: bool,
}

impl Moves {
    fn remove_pending(&mut self, source: &Path) {
        if let Some(i) = self.pending.iter().position(|i| i.source == source) {
            self.pending.remove(i);
        }
    }

    fn placed(&mut self, source: &Path, target: &Path) {
        if source == target {
            self.remove_pending(source);
        } else if fs::symlink_metadata(source).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            self.remove_pending(source);
            self.moved.push(Item { source: source.to_path_buf(), target: target.to_path_buf() });
        }
        // A cross-filesystem copy may keep some or all of its sources.
        // Keep that item pending, and don't claim its entire destination
        // as a moved subtree for Redo.
    }
}

/// Copy or move `sources` into the folder `dest`, each under its own
/// name. Replaced items go to `trash`, once their replacements are in
/// place. No caller can have them deleted instead:
///
/// ```compile_fail,E0432
/// // What the bug amounted to, as a choice: delete what's replaced.
/// use hako::fsops::replace::Displaced;
/// use hako::fsops::transfer::{Mode, transfer};
/// fn put_back_like(sources: &[std::path::PathBuf], dest: &std::path::Path, env: &mut hako::fsops::Env) {
///     let _ = transfer(sources, dest, Mode::Move, env, Displaced::DeleteForGood);
/// }
/// ```
///
/// ```
/// use hako::fsops::transfer::{Mode, transfer};
/// use hako::fsops::trash::Trash;
/// fn put_back_like(sources: &[std::path::PathBuf], dest: &std::path::Path, env: &mut hako::fsops::Env, trash: &Trash) {
///     let _ = transfer(sources, dest, Mode::Move, env, trash);
/// }
/// ```
pub fn transfer(sources: &[PathBuf], dest: &Path, mode: Mode, env: &mut Env, trash: &Trash) -> Report {
    let items: Vec<Item> = sources
        .iter()
        .map(|s| Item { source: s.clone(), target: dest.join(s.file_name().unwrap_or(OsStr::new("item"))) })
        .collect();
    transfer_items(&items, mode, env, trash)
}

/// Copy each of `sources` beside itself, as "name copy" (free, unless
/// another program takes the name meanwhile).
pub fn duplicate(sources: &[PathBuf], env: &mut Env, trash: &Trash) -> Report {
    let items: Vec<Item> = sources
        .iter()
        .filter_map(|s| {
            let dir = s.parent()?;
            let is_dir = fs::symlink_metadata(s).is_ok_and(|m| m.is_dir());
            Some(Item { source: s.clone(), target: dir.join(names::duplicate_name(dir, s.file_name()?, is_dir)) })
        })
        .collect();
    transfer_items(&items, Mode::Copy, env, trash)
}

/// Copy or move each item to its target.
pub fn transfer_items(items: &[Item], mode: Mode, env: &mut Env, trash: &Trash) -> Report {
    transfer_items_with(items, mode, env, trash, None, &[], &[])
}

/// The inversion path also needs the precise moved and unfinished items:
/// a top-level `done` entry can stand for a partly merged folder.
pub(crate) fn move_items(
    items: &[Item],
    env: &mut Env,
    trash: &Trash,
    sources: &[KeptDir],
    targets: &[KeptDir],
) -> (Report, Moves) {
    let mut moves = Moves { pending: items.to_vec(), ..Moves::default() };
    let report = transfer_items_with(items, Mode::Move, env, trash, Some(&mut moves), sources, targets);
    moves.pending.retain(|i| !fs::symlink_metadata(&i.source).is_err_and(|e| e.kind() == io::ErrorKind::NotFound));
    (report, moves)
}

fn transfer_items_with(
    items: &[Item],
    mode: Mode,
    env: &mut Env,
    trash: &Trash,
    moves: Option<&mut Moves>,
    sources: &[KeptDir],
    targets: &[KeptDir],
) -> Report {
    let mut report = Report::default();
    let mut w = Worker { env, mode, trash, problems: Vec::new(), moves, sources, targets };
    if w.count(items).is_err() {
        report.cancelled = true;
        return report;
    }
    for item in items {
        if w.env.control.checkpoint().is_err() {
            report.cancelled = true;
            break;
        }
        w.env.progress.current = Some(item.source.clone());
        w.env.report();
        match w.place_top(&item.source, &item.target) {
            Ok(Placed::Done(to)) => report.done.push((item.source.clone(), to)),
            Ok(Placed::Skipped) => report.skipped.push(item.source.clone()),
            Err(Stop::Skip(why)) => report.failed.push((item.source.clone(), why)),
            Err(Stop::Cancel) => {
                report.cancelled = true;
                break;
            }
        }
    }
    report.problems = std::mem::take(&mut w.problems);
    w.env.progress.current = None;
    w.env.report();
    report
}

/// Move `paths` to the Trash: the report's `done` pairs each with where
/// it went in a can, and the [`trash::Trashed`] records come back for
/// undo.
pub fn trash_items(paths: &[PathBuf], trash: &Trash, env: &mut Env) -> (Report, Vec<trash::Trashed>) {
    let mut report = Report::default();
    let mut trashed = Vec::new();
    env.progress.items_total = paths.len() as u64;
    for p in paths {
        if env.control.checkpoint().is_err() {
            report.cancelled = true;
            break;
        }
        env.progress.current = Some(p.clone());
        env.report();
        loop {
            match trash.trash(p) {
                Ok(t) => {
                    report.done.push((p.clone(), t.file().to_path_buf()));
                    trashed.push(t);
                }
                Err(e) => {
                    let mut f = Failure::new(p, "move to the Trash", &e);
                    if e.kind() == io::ErrorKind::PermissionDenied && trash.refusal(p).is_some() {
                        f.can_retry = false;
                    }
                    match env.ask_error(f.clone()) {
                        ErrorChoice::Retry => continue,
                        ErrorChoice::Skip => report.failed.push((p.clone(), f.message)),
                        ErrorChoice::Cancel => report.cancelled = true,
                    }
                }
            }
            break;
        }
        if report.cancelled {
            break;
        }
        env.progress.items_done += 1;
    }
    env.progress.current = None;
    env.report();
    (report, trashed)
}

/// Put trashed items back where they came from (making the folders on
/// the way if they've gone), asking about conflicts there. What a Put
/// Back replaces goes to `trash`, as the conflict sheet says.
pub fn restore(entries: &[trash::Entry], trash: &Trash, env: &mut Env) -> Report {
    let mut report = Report::default();
    let mut items = Vec::new();
    for e in entries {
        match &e.original {
            Some(o) => items.push((e, Item { source: e.file.clone(), target: o.clone() })),
            None => report.failed.push((e.file.clone(), "where it came from isn't known".into())),
        }
    }
    let mut w = Worker { env, mode: Mode::Move, trash, problems: Vec::new(), moves: None, sources: &[], targets: &[] };
    let plain: Vec<Item> = items.iter().map(|(_, i)| i.clone()).collect();
    if w.count(&plain).is_err() {
        report.cancelled = true;
        return report;
    }
    for (entry, item) in items {
        if w.env.control.checkpoint().is_err() {
            report.cancelled = true;
            break;
        }
        w.env.progress.current = Some(item.target.clone());
        w.env.report();
        if let Some(parent) = item.target.parent()
            && !parent.is_dir()
            && let Err(e) = fs::create_dir_all(parent)
        {
            report
                .failed
                .push((item.source.clone(), format!("its folder couldn't be made again: {}", super::describe(&e))));
            continue;
        }
        match w.place_top(&item.source, &item.target) {
            Ok(Placed::Done(to)) => {
                // A folder merged in part (a conflict in it skipped) is
                // still in the can with what's left: it keeps its info.
                match entry.gone() {
                    Some(gone) => trash.forget(gone),
                    None => w.problems.push((
                        item.target.clone(),
                        "some of what it held is still in the Trash, where it can be put back from".into(),
                    )),
                }
                report.done.push((item.source.clone(), to));
            }
            Ok(Placed::Skipped) => report.skipped.push(item.source.clone()),
            Err(Stop::Skip(why)) => report.failed.push((item.source.clone(), why)),
            Err(Stop::Cancel) => {
                report.cancelled = true;
                break;
            }
        }
    }
    report.problems = std::mem::take(&mut w.problems);
    report
}

/// Delete items from the Trash for good. Only what's in a trash can is
/// taken: anything else is refused.
pub fn erase(entries: &[trash::Entry], trash: &Trash, env: &mut Env) -> Report {
    let mut report = Report::default();
    env.progress.preparing = true;
    env.report();
    for e in entries {
        if let Some((n, b)) = delete::measure(&e.file, env.control, u64::MAX) {
            env.progress.items_total += n;
            env.progress.bytes_total += b;
        } else {
            report.cancelled = true;
            return report;
        }
    }
    env.progress.preparing = false;
    for e in entries {
        let real = fs::canonicalize(e.file.parent().unwrap_or(Path::new("/"))).unwrap_or_default().join(&e.name);
        if !trash.in_a_can(&real) {
            report.failed.push((e.file.clone(), "it isn't in the Trash".into()));
            continue;
        }
        env.progress.current = Some(e.file.clone());
        let Env { control, reporter, progress, .. } = &mut *env;
        let r = delete::remove_tree(&e.file, control, &mut |bytes| {
            progress.items_done += 1;
            progress.bytes_done += bytes;
            reporter.report(progress);
        });
        match r {
            Ok(r) => match (r.failed.first(), e.gone()) {
                (None, Some(gone)) => {
                    trash.forget(gone);
                    report.done.push((e.file.clone(), e.file.clone()));
                }
                (Some((p, why)), _) => report.failed.push((e.file.clone(), format!("{}: {why}", p.display()))),
                (None, None) => report.failed.push((e.file.clone(), "it's still in the Trash".into())),
            },
            Err(Cancelled) => {
                report.cancelled = true;
                break;
            }
        }
    }
    report
}

/// Empty every trash can, infos without items included.
pub fn empty_trash(trash: &Trash, env: &mut Env) -> Report {
    let entries = trash.list();
    let report = erase(&entries, trash, env);
    if !report.cancelled {
        trash.forget_ghosts();
    }
    report
}

/// How a top-level item ended.
enum Placed {
    Done(PathBuf),
    Skipped,
}

/// Why an item stopped.
enum Stop {
    Cancel,
    /// Left out, and why.
    Skip(String),
}

type Step<T> = Result<T, Stop>;

struct Worker<'x, 'a> {
    env: &'x mut Env<'a>,
    mode: Mode,
    /// Where the items replacements displace go.
    trash: &'x Trash,
    problems: Vec<(PathBuf, String)>,
    moves: Option<&'x mut Moves>,
    sources: &'x [KeptDir],
    targets: &'x [KeptDir],
}

fn is_cancel(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|i| i.is::<Cancelled>())
}

/// Whether `path` (with `meta`, not followed) is where a filesystem is
/// mounted: on another device than the folder it's in.
pub fn is_mount_point(path: &Path, meta: &fs::Metadata) -> bool {
    let parent = path.parent().unwrap_or(Path::new("/"));
    meta.is_dir() && fs::metadata(parent).is_ok_and(|p| p.dev() != meta.dev())
}

fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

impl Worker<'_, '_> {
    /// Ask about a failure: `Ok` to retry.
    fn ask(&mut self, f: Failure) -> Step<()> {
        match self.env.ask_error(f.clone()) {
            ErrorChoice::Retry => Ok(()),
            ErrorChoice::Skip => Err(Stop::Skip(f.message)),
            ErrorChoice::Cancel => Err(Stop::Cancel),
        }
    }

    fn checkpoint(&self) -> Step<()> {
        self.env.control.checkpoint().map_err(|_| Stop::Cancel)
    }

    /// Count what there is to do, for the progress.
    fn count(&mut self, items: &[Item]) -> Result<(), Cancelled> {
        self.env.progress.preparing = true;
        self.env.report();
        for item in items {
            let renames = self.mode == Mode::Move && self.renames(&item.source, &item.target);
            if renames {
                self.env.progress.items_total += 1;
            } else {
                let (n, b) = delete::measure(&item.source, self.env.control, u64::MAX).ok_or(Cancelled)?;
                self.env.progress.items_total += n;
                self.env.progress.bytes_total += b;
            }
            self.env.report();
        }
        self.env.progress.preparing = false;
        self.env.report();
        Ok(())
    }

    /// Whether moving `source` to `target` is a rename (the same
    /// filesystem), as far as one can tell before trying.
    fn renames(&self, source: &Path, target: &Path) -> bool {
        let Some(dir) = target.parent() else { return false };
        match (sys::device(source), fs::metadata(dir)) {
            (Ok(a), Ok(b)) => a == b.dev(),
            (Err(_), _) | (_, Err(_)) => false,
        }
    }

    fn source_meta(&mut self, source: &Path) -> Step<fs::Metadata> {
        loop {
            match fs::symlink_metadata(source) {
                Ok(m) => return Ok(m),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    return Err(Stop::Skip("it isn't there any more".into()));
                }
                Err(e) => self.ask(Failure::new(source, "read", &e))?,
            }
        }
    }

    fn check_containers(&self, source: &Path, target: &Path) -> Step<()> {
        let changed = |path: &Path, dir: &KeptDir| {
            path.starts_with(&dir.path) && !fs::symlink_metadata(&dir.path).is_ok_and(|m| dir.matches(&m))
        };
        if self.sources.iter().chain(self.moves.iter().flat_map(|m| &m.merge_parents)).any(|dir| changed(source, dir))
            || self.targets.iter().any(|dir| changed(target, dir))
        {
            return Err(Stop::Skip("its folder changed since this move was recorded".into()));
        }
        Ok(())
    }

    /// Bring `source` to `target`, asking about whatever has the name.
    fn place_top(&mut self, source: &Path, target: &Path) -> Step<Placed> {
        self.check_containers(source, target)?;
        let smeta = self.source_meta(source)?;
        let (src_n, mut target) = (names::normalize(source), names::normalize(target));
        let Some(dest) = target.parent().map(Path::to_path_buf) else {
            return Err(Stop::Skip("it can't go there".into()));
        };
        if src_n == target {
            match self.mode {
                Mode::Move => {
                    if let Some(moves) = &mut self.moves {
                        moves.remove_pending(source);
                    }
                    return Ok(Placed::Done(target));
                }
                Mode::Copy => {
                    target =
                        dest.join(names::duplicate_name(&dest, source.file_name().unwrap_or_default(), smeta.is_dir()))
                }
            }
        }
        if smeta.is_dir() && is_within(&target, &src_n) {
            return Err(Stop::Skip("a folder can't go inside itself".into()));
        }
        if self.mode == Mode::Move && smeta.is_dir() && is_mount_point(source, &smeta) {
            // Its files live on another disk: moving them would empty it.
            return Err(Stop::Skip("it's where a disk is mounted; unmount it, or copy what's on it".into()));
        }
        let mut occupant = None;
        if let Ok(tmeta) = fs::symlink_metadata(&target) {
            if same_file(&smeta, &tmeta) {
                if self.mode == Mode::Move {
                    // Another name of the same file (a hard link, or a
                    // name that differs only in case where case doesn't
                    // count): a plain rename does what can be done.
                    return match fs::rename(source, &target) {
                        Ok(()) => {
                            if let Some(moves) = &mut self.moves {
                                moves.placed(source, &target);
                            }
                            Ok(Placed::Done(target))
                        }
                        Err(e) => Err(Stop::Skip(super::describe(&e))),
                    };
                }
                target = dest.join(names::free_name(&dest, target.file_name().unwrap_or_default(), smeta.is_dir()));
            } else {
                let conflict = Conflict {
                    source: source.to_path_buf(),
                    target: target.clone(),
                    source_is_dir: smeta.is_dir(),
                    target_is_dir: tmeta.is_dir(),
                    source_size: smeta.len(),
                    target_size: tmeta.len(),
                    source_modified: smeta.modified().ok(),
                    target_modified: tmeta.modified().ok(),
                };
                let answer = replace::ask(&mut *self.env.asker, &conflict, &tmeta);
                self.check_containers(source, &target)?;
                match answer {
                    Answer::Skip => {
                        if let Some(moves) = &mut self.moves {
                            moves.skipped = true;
                        }
                        return Ok(Placed::Skipped);
                    }
                    Answer::Cancel => return Err(Stop::Cancel),
                    Answer::KeepBoth => {
                        target =
                            dest.join(names::free_name(&dest, target.file_name().unwrap_or_default(), smeta.is_dir()));
                    }
                    Answer::Merge => {
                        self.merge(source, &target)?;
                        return Ok(Placed::Done(target));
                    }
                    Answer::Replace(o) => {
                        if is_within(&src_n, &target) {
                            return Err(Stop::Skip("it can't replace a folder it's inside".into()));
                        }
                        occupant = Some(o);
                    }
                }
            }
        }
        let aside = match occupant {
            Some(o) => Some(self.set_aside(o)?),
            None => None,
        };
        match self.place(source, &target, &smeta) {
            Ok(placed) => {
                if let Some(moves) = &mut self.moves {
                    moves.placed(source, placed.target());
                }
                match aside.map(|a| a.replaced(placed)) {
                    Some(Ok(replaced)) => self.dispose(replaced),
                    // Placed elsewhere than the item it was to replace
                    // (which doesn't happen): that one goes back.
                    Some(Err(aside)) => {
                        if let Err(stranded) = aside.put_back() {
                            self.problems.push(stranded.problem());
                        }
                    }
                    None => {}
                }
                Ok(Placed::Done(target))
            }
            Err(stop) => {
                if let Some(aside) = aside
                    && let Err(stranded) = aside.put_back()
                {
                    self.problems.push(stranded.problem());
                }
                Err(stop)
            }
        }
    }

    /// Move what's at the target out of the way, under a hidden name
    /// beside it, until its replacement is in place.
    fn set_aside(&mut self, mut occupant: Occupant) -> Step<SetAside> {
        let name = names::display(occupant.target().file_name().unwrap_or_default());
        loop {
            match occupant.set_aside() {
                Ok(aside) => return Ok(aside),
                Err(NotSetAside::Changed(stranded)) => {
                    if let Some(s) = stranded {
                        self.problems.push(s.problem());
                    }
                    return Err(Stop::Skip(format!("“{name}” changed while you were asked, so it wasn't replaced")));
                }
                Err(NotSetAside::Failed(o, e)) => {
                    let f = Failure::new(o.target(), "replace", &e);
                    occupant = o;
                    self.ask(f)?;
                }
            }
        }
    }

    /// A replaced item goes to the Trash.
    fn dispose(&mut self, replaced: Replaced) {
        if let Err(kept) = replaced.dispose(self.trash) {
            self.problems.push(kept.problem());
        }
    }

    /// Bring `source` to `target`, where nothing is: a rename where it
    /// can be, else a copy (and, for a move, the source's deletion once
    /// the copy is safely in place).
    fn place(&mut self, source: &Path, target: &Path, smeta: &fs::Metadata) -> Step<InPlace> {
        if self.mode == Mode::Move {
            loop {
                self.check_containers(source, target)?;
                match place::rename_item(source, target, smeta) {
                    Ok(placed) => {
                        self.env.progress.items_done += 1;
                        self.env.report();
                        return Ok(placed);
                    }
                    Err(e) if sys::is_cross_device(&e) => {
                        // Counted as a rename: count it as the copy it is.
                        if let Some((n, b)) = delete::measure(source, &super::Control::new(), u64::MAX) {
                            self.env.progress.items_total += n.saturating_sub(1);
                            self.env.progress.bytes_total += b;
                        }
                        break;
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                        return Err(Stop::Skip(format!(
                            "“{}” appeared there meanwhile",
                            names::display(target.file_name().unwrap_or_default())
                        )));
                    }
                    Err(e) => self.ask(Failure::new(source, "move", &e))?,
                }
            }
        }
        let dest = target.parent().unwrap_or(Path::new("/"));
        let partial = dest.join(names::partial_name(target.file_name().unwrap_or_default()));
        // A move records, in each folder its copy makes, the sources it may
        // delete once they're committed.
        let mut moving = (self.mode == Mode::Move).then(|| Move::new(source, &partial));
        let item = match moving.as_mut() {
            Some(m) => m.item(),
            None => CopyItem::copying(source, &partial),
        };
        if let Err(stop) = self.copy_any(item) {
            delete::remove_quietly(&partial);
            return Err(stop);
        }
        let placed = loop {
            match place::rename(&partial, target) {
                Ok(placed) => break placed,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    delete::remove_quietly(&partial);
                    return Err(Stop::Skip(format!(
                        "“{}” appeared there meanwhile",
                        names::display(target.file_name().unwrap_or_default())
                    )));
                }
                Err(e) => {
                    if let Err(stop) = self.ask(Failure::new(target, "put in place", &e)) {
                        delete::remove_quietly(&partial);
                        return Err(stop);
                    }
                }
            }
        };
        // A move's sources go once the folder the copy is in is synced.
        if let Some(moving) = moving {
            match moving.commit(&placed) {
                Ok(committed) => self.problems.extend(committed.delete_sources()),
                // The copy may not be on the disk: keep the source.
                Err(e) => {
                    self.problems.push((source.to_path_buf(), format!("the original is kept: {}", super::describe(&e))))
                }
            }
        }
        Ok(placed)
    }

    /// Folders both: `source`'s contents into `target`, each placed (and
    /// asked about) on its own; a moved folder left empty goes.
    fn merge(&mut self, source: &Path, target: &Path) -> Step<()> {
        let names = self.read_names(source)?;
        let meta = fs::symlink_metadata(source).ok();
        if let Some(moves) = &mut self.moves {
            moves.remove_pending(source);
            moves
                .pending
                .extend(names.iter().map(|name| Item { source: source.join(name), target: target.join(name) }));
            if let Some(meta) = &meta {
                moves.merge_parents.push(KeptDir::at(source, meta));
            }
        }
        let mut complete = true;
        for name in names {
            self.checkpoint()?;
            let (s, t) = (source.join(&name), target.join(&name));
            match self.place_top(&s, &t) {
                Ok(Placed::Done(_)) => {}
                Ok(Placed::Skipped) => complete = false,
                Err(Stop::Skip(why)) => {
                    complete = false;
                    self.problems.push((s, why));
                }
                Err(Stop::Cancel) => return Err(Stop::Cancel),
            }
        }
        let still_ours = self.moves.is_none()
            || meta.as_ref().is_some_and(|seen| {
                let kept = KeptDir::at(source, seen);
                fs::symlink_metadata(source).is_ok_and(|now| kept.matches(&now))
            });
        if self.mode == Mode::Move
            && complete
            && still_ours
            && fs::remove_dir(source).is_ok()
            && let (Some(moves), Some(meta)) = (&mut self.moves, meta)
        {
            moves.removed.push(RemovedDir { path: source.to_path_buf(), mode: meta.mode() & 0o7777 });
        }
        self.env.progress.items_done += 1;
        Ok(())
    }

    fn read_names(&mut self, dir: &Path) -> Step<Vec<std::ffi::OsString>> {
        loop {
            match fs::read_dir(dir).and_then(|rd| rd.map(|e| e.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>())
            {
                Ok(mut v) => {
                    v.sort();
                    return Ok(v);
                }
                Err(e) => self.ask(Failure::new(dir, "read the folder", &e))?,
            }
        }
    }

    /// Copy whatever `item`'s source is to its copy (which isn't there).
    fn copy_any(&mut self, item: CopyItem<'_>) -> Step<()> {
        self.checkpoint()?;
        let meta = self.source_meta(item.source())?;
        self.env.progress.current = Some(item.source().to_path_buf());
        let ft = meta.file_type();
        if ft.is_symlink() {
            self.copy_link(item)
        } else if ft.is_dir() {
            self.copy_dir(item, &meta)
        } else if ft.is_file() {
            self.copy_file(item, &meta)
        } else {
            self.ask(Failure::because(
                item.source(),
                "copy",
                "it's a special file (a pipe, socket or device), which can't be copied",
            ))?;
            Err(Stop::Skip("it's a special file".into()))
        }
    }

    fn copy_link(&mut self, item: CopyItem<'_>) -> Step<()> {
        loop {
            match fs::read_link(item.source()).and_then(|to| std::os::unix::fs::symlink(to, item.copy())) {
                Ok(()) => break,
                Err(e) => self.ask(Failure::new(item.source(), "copy the link", &e))?,
            }
        }
        self.env.progress.items_done += 1;
        if let Err(e) = item.link() {
            return Err(Stop::Skip(super::describe(&e)));
        }
        Ok(())
    }

    fn copy_file(&mut self, mut item: CopyItem<'_>, meta: &fs::Metadata) -> Step<()> {
        loop {
            let mut counted = 0u64;
            let (action, e) = match self.try_copy_file(item.source(), item.copy(), meta, &mut counted) {
                // In a move, its data is synced too.
                Ok(file) => match item.file(&file) {
                    Ok(()) => break,
                    Err((back, e)) => {
                        item = back;
                        ("write", e)
                    }
                },
                Err(failed) => failed,
            };
            let _ = fs::remove_file(item.copy());
            self.env.progress.bytes_done = self.env.progress.bytes_done.saturating_sub(counted);
            if is_cancel(&e) {
                return Err(Stop::Cancel);
            }
            self.ask(Failure::new(item.source(), action, &e))?;
        }
        self.env.progress.items_done += 1;
        self.env.report();
        Ok(())
    }

    /// Copy the file `source` to `dest`: the copy, its data not synced.
    fn try_copy_file(
        &mut self,
        source: &Path,
        dest: &Path,
        meta: &fs::Metadata,
        counted: &mut u64,
    ) -> Result<File, (&'static str, io::Error)> {
        let mut from = File::open(source).map_err(|e| ("read", e))?;
        let mut to =
            OpenOptions::new().write(true).create_new(true).mode(0o600).open(dest).map_err(|e| ("write", e))?;
        let Env { control, reporter, progress, .. } = &mut *self.env;
        sys::copy_contents(&mut from, &mut to, &mut |n| {
            *counted += n;
            progress.bytes_done += n;
            reporter.report(progress);
            control.checkpoint().map_err(io::Error::other)
        })
        .map_err(|e| ("copy", e))?;
        // Its permissions, without set-user and set-group.
        to.set_permissions(fs::Permissions::from_mode(meta.mode() & 0o1777)).map_err(|e| ("copy", e))?;
        if let (Ok(a), Ok(m)) = (meta.accessed(), meta.modified()) {
            let _ = to.set_times(FileTimes::new().set_accessed(a).set_modified(m));
        }
        Ok(to)
    }

    fn copy_dir(&mut self, item: CopyItem<'_>, meta: &fs::Metadata) -> Step<()> {
        loop {
            match fs::DirBuilder::new().mode(0o700).create(item.copy()) {
                Ok(()) => break,
                Err(e) => self.ask(Failure::new(item.copy(), "make the folder", &e))?,
            }
        }
        let names = match self.read_names(item.source()) {
            Ok(n) => n,
            Err(stop) => {
                let _ = fs::remove_dir(item.copy());
                return Err(stop);
            }
        };
        let source = item.source().to_path_buf();
        let mut folder = item.folder();
        for name in names {
            let child = folder.child(&name);
            let s = child.source().to_path_buf();
            match self.copy_any(child) {
                Ok(()) => {}
                Err(Stop::Skip(why)) => self.problems.push((s, why)),
                Err(Stop::Cancel) => return Err(Stop::Cancel),
            }
        }
        // The folder's own permissions and times, now that it's full.
        let dest = folder.copy().to_path_buf();
        if let Err(e) = fs::set_permissions(&dest, fs::Permissions::from_mode(meta.mode() & 0o1777)) {
            self.problems
                .push((source.clone(), format!("its permissions couldn't be copied: {}", super::describe(&e))));
        }
        if let (Ok(a), Ok(m), Ok(f)) = (meta.accessed(), meta.modified(), File::open(&dest)) {
            let _ = f.set_times(FileTimes::new().set_accessed(a).set_modified(m));
        }
        if let Err(e) = folder.sync() {
            // Its copy may not be on the disk: it doesn't come, and the
            // sources of all it holds stay.
            if let Some((p, why)) = delete::remove_quietly(&dest).failed.first() {
                let msg = format!("part of its unsafe copy couldn't be removed ({}: {why})", p.display());
                self.problems.push((source, msg));
            }
            return Err(Stop::Skip(format!("it couldn't be written safely: {}", super::describe(&e))));
        }
        self.env.progress.items_done += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsops::testing::{TempDir, is_root, read};
    use crate::fsops::{Always, Choice, Consent, Control, Progress, Resolution};
    use std::collections::VecDeque;

    /// Answers from a script, and remembers what it was asked.
    #[derive(Default)]
    struct Script {
        conflicts: VecDeque<Say>,
        errors: VecDeque<ErrorChoice>,
        asked: Vec<String>,
    }

    impl crate::fsops::Asker for Script {
        fn conflict(&mut self, c: &Conflict) -> Choice {
            self.asked.push(format!("conflict {}", c.target.file_name().unwrap().to_string_lossy()));
            self.conflicts.pop_front().expect("an answer for the conflict").choice(c)
        }

        fn error(&mut self, f: &Failure) -> ErrorChoice {
            self.asked.push(format!("error {} {}", f.action, f.path.file_name().unwrap_or_default().to_string_lossy()));
            self.errors.pop_front().expect("an answer for the error")
        }
    }

    /// A scripted answer to a conflict: Replace comes with a test's consent,
    /// as if the person had pressed it.
    #[derive(Clone, Copy, Debug)]
    enum Say {
        Replace,
        Skip,
        KeepBoth,
        Merge,
        Cancel,
    }

    impl Say {
        fn choice(self, c: &Conflict) -> Choice {
            match self {
                Say::Replace => Choice::Replace(Consent::for_tests(c)),
                Say::Skip => Resolution::Skip.into(),
                Say::KeepBoth => Resolution::KeepBoth.into(),
                Say::Merge => Resolution::Merge.into(),
                Say::Cancel => Resolution::Cancel.into(),
            }
        }
    }

    /// Replaces at every conflict, as if the person had pressed Replace with
    /// "Apply to all".
    struct AlwaysReplace(ErrorChoice);

    impl crate::fsops::Asker for AlwaysReplace {
        fn conflict(&mut self, c: &Conflict) -> Choice {
            Choice::Replace(Consent::for_tests(c))
        }

        fn error(&mut self, _: &Failure) -> ErrorChoice {
            self.0
        }
    }

    /// A Trash inside `t` (no mount points looked at).
    fn sandbox_trash(t: &TempDir) -> Trash {
        Trash { home: t.join("Trash"), home_dir: Some(t.join("home")), uid: sys::uid(), topdirs: Some(Vec::new()) }
    }

    fn run(sources: &[PathBuf], dest: &Path, mode: Mode, asker: &mut dyn crate::fsops::Asker) -> Report {
        let control = Control::new();
        let mut last = Progress::default();
        let mut reporter = |p: &Progress| last = p.clone();
        let mut env = Env::new(&control, asker, &mut reporter);
        let trash = TempDir::new("trash");
        transfer(sources, dest, mode, &mut env, &sandbox_trash(&trash))
    }

    fn quiet(sources: &[PathBuf], dest: &Path, mode: Mode) -> Report {
        run(sources, dest, mode, &mut Always(Resolution::Cancel, ErrorChoice::Cancel))
    }

    fn tree(t: &TempDir, rel: &str) -> PathBuf {
        t.file(&format!("{rel}/a.txt"), "alpha");
        t.file(&format!("{rel}/sub/b.txt"), "bravo");
        t.file(&format!("{rel}/sub/deeper/c.txt"), "charlie");
        std::os::unix::fs::symlink("sub/b.txt", t.join(format!("{rel}/link"))).unwrap();
        t.join(rel)
    }

    fn assert_tree(root: &Path) {
        assert_eq!(read(root.join("a.txt")), "alpha");
        assert_eq!(read(root.join("sub/b.txt")), "bravo");
        assert_eq!(read(root.join("sub/deeper/c.txt")), "charlie");
        assert_eq!(fs::read_link(root.join("link")).unwrap(), PathBuf::from("sub/b.txt"));
    }

    fn no_temporaries(dir: &Path) {
        for e in fs::read_dir(dir).unwrap().flatten() {
            assert!(!names::is_temporary(&e.file_name()), "left behind: {}", e.path().display());
        }
    }

    #[test]
    fn copies_files_folders_and_links() {
        let t = TempDir::new("copy");
        let src = tree(&t, "src");
        let file = t.file("note.txt", "note");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        let dest = t.dir("dest");
        let r = quiet(&[src.clone(), file.clone()], &dest, Mode::Copy);
        assert!(r.is_clean(), "{r:?}");
        assert_eq!(r.done, vec![(src.clone(), dest.join("src")), (file.clone(), dest.join("note.txt"))]);
        assert_tree(&dest.join("src"));
        assert_tree(&src);
        assert_eq!(read(dest.join("note.txt")), "note");
        let m = fs::metadata(dest.join("note.txt")).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o640);
        assert_eq!(m.modified().unwrap(), fs::metadata(&file).unwrap().modified().unwrap(), "times are kept");
        assert!(fs::symlink_metadata(dest.join("src/link")).unwrap().file_type().is_symlink(), "links stay links");
        no_temporaries(&dest);
    }

    #[test]
    fn copying_into_its_own_folder_duplicates() {
        let t = TempDir::new("copy-same");
        let f = t.file("doc.txt", "d");
        let r = quiet(std::slice::from_ref(&f), t.path(), Mode::Copy);
        assert_eq!(r.done, vec![(f.clone(), t.join("doc copy.txt"))]);
        let r = duplicate(
            std::slice::from_ref(&f),
            &mut Env::new(&Control::new(), &mut Always(Resolution::Cancel, ErrorChoice::Cancel), &mut ()),
            &sandbox_trash(&t),
        );
        assert_eq!(r.done, vec![(f, t.join("doc copy 2.txt"))]);
    }

    #[test]
    fn refuses_a_folder_into_itself() {
        let t = TempDir::new("into-itself");
        let src = tree(&t, "src");
        let inner = src.join("sub");
        for mode in [Mode::Copy, Mode::Move] {
            let r = quiet(std::slice::from_ref(&src), &inner, mode);
            assert_eq!(r.failed.len(), 1, "{r:?}");
            assert!(r.failed[0].1.contains("inside itself"));
            assert_tree(&src);
            assert!(!inner.join("src").exists());
        }
        // Moving a thing to where it is does nothing, quietly.
        let r = quiet(std::slice::from_ref(&src), t.path(), Mode::Move);
        assert_eq!(r.done, vec![(src.clone(), src.clone())]);
        assert_tree(&src);
    }

    #[test]
    fn moves_by_renaming() {
        let t = TempDir::new("move");
        let src = tree(&t, "src");
        let ino = fs::metadata(src.join("a.txt")).unwrap().ino();
        let dest = t.dir("dest");
        let r = quiet(std::slice::from_ref(&src), &dest, Mode::Move);
        assert!(r.is_clean(), "{r:?}");
        assert!(!src.exists());
        assert_tree(&dest.join("src"));
        assert_eq!(fs::metadata(dest.join("src/a.txt")).unwrap().ino(), ino, "a rename, not a copy");
    }

    #[test]
    fn conflicts_skip_keep_both_and_replace() {
        let t = TempDir::new("conflicts");
        let dest = t.dir("dest");
        t.file("dest/a.txt", "old a");
        t.file("dest/b.txt", "old b");
        t.file("dest/c.txt", "old c");
        let a = t.file("new/a.txt", "new a");
        let b = t.file("new/b.txt", "new b");
        let c = t.file("new/c.txt", "new c");
        let mut s = Script { conflicts: [Say::Skip, Say::KeepBoth, Say::Replace].into(), ..Default::default() };
        let r = run(&[a.clone(), b.clone(), c.clone()], &dest, Mode::Copy, &mut s);
        assert_eq!(s.asked, ["conflict a.txt", "conflict b.txt", "conflict c.txt"]);
        assert_eq!(r.skipped, vec![a]);
        assert_eq!(r.done, vec![(b, dest.join("b 2.txt")), (c, dest.join("c.txt"))]);
        assert_eq!(read(dest.join("a.txt")), "old a");
        assert_eq!(read(dest.join("b.txt")), "old b");
        assert_eq!(read(dest.join("b 2.txt")), "new b");
        assert_eq!(read(dest.join("c.txt")), "new c");
        no_temporaries(&dest);
        // Cancel stops everything after it.
        let d = t.file("new2/a.txt", "x");
        let e = t.file("new2/zzz.txt", "y");
        let mut s = Script { conflicts: [Say::Cancel].into(), ..Default::default() };
        let r = run(&[d, e], &dest, Mode::Copy, &mut s);
        assert!(r.cancelled);
        assert!(!dest.join("zzz.txt").exists());
    }

    #[test]
    fn replaced_items_go_to_the_trash() {
        let t = TempDir::new("replace-trash");
        let trash =
            Trash { home: t.join("Trash"), home_dir: Some(t.join("home")), uid: sys::uid(), topdirs: Some(Vec::new()) };
        let dest = t.dir("dest");
        t.file("dest/folder/old-only.txt", "kept in the trash");
        let src = t.file("new/folder/new.txt", "new");
        let control = Control::new();
        let mut asker = AlwaysReplace(ErrorChoice::Cancel);
        let mut quiet = ();
        let mut env = Env::new(&control, &mut asker, &mut quiet);
        let r = transfer(&[src.parent().unwrap().to_path_buf()], &dest, Mode::Copy, &mut env, &trash);
        assert!(r.is_clean(), "{r:?}");
        assert_eq!(read(dest.join("folder/new.txt")), "new");
        assert!(!dest.join("folder/old-only.txt").exists(), "a folder replaced is replaced, not merged");
        let entry = trash.list().into_iter().next().expect("the old folder in the Trash");
        assert_eq!(entry.original.as_deref(), Some(dest.join("folder").as_path()));
        assert_eq!(read(entry.file.join("old-only.txt")), "kept in the trash");
        no_temporaries(&dest);
    }

    #[test]
    fn a_replaced_item_the_trash_refuses_is_kept() {
        let t = TempDir::new("replace-kept");
        // A Trash that can't be made: its folder would be under a file.
        t.file("blocker", "not a folder");
        let trash = Trash {
            home: t.join("blocker/Trash"),
            home_dir: Some(t.join("home")),
            uid: sys::uid(),
            topdirs: Some(Vec::new()),
        };
        let dest = t.dir("dest");
        t.file("dest/a.txt", "old a");
        let a = t.file("new/a.txt", "new a");
        let control = Control::new();
        let mut asker = AlwaysReplace(ErrorChoice::Cancel);
        let mut quiet = ();
        let mut env = Env::new(&control, &mut asker, &mut quiet);
        let r = transfer(std::slice::from_ref(&a), &dest, Mode::Copy, &mut env, &trash);
        assert_eq!(r.done, vec![(a, dest.join("a.txt"))]);
        assert_eq!(read(dest.join("a.txt")), "new a");
        assert_eq!(r.problems.len(), 1, "{r:?}");
        assert!(r.problems[0].1.contains("kept beside it as “a (replaced).txt”"), "{r:?}");
        assert!(r.problems[0].1.contains("Trash"), "{r:?}");
        assert_eq!(read(dest.join("a (replaced).txt")), "old a", "the old item is kept, where it can be seen");
        no_temporaries(&dest);
    }

    /// An asker that answers one conflict with the consent for another item
    /// replaces nothing: the conflict is skipped.
    #[test]
    fn a_consent_for_another_item_replaces_nothing() {
        struct Elsewhere;
        impl crate::fsops::Asker for Elsewhere {
            fn conflict(&mut self, c: &Conflict) -> Choice {
                let other = Conflict { target: c.target.with_file_name("someone-elses.txt"), ..c.clone() };
                Choice::Replace(Consent::for_tests(&other))
            }
            fn error(&mut self, _: &Failure) -> ErrorChoice {
                ErrorChoice::Cancel
            }
        }
        let t = TempDir::new("consent-elsewhere");
        let dest = t.dir("dest");
        t.file("dest/a.txt", "old a");
        let a = t.file("new/a.txt", "new a");
        let r = run(std::slice::from_ref(&a), &dest, Mode::Copy, &mut Elsewhere);
        assert_eq!(read(dest.join("a.txt")), "old a", "{r:?}");
        no_temporaries(&dest);
    }

    #[test]
    fn a_target_that_changed_while_asked_is_not_replaced() {
        /// Answers Replace, after another program swapped what's there.
        struct Swap;
        impl crate::fsops::Asker for Swap {
            fn conflict(&mut self, c: &Conflict) -> Choice {
                let fresh = c.target.with_extension("fresh");
                fs::write(&fresh, "newest").unwrap();
                fs::rename(&fresh, &c.target).unwrap();
                Choice::Replace(Consent::for_tests(c))
            }
            fn error(&mut self, _: &Failure) -> ErrorChoice {
                ErrorChoice::Cancel
            }
        }
        let t = TempDir::new("replace-changed");
        let dest = t.dir("dest");
        t.file("dest/a.txt", "old a");
        let a = t.file("new/a.txt", "new a");
        let r = run(std::slice::from_ref(&a), &dest, Mode::Copy, &mut Swap);
        assert_eq!(r.failed.len(), 1, "{r:?}");
        assert!(r.failed[0].1.contains("changed while you were asked"), "{r:?}");
        assert_eq!(read(dest.join("a.txt")), "newest", "what the person didn't see stays");
        no_temporaries(&dest);
    }

    #[test]
    fn merges_folders() {
        let t = TempDir::new("merge");
        let dest = t.dir("dest");
        t.file("dest/f/keep.txt", "keep");
        t.file("dest/f/same.txt", "old");
        t.file("src/f/same.txt", "new");
        t.file("src/f/added.txt", "added");
        let mut s = Script { conflicts: [Say::Merge, Say::Replace].into(), ..Default::default() };
        let r = run(&[t.join("src/f")], &dest, Mode::Move, &mut s);
        assert!(r.is_clean(), "{r:?}");
        assert_eq!(s.asked, ["conflict f", "conflict same.txt"]);
        assert_eq!(read(dest.join("f/keep.txt")), "keep");
        assert_eq!(read(dest.join("f/same.txt")), "new");
        assert_eq!(read(dest.join("f/added.txt")), "added");
        assert!(!t.join("src/f").exists(), "a moved folder emptied by merging goes");
    }

    #[test]
    fn moves_across_filesystems_copy_sync_then_delete() {
        let t = TempDir::new("xdev");
        let Some(other) = TempDir::elsewhere("xdev") else {
            eprintln!("no second filesystem here: skipped");
            return;
        };
        let src = tree(&t, "src");
        let big = t.file("big.bin", &"x".repeat(3 * 1024 * 1024));
        let r = quiet(&[src.clone(), big.clone()], other.path(), Mode::Move);
        assert!(r.is_clean(), "{r:?}");
        assert_tree(&other.join("src"));
        assert_eq!(fs::metadata(other.join("big.bin")).unwrap().len(), 3 * 1024 * 1024);
        assert!(!src.exists() && !big.exists(), "the sources go once their copies are in place");
        no_temporaries(other.path());
        // And back, with a conflict replaced there.
        t.file("src/a.txt", "stale");
        let mut s = Script { conflicts: [Say::Merge, Say::Replace].into(), ..Default::default() };
        let r = run(&[other.join("src")], t.path(), Mode::Move, &mut s);
        assert!(r.is_clean(), "{r:?}");
        assert_tree(&src);
        assert!(!other.join("src").exists());
    }

    #[test]
    fn a_move_across_filesystems_keeps_what_did_not_arrive() {
        if is_root() {
            return;
        }
        let t = TempDir::new("xdev-partial");
        let Some(other) = TempDir::elsewhere("xdev-partial") else { return };
        let src = tree(&t, "src");
        let secret = t.file("src/sub/secret.txt", "unreadable");
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
        let mut s = Script { errors: [ErrorChoice::Skip].into(), ..Default::default() };
        let r = run(std::slice::from_ref(&src), other.path(), Mode::Move, &mut s);
        assert_eq!(s.asked, ["error read secret.txt"]);
        assert_eq!(r.problems.len(), 1, "{r:?}");
        assert_eq!(r.done.len(), 1);
        // What came went; what didn't stays, with its folders.
        assert_eq!(read(other.join("src/a.txt")), "alpha");
        assert!(!src.join("a.txt").exists());
        assert!(!src.join("sub/b.txt").exists());
        assert!(fs::symlink_metadata(&secret).is_ok());
        assert!(!other.join("src/sub/secret.txt").exists());
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[test]
    fn errors_retry_skip_and_cancel() {
        if is_root() {
            return;
        }
        let t = TempDir::new("errors");
        let locked = t.file("src/locked.txt", "l");
        t.file("src/open.txt", "o");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let dest = t.dir("dest");
        // Retry once (still locked), then skip: the rest comes.
        let mut s = Script { errors: [ErrorChoice::Retry, ErrorChoice::Skip].into(), ..Default::default() };
        let r = run(&[t.join("src")], &dest, Mode::Copy, &mut s);
        assert_eq!(s.asked, ["error read locked.txt", "error read locked.txt"]);
        assert_eq!(read(dest.join("src/open.txt")), "o");
        assert!(!dest.join("src/locked.txt").exists());
        assert_eq!(r.problems.len(), 1);
        // Cancel takes the partial copy away.
        let mut s = Script { errors: [ErrorChoice::Cancel].into(), ..Default::default() };
        let r = run(&[t.join("src")], &t.dir("dest2"), Mode::Copy, &mut s);
        assert!(r.cancelled);
        assert_eq!(fs::read_dir(t.join("dest2")).unwrap().count(), 0, "nothing half-made is left");
        // A folder it can't write into.
        let ro = t.dir("ro");
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
        let mut s = Script { errors: [ErrorChoice::Skip].into(), ..Default::default() };
        let r = run(&[t.join("src/open.txt")], &ro, Mode::Copy, &mut s);
        assert_eq!(r.failed.len(), 1);
        assert!(r.failed[0].1.contains("Permission denied"), "{r:?}");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[test]
    fn cancelling_mid_file_leaves_nothing() {
        let t = TempDir::new("cancel");
        let big = t.file("big.bin", &"y".repeat(sys::CHUNK * 3));
        let dest = t.dir("dest");
        let control = Control::new();
        let mut asker = Always(Resolution::Cancel, ErrorChoice::Cancel);
        let mut chunks = 0;
        let mut reporter = |p: &Progress| {
            if p.bytes_done > 0 {
                chunks += 1;
                if chunks == 2 {
                    control.cancel();
                }
            }
        };
        let mut env = Env::new(&control, &mut asker, &mut reporter);
        let r = transfer(std::slice::from_ref(&big), &dest, Mode::Copy, &mut env, &sandbox_trash(&t));
        assert!(r.cancelled);
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 0, "the partial file is gone");
        assert!(big.exists(), "the source stays");
    }

    #[test]
    fn special_files_are_reported() {
        let t = TempDir::new("special");
        let fifo = t.join("src/pipe");
        t.dir("src");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a valid path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        t.file("src/plain", "p");
        let mut s = Script { errors: [ErrorChoice::Skip].into(), ..Default::default() };
        let r = run(&[t.join("src")], &t.dir("dest"), Mode::Copy, &mut s);
        assert_eq!(s.asked, ["error copy pipe"]);
        assert_eq!(read(t.join("dest/src/plain")), "p");
        assert_eq!(r.problems.len(), 1);
    }

    #[test]
    fn progress_counts_bytes_and_items() {
        let t = TempDir::new("progress");
        let src = tree(&t, "src");
        let control = Control::new();
        let mut asker = Always(Resolution::Cancel, ErrorChoice::Cancel);
        let mut seen = Vec::new();
        let mut reporter = |p: &Progress| seen.push(p.clone());
        let mut env = Env::new(&control, &mut asker, &mut reporter);
        transfer(&[src], &t.dir("dest"), Mode::Copy, &mut env, &sandbox_trash(&t));
        let last = seen.last().unwrap();
        assert_eq!(last.bytes_total, 5 + 5 + 7);
        assert_eq!(last.bytes_done, last.bytes_total);
        assert_eq!(last.items_total, 7);
        assert_eq!(last.items_done, 7);
        assert!(seen.iter().any(|p| p.preparing));
        assert_eq!(last.fraction(), 1.0);
    }

    #[test]
    fn knows_mount_points() {
        let t = TempDir::new("mounts");
        let d = t.dir("plain");
        assert!(!is_mount_point(&d, &fs::symlink_metadata(&d).unwrap()));
        // Read only: /dev/shm is its own filesystem where it's mounted.
        let shm = Path::new("/dev/shm");
        if let (Ok(m), Ok(p)) = (fs::symlink_metadata(shm), fs::metadata("/dev"))
            && m.dev() != p.dev()
        {
            assert!(is_mount_point(shm, &m));
        }
    }

    #[test]
    fn trash_restore_and_erase() {
        let t = TempDir::new("trash-ops");
        let trash = Trash {
            home: t.join("data/Trash"),
            home_dir: Some(t.join("home")),
            uid: sys::uid(),
            topdirs: Some(Vec::new()),
        };
        let a = t.file("home/docs/a.txt", "a");
        let folder = tree(&t, "home/docs/folder");
        let control = Control::new();
        let mut asker = Always(Resolution::KeepBoth, ErrorChoice::Skip);
        let mut quiet = ();
        let mut env = Env::new(&control, &mut asker, &mut quiet);
        let (r, trashed) = trash_items(&[a.clone(), folder.clone(), t.join("home")], &trash, &mut env);
        assert_eq!(trashed.len(), 2);
        assert_eq!(r.failed.len(), 1, "the home folder isn't trashed");
        assert!(!a.exists() && !folder.exists());
        // Restore, with the folders on the way gone and a new a.txt there.
        fs::remove_dir(t.join("home/docs")).unwrap();
        t.file("home/docs/a.txt", "newer a");
        let entries = trash.list();
        let r = restore(&entries, &trash, &mut Env::new(&control, &mut asker, &mut ()));
        assert!(r.is_clean(), "{r:?}");
        assert_eq!(read(t.join("home/docs/a.txt")), "newer a");
        assert_eq!(read(t.join("home/docs/a 2.txt")), "a", "kept both");
        assert_tree(&folder);
        assert!(trash.list().is_empty());
        assert_eq!(fs::read_dir(t.join("data/Trash/info")).unwrap().count(), 0);
        // Erase refuses what isn't in a can, and empties what is.
        trash_items(std::slice::from_ref(&folder), &trash, &mut Env::new(&control, &mut asker, &mut ()));
        let mut fake = trash.list()[0].clone();
        fake.file = t.join("home/docs/a.txt");
        fake.name = "a.txt".into();
        let r = erase(&[fake], &trash, &mut Env::new(&control, &mut asker, &mut ()));
        assert_eq!(r.failed.len(), 1);
        assert!(t.join("home/docs/a.txt").exists());
        t.file("data/Trash/info/orphan.trashinfo", "[Trash Info]\nPath=/x\n");
        let r = empty_trash(&trash, &mut Env::new(&control, &mut asker, &mut ()));
        assert!(r.is_clean(), "{r:?}");
        assert!(trash.is_empty());
        assert_eq!(fs::read_dir(t.join("data/Trash/info")).unwrap().count(), 0);
    }
}

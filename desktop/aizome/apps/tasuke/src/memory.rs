//! What Tasuke remembers, as the window shows it and lets it be changed:
//! notes and working state edited where they're listed, its tables opened a
//! row at a time, and each backup told apart by what's in it and what has
//! changed since.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aizome_kit::prelude::*;
use aizome_kit::{EditorAction, EditorContent, Selection};

use crate::app::{Backend, MemoryUndo, Msg, Note, Page, ProjectItem, SnapshotItem, StateItem, TableItem, Tasuke};
use crate::time::capital;
use crate::transcript::Millis;

/// The most characters a note has, and a piece of working state.
pub const NOTE: usize = 500;
pub const STATE: usize = 400;
/// How many rows of a table are read at once.
pub const ROWS: usize = 500;

/// All a memory holds: in a backup, or now.
#[derive(Clone, Debug, Default)]
pub struct Contents {
    pub notes: Vec<Note>,
    pub states: Vec<StateItem>,
    pub projects: Vec<ProjectItem>,
    /// With a figure that's the same for the same rows.
    pub tables: Vec<(TableItem, u64)>,
}

/// What's read of the backups at once: each one's contents, and the figures
/// of the tables as they are now.
#[derive(Clone, Debug, Default)]
pub struct BackupsRead {
    pub backups: Vec<(String, Result<Arc<Contents>, String>)>,
    pub tables: HashMap<String, u64>,
}

/// One value in a table.
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl Cell {
    /// As it's shown, on one line or several.
    pub fn words(&self) -> String {
        match self {
            Cell::Null => String::new(),
            Cell::Integer(i) => i.to_string(),
            Cell::Real(f) => f.to_string(),
            Cell::Text(t) => t.clone(),
            Cell::Blob(b) => format!("{} bytes", b.len()),
        }
    }

    /// This value after `words` were written over it: still a number if it
    /// was one and they are; nothing if a number was cleared. A column of
    /// numbers makes its own of words written in an empty place.
    pub fn rewritten(&self, words: &str) -> Cell {
        let number = || {
            let w = words.trim();
            w.parse().map(Cell::Integer).ok().or_else(|| w.parse().map(Cell::Real).ok())
        };
        match self {
            _ if self.words() == words => self.clone(),
            Cell::Null | Cell::Integer(_) | Cell::Real(_) if words.trim().is_empty() => Cell::Null,
            Cell::Integer(_) | Cell::Real(_) => number().unwrap_or_else(|| Cell::Text(words.to_owned())),
            _ => Cell::Text(words.to_owned()),
        }
    }
}

/// A row of a table, as many cells as the table has columns.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: Option<i64>,
    pub cells: Vec<Cell>,
}

/// Rows of a table as they were read.
#[derive(Clone, Debug, PartialEq)]
pub struct Rows {
    pub table: TableItem,
    pub rows: Vec<Row>,
    /// How many have the words searched for; `rows` may be the first of them.
    pub found: u64,
    /// Whether a row can be changed.
    pub editable: bool,
    /// The column that's the row's own number, which isn't for changing.
    pub number: Option<usize>,
}

// What's different.

/// The things of one kind, by what has become of them between a backup and
/// now.
#[derive(Debug)]
pub struct Became<'a, T> {
    /// In the backup, and not here any more.
    pub gone: Vec<&'a T>,
    /// In both: as it was, and as it is.
    pub changed: Vec<(&'a T, &'a T)>,
    /// Only here now.
    pub added: Vec<&'a T>,
    pub same: Vec<&'a T>,
}

impl<T> Became<'_, T> {
    fn differing(&self) -> usize {
        self.gone.len() + self.changed.len() + self.added.len()
    }
}

/// Pair what was with what is by `key`, and tell the pairs apart by `same`.
fn became<'a, T, K: std::hash::Hash + Eq>(
    then: impl Iterator<Item = &'a T>,
    now: impl Iterator<Item = &'a T>,
    key: impl Fn(&'a T) -> K,
    same: impl Fn(&T, &T) -> bool,
) -> Became<'a, T> {
    let mut out = Became { gone: Vec::new(), changed: Vec::new(), added: Vec::new(), same: Vec::new() };
    let now: Vec<&T> = now.collect();
    let mut here: HashMap<K, &T> = now.iter().map(|t| (key(t), *t)).collect();
    for t in then {
        match here.remove(&key(t)) {
            Some(n) if same(t, n) => out.same.push(t),
            Some(n) => out.changed.push((t, n)),
            None => out.gone.push(t),
        }
    }
    out.added = now.into_iter().filter(|t| here.contains_key(&key(t))).collect();
    out
}

/// What has changed between a backup and now.
#[derive(Debug)]
pub struct Difference<'a> {
    pub notes: Became<'a, Note>,
    pub states: Became<'a, StateItem>,
    pub projects: Became<'a, ProjectItem>,
    pub tables: Became<'a, TableItem>,
}

/// The memory as it is, to hold a backup up against.
#[derive(Clone, Copy)]
pub struct Now<'a> {
    pub notes: &'a [Note],
    pub states: &'a [StateItem],
    pub projects: &'a [ProjectItem],
    pub tables: &'a [TableItem],
    /// The figure of a table's rows, where it's known.
    pub figures: &'a HashMap<String, u64>,
}

/// Whether a note says the same: which conversations it came up in isn't
/// something a person wrote.
fn same_note(a: &Note, b: &Note) -> bool {
    (&a.text, &a.category, &a.tags, a.pinned, a.global, &a.projects)
        == (&b.text, &b.category, &b.tags, b.pinned, b.global, &b.projects)
}

fn same_project(a: &ProjectItem, b: &ProjectItem) -> bool {
    a.name == b.name
        && a.description == b.description
        && a.paths.iter().map(|p| &p.path).eq(b.paths.iter().map(|p| &p.path))
}

impl<'a> Difference<'a> {
    pub fn new(then: &'a Contents, now: Now<'a>) -> Difference<'a> {
        // An id is used again once the last note is forgotten, so the same
        // note is one with the same id made at the same time.
        let mut notes = became(then.notes.iter(), now.notes.iter(), |n| (n.id.as_str(), n.created), same_note);
        // One forgotten and noted again is the same too, whatever its id.
        if !notes.gone.is_empty() && !notes.added.is_empty() {
            let mut again: HashMap<&str, &Note> = notes.added.iter().map(|n| (n.text.as_str(), *n)).collect();
            let mut found: HashSet<(&str, Millis)> = HashSet::new();
            notes.gone.retain(|then| match again.remove(then.text.as_str()) {
                Some(n) => {
                    found.insert((&n.id, n.created));
                    if same_note(then, n) { notes.same.push(then) } else { notes.changed.push((then, n)) }
                    false
                }
                None => true,
            });
            notes.added.retain(|n| !found.contains(&(n.id.as_str(), n.created)));
        }
        let figures: HashMap<&str, u64> = then.tables.iter().map(|(t, d)| (t.name.as_str(), *d)).collect();
        let same_table = |a: &TableItem, b: &TableItem| {
            let figure = now.figures.get(&b.name).is_none_or(|d| figures.get(a.name.as_str()) == Some(d));
            a == b && figure
        };
        Difference {
            notes,
            states: became(
                then.states.iter(),
                now.states.iter(),
                |s| (s.scope.as_str(), s.key.as_str()),
                |a, b| a.value == b.value,
            ),
            projects: became(then.projects.iter(), now.projects.iter(), |p| p.id.as_str(), same_project),
            tables: became(then.tables.iter().map(|(t, _)| t), now.tables.iter(), |t| t.name.as_str(), same_table),
        }
    }

    pub fn is_none(&self) -> bool {
        self.notes.differing() + self.states.differing() + self.projects.differing() + self.tables.differing() == 0
    }

    /// What has happened since, in a few words: "noted “Prefers the Day
    /// theme”, forgot “Uses fish”", or how many of each when there's more
    /// than can be said.
    pub fn since(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        let n = &self.notes;
        if n.differing() <= 2 {
            let quoted = |verb: &str, n: &Note| format!("{verb} “{}”", clip(&n.text, 52));
            out.extend(n.added.iter().map(|n| quoted("noted", n)));
            out.extend(n.gone.iter().map(|n| quoted("forgot", n)));
            out.extend(n.changed.iter().map(|(_, n)| quoted("changed", n)));
        } else {
            for (count, what) in [(n.added.len(), "added"), (n.gone.len(), "forgotten"), (n.changed.len(), "changed")] {
                if count > 0 {
                    let noun = if out.is_empty() { if count == 1 { " note" } else { " notes" } } else { "" };
                    out.push(format!("{count}{noun} {what}"));
                }
            }
        }
        fn named<T>(
            out: &mut Vec<String>,
            b: &Became<'_, T>,
            name: impl Fn(&T) -> String,
            many: &str,
            verbs: [&str; 3],
        ) {
            if b.differing() > 2 {
                out.push(format!("{} {many} changed", b.differing()));
                return;
            }
            out.extend(b.added.iter().map(|t| format!("{} {}", name(t), verbs[0])));
            out.extend(b.gone.iter().map(|t| format!("{} {}", name(t), verbs[1])));
            out.extend(b.changed.iter().map(|(_, t)| format!("{} {}", name(t), verbs[2])));
        }
        named(&mut out, &self.states, |s| format!("“{}”", s.key), "things under way", ["started", "cleared", "changed"]);
        named(&mut out, &self.tables, |t| format!("table {}", t.name), "tables", ["made", "deleted", "changed"]);
        named(&mut out, &self.projects, |p| format!("project {}", p.name), "projects", ["added", "removed", "changed"]);
        out.join(", ")
    }
}

/// "1 note", "12 notes".
pub fn counted(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

/// The first `most` characters, at a word's end, with a mark if there's more.
pub fn clip(words: &str, most: usize) -> String {
    if words.chars().count() <= most {
        return words.trim_end_matches('.').to_owned();
    }
    let cut: String = words.chars().take(most).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{}…", cut.trim_end_matches([',', '.', ';', ':', ' ']))
}

impl Contents {
    /// "12 notes, 1 thing under way, 2 tables".
    pub fn holds(&self) -> String {
        let parts: Vec<String> = [
            (self.notes.len(), "note", "notes"),
            (self.states.len(), "thing under way", "things under way"),
            (self.tables.len(), "table", "tables"),
            (self.projects.len(), "project", "projects"),
        ]
        .into_iter()
        .filter(|(n, ..)| *n > 0)
        .map(|(n, one, many)| counted(n, one, many))
        .collect();
        if parts.is_empty() { "Nothing in it".to_owned() } else { parts.join(", ") }
    }
}

// The backups.

/// The memory as it was for a while: backups made one after another with the
/// same in them are one, and so are the copies of one kept as the hourly, the
/// daily and the weekly.
#[derive(Clone, Debug, PartialEq)]
pub struct Moment {
    /// The newest of its files: the one that's read and gone back to.
    pub file: String,
    /// When the newest was made, and the first with the same in it.
    pub at: Millis,
    pub since: Millis,
    /// What it was kept for, where that says something.
    pub why: Option<&'static str>,
    pub bytes: u64,
    pub state: MomentState,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MomentState {
    Reading,
    Unreadable(String),
    /// What's in it, and what has happened since (nothing: it's the same as
    /// now).
    Read { holds: String, since: Option<String> },
}

impl Moment {
    pub fn is_now(&self) -> bool {
        matches!(self.state, MomentState::Read { since: None, .. })
    }
}

/// Why a backup was made, when it wasn't just time for one.
fn why(s: &SnapshotItem) -> Option<&'static str> {
    match (s.tier.as_str(), s.label.as_deref().unwrap_or_default()) {
        ("manual", _) => Some("Made by you"),
        ("safety", "pre-drop") => Some("Made before a table was deleted"),
        ("safety", "pre-restore") => Some("Made before going back to another"),
        ("safety", _) => Some("Made before Tasuke changed a table"),
        _ => None,
    }
}

/// The backups as the moments they are, newest first.
fn moments(
    snapshots: &[SnapshotItem],
    read: &HashMap<String, Result<Arc<Contents>, String>>,
    now: Now<'_>,
) -> Vec<Moment> {
    let mut out: Vec<Moment> = Vec::new();
    let contents = |file: &str| read.get(file).and_then(|r| r.as_ref().ok());
    for s in snapshots {
        let again = out.last_mut().filter(|m| match (contents(&m.file), contents(&s.filename)) {
            (Some(a), Some(b)) => {
                Arc::ptr_eq(a, b) || {
                    let figures = a.tables.iter().map(|(t, d)| (t.name.clone(), *d)).collect();
                    let tables: Vec<TableItem> = a.tables.iter().map(|(t, _)| t.clone()).collect();
                    let a = Now {
                        notes: &a.notes,
                        states: &a.states,
                        projects: &a.projects,
                        tables: &tables,
                        figures: &figures,
                    };
                    Difference::new(b, a).is_none()
                }
            }
            _ => m.since == s.created && m.bytes == s.bytes,
        });
        if let Some(m) = again {
            m.since = m.since.min(s.created);
            m.why = match (m.why, why(s)) {
                (Some("Made by you"), _) | (_, Some("Made by you")) => Some("Made by you"),
                (a, b) => a.or(b),
            };
            continue;
        }
        let state = match read.get(&s.filename) {
            None => MomentState::Reading,
            Some(Err(e)) => MomentState::Unreadable(e.clone()),
            Some(Ok(c)) => {
                let d = Difference::new(c, now);
                MomentState::Read { holds: c.holds(), since: (!d.is_none()).then(|| d.since()) }
            }
        };
        out.push(Moment {
            file: s.filename.clone(),
            at: s.created,
            since: s.created,
            why: why(s),
            bytes: s.bytes,
            state,
        });
    }
    out
}

// What's open.

/// What's being changed on the memory's page.
pub enum Edit {
    Note {
        id: String,
        text: EditorContent,
        kind: String,
        tags: String,
        pinned: bool,
        global: bool,
        projects: Vec<String>,
    },
    State {
        scope: String,
        key: String,
        text: EditorContent,
    },
}

impl Edit {
    fn text_mut(&mut self) -> &mut EditorContent {
        match self {
            Edit::Note { text, .. } | Edit::State { text, .. } => text,
        }
    }

    pub fn text(&self) -> &EditorContent {
        match self {
            Edit::Note { text, .. } | Edit::State { text, .. } => text,
        }
    }

    /// The most characters it may have.
    pub fn most(&self) -> usize {
        match self {
            Edit::Note { .. } => NOTE,
            Edit::State { .. } => STATE,
        }
    }

    /// Whether what's written can be kept.
    pub fn fits(&self) -> bool {
        let n = length(&self.text().text());
        n > 0 && n <= self.most()
    }
}

/// How many characters of `text` are kept: a run of spaces and new lines is
/// one space.
pub fn length(text: &str) -> usize {
    text.split_whitespace().map(|w| w.chars().count() + 1).sum::<usize>().saturating_sub(1)
}

/// A cell being written over.
pub enum Draft {
    Line(String),
    /// One with more than a line in it.
    Lines(EditorContent),
    /// Not for writing: what it is.
    Fixed(String),
}

impl Draft {
    fn new(c: &Cell) -> Draft {
        match c {
            Cell::Blob(_) => Draft::Fixed(c.words()),
            Cell::Text(t) if t.contains('\n') || t.chars().count() > 90 => Draft::Lines(EditorContent::new(t)),
            _ => Draft::Line(c.words()),
        }
    }

    fn rewrite(&self, c: &Cell) -> Cell {
        match self {
            Draft::Line(w) => c.rewritten(w),
            Draft::Lines(w) => c.rewritten(&w.text()),
            Draft::Fixed(_) => c.clone(),
        }
    }
}

/// A table that's open.
pub struct TableView {
    pub name: String,
    /// The backup it's in, if it isn't the one here now.
    pub backup: Option<String>,
    pub find: String,
    /// The column its rows go by, and whether ascending.
    pub sort: Option<(usize, bool)>,
    pub rows: Option<Result<Rows, String>>,
    /// The row chosen, and its cells as written over.
    pub chosen: Option<usize>,
    pub drafts: Vec<Draft>,
    /// Which reading of it is the latest asked for.
    asked: u64,
}

impl TableView {
    pub(crate) fn new(name: &str, backup: Option<&str>) -> TableView {
        TableView {
            name: name.to_owned(),
            backup: backup.map(str::to_owned),
            find: String::new(),
            sort: None,
            rows: None,
            chosen: None,
            drafts: Vec::new(),
            asked: 0,
        }
    }

    /// What was found, once it's read.
    pub fn found(&self) -> Option<&Rows> {
        self.rows.as_ref().and_then(|r| r.as_ref().ok())
    }

    pub(crate) fn choose(&mut self, row: Option<usize>) {
        let number = self.found().and_then(|f| f.number);
        let draft = |(i, c): (usize, &Cell)| if Some(i) == number { Draft::Fixed(c.words()) } else { Draft::new(c) };
        let cells = row
            .and_then(|i| self.found()?.rows.get(i))
            .map(|r| r.cells.iter().enumerate().map(draft).collect());
        self.chosen = row.filter(|_| cells.is_some());
        self.drafts = cells.unwrap_or_default();
    }

    /// Take the rows just read. The row chosen stays chosen, and what's been
    /// written in it stays written, if it's still as it was.
    fn take(&mut self, rows: Result<Rows, String>) {
        let was = self.chosen_row().cloned();
        self.rows = Some(rows);
        let found = self.found().map(|f| f.rows.as_slice()).unwrap_or_default();
        let at = was.as_ref().and_then(|w| found.iter().position(|r| r.id.is_some() && r.id == w.id));
        if at.is_some_and(|i| was.as_ref() == found.get(i)) {
            self.chosen = at;
        } else {
            self.choose(at);
        }
    }

    pub fn chosen_row(&self) -> Option<&Row> {
        self.found()?.rows.get(self.chosen?)
    }

    /// The chosen row as written over, if anything in it was.
    pub fn rewritten(&self) -> Option<Row> {
        let row = self.chosen_row()?;
        let cells: Vec<Cell> = row.cells.iter().zip(&self.drafts).map(|(c, d)| d.rewrite(c)).collect();
        (cells != row.cells).then_some(Row { id: row.id, cells })
    }
}

/// What of the memory is being looked at and changed.
#[derive(Default)]
pub struct Looking {
    pub edit: Option<Edit>,
    /// The backup whose page is shown.
    pub backup: Option<String>,
    pub table: Option<TableView>,
    /// The backups as moments, for the list.
    pub moments: Vec<Moment>,
    /// What's in each backup read so far. They never change.
    pub read: HashMap<String, Result<Arc<Contents>, String>>,
    pub figures: HashMap<String, u64>,
    /// Backups are being read, and have to be looked at again after.
    reading: bool,
    again: bool,
}

/// Something in a backup that can be brought back by itself.
#[derive(Clone, Debug)]
pub enum Kept {
    Note(Note),
    State(StateItem),
    Project(ProjectItem),
    Table(TableItem),
}

/// What a person does with what's remembered.
#[derive(Clone, Debug)]
pub enum Act {
    EditNote(String),
    /// A piece of working state, by scope and key.
    EditState(String, String),
    Write(EditorAction),
    Kind(String),
    Tags(String),
    Pin(bool),
    Save,
    Cancel,
    ClearState(String, String),
    // Backups.
    BackUp,
    BackupsRead(Box<BackupsRead>),
    OpenBackup(String),
    GoBackTo(String),
    BringBack(Box<Kept>),
    /// Show something a backup has where it's kept now.
    OpenNow(Box<Kept>),
    // Tables.
    /// A table's name, and the backup it's in.
    OpenTable(String, Option<String>),
    RowsRead(u64, Box<Result<Rows, String>>),
    FindRows(String),
    SortRows(usize, bool),
    ChooseRow(Option<usize>),
    WriteCell(usize, String),
    WriteLines(usize, EditorAction),
    SaveRow,
    PutRowRight,
    DeleteRow,
}

fn at_end(text: &str) -> EditorContent {
    let mut c = EditorContent::new(text);
    c.set_selection(Selection::caret(c.len_chars()));
    c
}

impl Tasuke {
    /// The memory as it is now.
    pub fn remembered(&self) -> Now<'_> {
        Now {
            notes: &self.notes,
            states: &self.states,
            projects: &self.projects,
            tables: &self.tables,
            figures: &self.looking.figures,
        }
    }

    /// Tell the backups apart again, after the memory or they changed.
    pub(crate) fn sum_up_backups(&mut self) {
        self.looking.moments = moments(&self.snapshots, &self.looking.read, self.remembered());
    }

    /// Read what's in the backups that haven't been, and what's in the tables
    /// as they are.
    pub(crate) fn look_at_backups(&mut self, cx: &mut Cx<Msg>) {
        self.looking.read.retain(|f, _| self.snapshots.iter().any(|s| s.filename == *f));
        #[cfg(feature = "live")]
        if let Backend::Live(env) = &self.backend {
            if self.looking.reading {
                self.looking.again = true;
            } else if !self.snapshots.is_empty() {
                self.looking.reading = true;
                let data = env.data.clone();
                let unread: Vec<String> = self
                    .snapshots
                    .iter()
                    .map(|s| s.filename.clone())
                    .filter(|f| !self.looking.read.contains_key(f))
                    .collect();
                cx.spawn(move || Msg::Memory(Act::BackupsRead(Box::new(crate::live::read_backups(&data, &unread)))));
            }
        }
        let _ = cx;
        self.sum_up_backups();
    }

    /// The moment whose page is shown.
    pub fn open_moment(&self) -> Option<&Moment> {
        let file = self.looking.backup.as_deref()?;
        self.looking.moments.iter().find(|m| m.file == file)
    }

    pub(crate) fn say(&mut self, words: impl Into<String>, undo: Option<MemoryUndo>) {
        self.memory_notice = Some(Ok(words.into()));
        self.memory_undo = undo;
    }

    /// Say what went wrong, or go on to `then`.
    fn or_say<T>(&mut self, r: Result<T, String>) -> Option<T> {
        match r {
            Ok(t) => Some(t),
            Err(e) => {
                self.memory_notice = Some(Err(capital(&e)));
                self.memory_undo = None;
                None
            }
        }
    }

    /// Do `live` to the memory on this computer, or `made_up` to a fixture's.
    fn change<T>(
        &mut self,
        cx: &mut Cx<Msg>,
        made_up: impl FnOnce(&mut Tasuke) -> T,
        #[cfg(feature = "live")] live: impl FnOnce(&crate::live::Env) -> Result<T, String>,
    ) -> Option<T> {
        let done = match &self.backend {
            Backend::Fixture => Ok(made_up(self)),
            #[cfg(feature = "live")]
            Backend::Live(env) => live(env),
        };
        let done = self.or_say(done);
        self.reload_notes(cx);
        done
    }

    /// Write `note` as it is here, over the one it was.
    fn put_note(&mut self, note: Note) {
        match self.notes.iter_mut().find(|n| n.id == note.id) {
            Some(n) => *n = note,
            None => {
                let at = self.notes.iter().position(|n| n.created > note.created).unwrap_or(self.notes.len());
                self.notes.insert(at, note);
            }
        }
    }

    pub(crate) fn put_note_back(&mut self, note: Note, cx: &mut Cx<Msg>) -> bool {
        let n = note.clone();
        self.change(
            cx,
            move |t| t.put_note(note),
            #[cfg(feature = "live")]
            move |env| crate::live::put_note_back(env, &n),
        )
        .is_some()
    }

    fn set_state(&mut self, s: StateItem, cx: &mut Cx<Msg>) -> bool {
        let item = s.clone();
        self.change(
            cx,
            move |t| match t.states.iter_mut().find(|h| (&h.scope, &h.key) == (&s.scope, &s.key)) {
                Some(h) => *h = s,
                None => t.states.push(s),
            },
            #[cfg(feature = "live")]
            move |env| crate::live::set_state(env, &item),
        )
        .is_some()
    }

    /// Undo the last thing done to the memory.
    pub(crate) fn undo_memory(&mut self, undo: MemoryUndo, cx: &mut Cx<Msg>) {
        match undo {
            MemoryUndo::Note(note) => {
                if self.put_note_back(note, cx) {
                    self.say("It's back as it was.", None);
                }
            }
            MemoryUndo::State(s) => {
                if self.set_state(s, cx) {
                    self.say("It's back as it was.", None);
                }
            }
            MemoryUndo::Table { table, snapshot } => {
                let name = table.name.clone();
                let done = self.change(
                    cx,
                    move |t| t.put_table(table),
                    #[cfg(feature = "live")]
                    move |env| crate::live::restore_snapshot(env, &snapshot).map(|_| ()),
                );
                if done.is_some() {
                    self.say(format!("The table {name} is back."), None);
                }
            }
            MemoryUndo::WentBack { snapshot, was } => {
                let done = self.change(
                    cx,
                    move |t| t.become_contents(&was),
                    #[cfg(feature = "live")]
                    move |env| crate::live::restore_snapshot(env, &snapshot).map(|_| ()),
                );
                if done.is_some() {
                    self.say("Everything is as it was before you went back.", None);
                }
            }
            MemoryUndo::Row { table, row, deleted } => {
                let (name, old) = (table.clone(), row.clone());
                let done = self.change(
                    cx,
                    move |t| t.put_row(&table, row, deleted),
                    #[cfg(feature = "live")]
                    move |env| crate::live::put_row_back(env, &name, &old, deleted),
                );
                if done.is_some() {
                    self.read_rows(cx);
                    self.say("The row is back as it was.", None);
                }
            }
        }
    }

    /// A fixture's table, in the list as it's said to be.
    fn put_table(&mut self, table: TableItem) {
        self.tables.retain(|t| t.name != table.name);
        self.tables.push(table);
    }

    /// A fixture's memory, made to be what a backup has.
    fn become_contents(&mut self, c: &Contents) {
        self.notes = c.notes.clone();
        self.states = c.states.clone();
        self.projects = c.projects.clone();
        self.tables = c.tables.iter().map(|(t, _)| t.clone()).collect();
        self.looking.figures = c.tables.iter().map(|(t, d)| (t.name.clone(), *d)).collect();
    }

    /// A fixture's row, put in the rows shown.
    fn put_row(&mut self, table: &str, row: Row, deleted: bool) {
        let Some(view) = self.looking.table.as_mut().filter(|v| v.name == table) else { return };
        let Some(Ok(mut found)) = view.rows.clone() else { return };
        if deleted {
            let at = found.rows.iter().position(|r| r.id > row.id).unwrap_or(found.rows.len());
            found.rows.insert(at, row);
            found.found += 1;
        } else if let Some(r) = found.rows.iter_mut().find(|r| r.id == row.id) {
            *r = row;
        }
        view.take(Ok(found));
    }

    /// Read the open table's rows again, as it's searched and sorted.
    fn read_rows(&mut self, cx: &mut Cx<Msg>) {
        let Some(view) = &mut self.looking.table else { return };
        view.asked += 1;
        match &self.backend {
            Backend::Fixture => {
                if view.rows.is_none() {
                    view.rows = Some(crate::fixture::rows(&view.name, view.backup.is_some()));
                }
            }
            #[cfg(feature = "live")]
            Backend::Live(env) => {
                let data = env.data.clone();
                let asked = view.asked;
                let sort = view.sort.and_then(|(c, up)| Some((view.found()?.table.columns.get(c)?.clone(), up)));
                let (name, backup, find) = (view.name.clone(), view.backup.clone(), view.find.clone());
                cx.spawn(move || {
                    let rows = crate::live::table_rows(&data, backup.as_deref(), &name, &find, sort, ROWS);
                    Msg::Memory(Act::RowsRead(asked, Box::new(rows)))
                });
            }
        }
        let _ = cx;
    }

    pub(crate) fn memory_act(&mut self, act: Act, cx: &mut Cx<Msg>) {
        match act {
            Act::EditNote(id) => {
                let Some(n) = self.notes.iter().find(|n| n.id == id) else { return };
                self.looking.edit = Some(Edit::Note {
                    text: at_end(&n.text),
                    kind: if n.category == "general" { String::new() } else { n.category.clone() },
                    tags: n.tags.join(" "),
                    pinned: n.pinned,
                    global: n.global,
                    projects: n.projects.clone(),
                    id,
                });
                cx.focus("memory-edit");
            }
            Act::EditState(scope, key) => {
                let Some(s) = self.states.iter().find(|s| s.scope == scope && s.key == key) else { return };
                self.looking.edit = Some(Edit::State { text: at_end(&s.value), scope, key });
                cx.focus("memory-edit");
            }
            Act::Write(a) => {
                if let Some(e) = &mut self.looking.edit {
                    e.text_mut().perform(a);
                }
            }
            Act::Kind(words) => {
                if let Some(Edit::Note { kind, .. }) = &mut self.looking.edit {
                    *kind = words;
                }
            }
            Act::Tags(words) => {
                if let Some(Edit::Note { tags, .. }) = &mut self.looking.edit {
                    *tags = words;
                }
            }
            Act::Pin(on) => {
                if let Some(Edit::Note { pinned, .. }) = &mut self.looking.edit {
                    *pinned = on;
                }
            }
            Act::Cancel => self.looking.edit = None,
            Act::Save => {
                if self.looking.edit.as_ref().is_some_and(Edit::fits) {
                    let edit = self.looking.edit.take().expect("just seen");
                    self.save_edit(edit, cx);
                }
            }
            Act::ClearState(scope, key) => {
                let Some(old) = self.states.iter().find(|s| s.scope == scope && s.key == key).cloned() else { return };
                if matches!(&self.looking.edit, Some(Edit::State { key: k, .. }) if *k == key) {
                    self.looking.edit = None;
                }
                let words = format!("Cleared “{key}”.");
                let (s, k) = (scope.clone(), key.clone());
                let done = self.change(
                    cx,
                    move |t| t.states.retain(|h| !(h.scope == s && h.key == k)),
                    #[cfg(feature = "live")]
                    move |env| crate::live::clear_state(env, &scope, &key),
                );
                if done.is_some() {
                    self.say(words, Some(MemoryUndo::State(old)));
                }
            }
            Act::BackUp => {
                let done = self.change(
                    cx,
                    |t| {
                        let file = format!("manual-{}.db", t.snapshots.len() + 1);
                        let now = t.now();
                        let item = SnapshotItem {
                            filename: file.clone(),
                            tier: "manual".into(),
                            created: now,
                            label: None,
                            bytes: 96 * 1024,
                        };
                        t.snapshots.insert(0, item);
                        let held = t.contents();
                        t.looking.read.insert(file, Ok(Arc::new(held)));
                    },
                    #[cfg(feature = "live")]
                    |env| crate::live::save_snapshot(env).map(|_| ()),
                );
                if done.is_some() {
                    self.say("Backed up.", None);
                }
            }
            Act::BackupsRead(got) => {
                self.looking.reading = false;
                self.looking.read.extend(got.backups);
                self.looking.figures = got.tables;
                if std::mem::take(&mut self.looking.again) {
                    self.look_at_backups(cx);
                } else {
                    self.sum_up_backups();
                }
            }
            Act::OpenBackup(file) => {
                (self.memory_notice, self.memory_undo) = (None, None);
                self.looking.backup = Some(file);
                self.folds.remove("backup-same");
                self.page = Page::Backup;
            }
            Act::OpenNow(k) => {
                let page = if matches!(*k, Kept::Project(_)) { Page::Projects } else { Page::Memory };
                self.update(Msg::Show(page), cx);
                match *k {
                    Kept::Note(n) => {
                        // Whatever is being searched for mustn't hide it.
                        self.memory_search.clear();
                        self.memory_scope_filter = None;
                        self.memory_act(Act::EditNote(n.id), cx);
                    }
                    Kept::State(s) => self.memory_act(Act::EditState(s.scope, s.key), cx),
                    // Found by its name among many.
                    Kept::Project(p) => {
                        self.project_filter = if self.projects.len() > 3 { p.name } else { String::new() };
                    }
                    Kept::Table(t) => self.memory_act(Act::OpenTable(t.name, None), cx),
                }
            }
            Act::GoBackTo(file) => {
                let Some(moment) = self.looking.moments.iter().find(|m| m.file == file) else { return };
                let words = format!("Went back to {}.", self.clock().moment(moment.at));
                let then = self.looking.read.get(&file).and_then(|r| r.as_ref().ok()).cloned();
                let was = Box::new(self.contents());
                let done = self.change(
                    cx,
                    move |t| {
                        if let Some(c) = then {
                            t.become_contents(&c);
                        }
                        String::new()
                    },
                    #[cfg(feature = "live")]
                    move |env| crate::live::restore_snapshot(env, &file),
                );
                if let Some(snapshot) = done {
                    self.looking.edit = None;
                    self.page = Page::Memory;
                    self.say(words, Some(MemoryUndo::WentBack { snapshot, was }));
                }
            }
            Act::BringBack(kept) => {
                let words = match &*kept {
                    Kept::Note(n) => format!("Brought back “{}”.", clip(&n.text, 60)),
                    Kept::State(s) => format!("Brought back “{}”.", s.key),
                    Kept::Project(p) => format!("Brought back the project {}.", p.name),
                    Kept::Table(t) => format!("Brought back the table {}.", t.name),
                };
                // Written over something here, that can be undone.
                let mut undo = match &*kept {
                    Kept::Note(n) => self.notes.iter().find(|h| h.id == n.id).cloned().map(MemoryUndo::Note),
                    Kept::State(s) => {
                        let here = |h: &&StateItem| (&h.scope, &h.key) == (&s.scope, &s.key);
                        self.states.iter().find(here).cloned().map(MemoryUndo::State)
                    }
                    Kept::Project(_) | Kept::Table(_) => None,
                };
                let done = match *kept {
                    Kept::Note(n) => self.put_note_back(n, cx),
                    Kept::State(s) => self.set_state(s, cx),
                    Kept::Project(p) => {
                        let item = p.clone();
                        self.change(
                            cx,
                            move |t| match t.projects.iter_mut().find(|h| h.id == p.id) {
                                Some(h) => *h = p,
                                None => t.projects.push(p),
                            },
                            #[cfg(feature = "live")]
                            move |env| {
                                let paths: Vec<String> = item.paths.iter().map(|p| p.path.clone()).collect();
                                crate::live::put_project_back(env, &item.id, &item.name, &paths, &item.description)
                            },
                        )
                        .is_some()
                    }
                    Kept::Table(t) => {
                        let here = self.tables.iter().find(|h| h.name == t.name).cloned();
                        #[cfg(feature = "live")]
                        let (backup, name) = (self.looking.backup.clone().unwrap_or_default(), t.name.clone());
                        let figure = self.looking.backup.as_ref().and_then(|f| self.looking.read.get(f)?.as_ref().ok());
                        let figure = figure.and_then(|c| c.tables.iter().find(|(h, _)| h.name == t.name)).map(|(_, d)| *d);
                        let done = self.change(
                            cx,
                            move |m| {
                                m.looking.figures.extend(figure.map(|d| (t.name.clone(), d)));
                                m.put_table(t);
                                m.sum_up_backups();
                                String::new()
                            },
                            #[cfg(feature = "live")]
                            move |env| crate::live::bring_back_table(env, &backup, &name),
                        );
                        let kept = done.clone();
                        undo = here.zip(kept).map(|(table, snapshot)| MemoryUndo::Table { table, snapshot });
                        done.is_some()
                    }
                };
                if done {
                    self.say(words, undo);
                }
            }
            Act::OpenTable(name, backup) => {
                (self.memory_notice, self.memory_undo) = (None, None);
                self.looking.table = Some(TableView::new(&name, backup.as_deref()));
                self.page = Page::Table;
                self.read_rows(cx);
            }
            Act::RowsRead(asked, rows) => {
                if let Some(view) = self.looking.table.as_mut().filter(|v| v.asked == asked) {
                    view.take(*rows);
                }
            }
            Act::FindRows(words) => {
                if let Some(view) = &mut self.looking.table {
                    view.find = words;
                    self.read_rows(cx);
                }
            }
            Act::SortRows(column, ascending) => {
                if let Some(view) = &mut self.looking.table {
                    view.sort = Some((column, ascending));
                    self.read_rows(cx);
                }
            }
            Act::ChooseRow(row) => {
                if let Some(view) = &mut self.looking.table {
                    view.choose(row);
                }
            }
            Act::PutRowRight => {
                if let Some(view) = &mut self.looking.table {
                    view.choose(view.chosen);
                }
            }
            Act::WriteCell(i, words) => {
                if let Some(Draft::Line(w)) = self.looking.table.as_mut().and_then(|v| v.drafts.get_mut(i)) {
                    *w = words;
                }
            }
            Act::WriteLines(i, a) => {
                if let Some(Draft::Lines(w)) = self.looking.table.as_mut().and_then(|v| v.drafts.get_mut(i)) {
                    w.perform(a);
                }
            }
            Act::SaveRow => {
                let Some(view) = &self.looking.table else { return };
                let (Some(old), Some(new), Some(found)) = (view.chosen_row().cloned(), view.rewritten(), view.found())
                else {
                    return;
                };
                let table = view.name.clone();
                let changes: Vec<(String, Cell)> = found
                    .table
                    .columns
                    .iter()
                    .zip(&old.cells)
                    .zip(&new.cells)
                    .filter(|((_, a), b)| a != b)
                    .map(|((c, _), b)| (c.clone(), b.clone()))
                    .collect();
                let (name, id) = (table.clone(), new.id);
                let done = self.change(
                    cx,
                    {
                        let table = table.clone();
                        move |t| t.put_row(&table, new, false)
                    },
                    #[cfg(feature = "live")]
                    move |env| crate::live::edit_row(env, &name, id, &changes),
                );
                if done.is_some() {
                    self.read_rows(cx);
                    self.say("Changed the row.", Some(MemoryUndo::Row { table, row: old, deleted: false }));
                }
            }
            Act::DeleteRow => {
                let Some(view) = &self.looking.table else { return };
                let Some(old) = view.chosen_row().cloned() else { return };
                let table = view.name.clone();
                let (name, id) = (table.clone(), old.id);
                let done = self.change(
                    cx,
                    move |t| {
                        if let Some(Ok(found)) = t.looking.table.as_mut().and_then(|v| v.rows.as_mut()) {
                            found.rows.retain(|r| r.id != id);
                            found.found = found.found.saturating_sub(1);
                        }
                    },
                    #[cfg(feature = "live")]
                    move |env| crate::live::delete_row(env, &name, id),
                );
                if done.is_some() {
                    if let Some(view) = &mut self.looking.table {
                        view.choose(None);
                    }
                    self.read_rows(cx);
                    self.say("Deleted the row.", Some(MemoryUndo::Row { table, row: old, deleted: true }));
                }
            }
        }
    }

    fn save_edit(&mut self, edit: Edit, cx: &mut Cx<Msg>) {
        match edit {
            Edit::Note { id, text, kind, tags, pinned, global, projects } => {
                let Some(old) = self.notes.iter().find(|n| n.id == id).cloned() else { return };
                let mut new = Note {
                    text: text.text().split_whitespace().collect::<Vec<_>>().join(" "),
                    category: if kind.trim().is_empty() { "general".into() } else { kind.trim().to_lowercase() },
                    tags: tags
                        .split([' ', ',', '#'])
                        .filter(|t| !t.is_empty())
                        .map(str::to_lowercase)
                        .collect(),
                    pinned,
                    global,
                    projects,
                    ..old.clone()
                };
                new.tags.dedup();
                if new == old {
                    return;
                }
                let item = new.clone();
                let done = self.change(
                    cx,
                    move |t| t.put_note(new),
                    #[cfg(feature = "live")]
                    move |env| crate::live::edit_note(env, &item),
                );
                if done.is_some() {
                    self.say("Changed the note.", Some(MemoryUndo::Note(old)));
                }
            }
            Edit::State { scope, key, text } => {
                let Some(old) = self.states.iter().find(|s| s.scope == scope && s.key == key).cloned() else { return };
                let value = text.text().split_whitespace().collect::<Vec<_>>().join(" ");
                if value != old.value && self.set_state(StateItem { scope, key: key.clone(), value }, cx) {
                    self.say(format!("Changed “{key}”."), Some(MemoryUndo::State(old)));
                }
            }
        }
    }

    /// All that's here now.
    fn contents(&self) -> Contents {
        let figure = |t: &TableItem| self.looking.figures.get(&t.name).copied().unwrap_or_default();
        Contents {
            notes: self.notes.clone(),
            states: self.states.clone(),
            projects: self.projects.clone(),
            tables: self.tables.iter().map(|t| (t.clone(), figure(t))).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: &str, created: Millis, text: &str) -> Note {
        Note {
            id: id.into(),
            text: text.into(),
            created,
            category: "general".into(),
            tags: Vec::new(),
            pinned: false,
            global: true,
            projects: Vec::new(),
            sessions: Vec::new(),
        }
    }

    fn table(name: &str, row_count: u64) -> TableItem {
        TableItem { name: name.into(), kind: "table".into(), columns: vec!["a".into()], row_count }
    }

    fn snapshot(filename: &str, tier: &str, created: Millis) -> SnapshotItem {
        SnapshotItem { filename: filename.into(), tier: tier.into(), created, label: None, bytes: 9 }
    }

    fn now<'a>(c: &'a Contents, tables: &'a [TableItem], figures: &'a HashMap<String, u64>) -> Now<'a> {
        Now { notes: &c.notes, states: &c.states, projects: &c.projects, tables, figures }
    }

    #[test]
    fn what_became_of_each_note() {
        let then = Contents {
            notes: vec![note("m1", 1, "Stays."), note("m2", 2, "Goes"), note("m3", 3, "Uses fish"), note("m4", 4, "Again")],
            ..Contents::default()
        };
        // m2 was forgotten and its id used again; m4 was forgotten and noted anew.
        let is = Contents {
            notes: vec![note("m1", 1, "Stays."), note("m3", 3, "Uses zsh"), note("m2", 9, "New"), note("m5", 9, "Again")],
            ..Contents::default()
        };
        let none = HashMap::new();
        let d = Difference::new(&then, now(&is, &[], &none));
        let texts = |n: &[&Note]| n.iter().map(|n| n.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&d.notes.gone), ["Goes"]);
        assert_eq!(texts(&d.notes.added), ["New"]);
        assert_eq!(texts(&d.notes.same), ["Stays.", "Again"]);
        assert_eq!(d.notes.changed.iter().map(|(a, b)| (&*a.text, &*b.text)).collect::<Vec<_>>(), [("Uses fish", "Uses zsh")]);
        assert_eq!(d.since(), "1 note added, 1 forgotten, 1 changed");
        assert!(Difference::new(&then, now(&then, &[], &none)).is_none());
    }

    #[test]
    fn a_few_changes_are_named() {
        let state = |value: &str| StateItem { scope: "wow".into(), key: "zone".into(), value: value.into() };
        let then = Contents {
            notes: vec![note("m1", 1, "Uses fish as their shell.")],
            states: vec![state("Duskwood")],
            tables: vec![(table("quests", 2), 7), (table("old", 1), 1)],
            ..Contents::default()
        };
        let is = Contents { states: vec![state("Stranglethorn")], ..Contents::default() };
        let tables = [table("quests", 2)];
        // As many rows, with something else in them.
        let figures = HashMap::from([("quests".to_owned(), 8)]);
        let d = Difference::new(&then, now(&is, &tables, &figures));
        assert_eq!(
            d.since(),
            "forgot “Uses fish as their shell”, “zone” changed, table old deleted, table quests changed"
        );
        // Until what's in the tables is known, as many rows is the same.
        let unknown = HashMap::new();
        assert_eq!(Difference::new(&then, now(&is, &tables, &unknown)).tables.same.len(), 1);
        assert_eq!(then.holds(), "1 note, 1 thing under way, 2 tables");
        assert_eq!(Contents::default().holds(), "Nothing in it");
    }

    #[test]
    fn backups_with_the_same_in_them_are_one() {
        let of = |notes: Vec<Note>| Ok(Arc::new(Contents { notes, ..Contents::default() }));
        let (a, b) = (vec![note("m1", 1, "One")], vec![note("m1", 1, "One"), note("m2", 2, "Two")]);
        let mut snapshots = vec![
            snapshot("manual-5", "manual", 50),
            snapshot("recent-4", "recent", 40),
            snapshot("daily-3", "daily", 30),
            snapshot("hourly-3", "hourly", 30),
            snapshot("daily-2", "daily", 20),
        ];
        let read = HashMap::from([
            ("manual-5".to_owned(), of(b.clone())),
            ("recent-4".to_owned(), of(b.clone())),
            ("daily-3".to_owned(), of(a.clone())),
            ("hourly-3".to_owned(), of(a.clone())),
            ("daily-2".to_owned(), of(b.clone())),
        ]);
        let is = Contents { notes: b, ..Contents::default() };
        let none = HashMap::new();
        let m = moments(&snapshots, &read, now(&is, &[], &none));
        assert_eq!(m.iter().map(|m| (&*m.file, m.at, m.since)).collect::<Vec<_>>(), [
            ("manual-5", 50, 40),
            ("daily-3", 30, 30),
            ("daily-2", 20, 20)
        ]);
        assert_eq!(m.iter().map(Moment::is_now).collect::<Vec<_>>(), [true, false, true]);
        assert_eq!((m[0].why, m[1].why), (Some("Made by you"), None));
        assert_eq!(m[1].state, MomentState::Read { holds: "1 note".into(), since: Some("noted “Two”".into()) });

        // Before they're read, only copies made at the same time are.
        let m = moments(&snapshots, &HashMap::new(), now(&is, &[], &none));
        assert_eq!(m.len(), 4);
        assert!(m.iter().all(|m| m.state == MomentState::Reading));
        // One that can't be read is by itself.
        snapshots.truncate(1);
        let read = HashMap::from([("manual-5".to_owned(), Err("torn".to_owned()))]);
        let m = moments(&snapshots, &read, now(&is, &[], &none));
        assert_eq!(m[0].state, MomentState::Unreadable("torn".into()));
    }

    #[test]
    fn a_cell_stays_what_it_was() {
        assert_eq!(Cell::Integer(4).rewritten("42"), Cell::Integer(42));
        assert_eq!(Cell::Integer(4).rewritten(" 4.5 "), Cell::Real(4.5));
        assert_eq!(Cell::Integer(4).rewritten("four"), Cell::Text("four".into()));
        assert_eq!(Cell::Real(0.5).rewritten(""), Cell::Null);
        assert_eq!(Cell::Text("a".into()).rewritten("7"), Cell::Text("7".into()));
        assert_eq!(Cell::Text("a".into()).rewritten(""), Cell::Text(String::new()));
        assert_eq!(Cell::Null.rewritten(""), Cell::Null);
        assert_eq!(Cell::Null.rewritten("12"), Cell::Text("12".into()));
    }

    #[test]
    fn words_are_cut_at_a_word() {
        assert_eq!(clip("Uses fish as their shell.", 40), "Uses fish as their shell");
        assert_eq!(clip("Uses fish, as their shell.", 13), "Uses fish…");
        assert_eq!(length("  two\n words "), 9);
        assert_eq!(length("  "), 0);
    }
}

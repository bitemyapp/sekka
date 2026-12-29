//! Persistent SQLite + FTS5 memory store for Tasuke (`memory.db`).
//!
//! Stores:
//! - **Notes** (`notes` + `notes_fts` FTS5 index): durable facts, preferences,
//!   hardware details, and game/project notes searchable by BM25 full-text
//!   ranking (`recall_memory`). The person sees them in the Memory list and
//!   can change or remove any; the prompt frames them as notes, not instructions.
//! - **Working state** (`kv_state`): compact scoped key-value state (for
//!   example `scope = "wow"`, `key = "character"` or `"active_quests"`) that
//!   lets Jarvis track live context across sessions and dropped screenshots
//!   without duplicating notes.
//!
//! If a legacy `memory.toml` exists beside a new `memory.db`, its notes are
//! imported automatically with their original IDs and timestamps, and the old
//! file is renamed to `memory.toml.migrated`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::ids::{NoteId, Timestamp};
pub use crate::memory_look::{Cell, MemoryContents, TableContents, TableLook, TableRow, TableRows};
pub use crate::memory_sql::{
    AuditEntry, CustomTable, NoteHistoryEntry, SnapshotInfo, SnapshotTier, SqlClass, SqlExecResult, SqlQueryResult,
    StateHistoryEntry, is_protected_table,
};
use crate::{memory_look, memory_sql};
use crate::options::DataDir;
pub use crate::projects::{
    Project, expand_project_path, inspect_git_branch, inspect_git_repo_slug, normalize_project_id,
    project_context_block,
};

pub const MAX_NOTES: usize = 2000;
/// The most characters of notes + working state the system prompt carries.
pub const MAX_PROMPT_CHARS: usize = 4000;
pub const MAX_NOTE_CHARS: usize = 500;
pub const MAX_STATE_VALUE_CHARS: usize = 400;

const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: NoteId,
    pub text: String,
    pub created: Timestamp,
    #[serde(default = "default_category")]
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub access_count: u64,
    /// True when this memory is global (available across every session).
    #[serde(default = "default_global")]
    pub global: bool,
    /// Project slugs this memory is tagged with (may belong to multiple projects).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<String>,
    /// Session IDs this memory is tagged as relevant to (may span multiple sessions).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<String>,
}

/// What a person can change about a note.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NoteEdit {
    pub text: String,
    pub category: String,
    pub tags: Vec<String>,
    pub pinned: bool,
    pub global: bool,
    pub projects: Vec<String>,
}

impl Note {
    /// True when this note matches the active project or active session specifically.
    pub fn matches_context(&self, active_project: Option<&str>, active_session: Option<&str>) -> bool {
        let proj_hit = active_project.is_some_and(|p| self.projects.iter().any(|np| np == p));
        let sess_hit = active_session.is_some_and(|s| self.sessions.iter().any(|ns| ns == s));
        proj_hit || sess_hit
    }

    /// True when this note belongs in the prompt for `(active_project, active_session)`.
    pub fn is_relevant_to(&self, active_project: Option<&str>, active_session: Option<&str>) -> bool {
        self.global || self.matches_context(active_project, active_session)
    }
}

/// Scope filter for [`Memory::search_with`] and `recall_memory`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    /// Search across all notes (global + every project + every session).
    #[default]
    All,
    /// Search only global memories.
    Global,
    /// Search notes tagged with a specific project (or active project).
    Project,
    /// Search notes tagged with a specific session (or active session).
    Session,
    /// Search notes relevant to the active turn (global + active project + active session).
    Relevant,
}

impl MemoryScope {
    pub fn parse(raw: &str) -> Option<MemoryScope> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" | "any" | "*" => Some(MemoryScope::All),
            "global" => Some(MemoryScope::Global),
            "project" | "projects" => Some(MemoryScope::Project),
            "session" | "sessions" => Some(MemoryScope::Session),
            "relevant" | "current" => Some(MemoryScope::Relevant),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            MemoryScope::All => "all",
            MemoryScope::Global => "global",
            MemoryScope::Project => "project",
            MemoryScope::Session => "session",
            MemoryScope::Relevant => "relevant",
        }
    }
}

fn default_category() -> String {
    "general".into()
}

fn default_global() -> bool {
    true
}

/// One scoped working-state entry (e.g., `scope = "wow"`, `key = "character"`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateEntry {
    pub scope: String,
    pub key: String,
    pub value: String,
    pub updated: Timestamp,
}

#[derive(Debug)]
pub enum MemoryError {
    Io(std::io::Error),
    Db(rusqlite::Error),
    /// The file exists but isn't a valid SQLite memory database; left alone.
    Corrupt(String),
    Empty,
    TooLong {
        chars: usize,
    },
    Full,
    AlreadyExists(String),
    /// What was asked for (a row, a table) has gone since it was shown.
    NotThere(&'static str),
    /// Someone else has been using the memory for too long.
    Busy,
}

impl std::fmt::Display for MemoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MemoryError::Io(e) => write!(f, "{e}"),
            MemoryError::Db(e) => write!(f, "memory database error: {e}"),
            MemoryError::Corrupt(e) => write!(f, "the memory database can't be read: {e}"),
            MemoryError::Empty => write!(f, "the note is empty"),
            MemoryError::TooLong { chars } => {
                write!(f, "the note is {chars} characters; notes are at most {MAX_NOTE_CHARS}")
            }
            MemoryError::Full => write!(f, "memory is full ({MAX_NOTES} notes); forget one first"),
            MemoryError::AlreadyExists(id) => {
                write!(f, "a project named '@{id}' already exists — edit it instead or pick a different name")
            }
            MemoryError::NotThere(what) => write!(f, "{what} isn't there any more"),
            MemoryError::Busy => write!(f, "something else is using the memory; try again in a moment"),
        }
    }
}

impl std::error::Error for MemoryError {}

impl From<std::io::Error> for MemoryError {
    fn from(e: std::io::Error) -> Self {
        MemoryError::Io(e)
    }
}

impl From<rusqlite::Error> for MemoryError {
    fn from(e: rusqlite::Error) -> Self {
        MemoryError::Db(e)
    }
}

#[derive(Default, Deserialize)]
struct LegacyFile {
    #[serde(default, rename = "note")]
    notes: Vec<LegacyNote>,
}

#[derive(Deserialize)]
struct LegacyNote {
    id: NoteId,
    text: String,
    created: Timestamp,
}

#[derive(Debug)]
pub struct Memory {
    path: PathBuf,
    conn: Connection,
    notes: Vec<Note>,
    states: Vec<StateEntry>,
    projects: Vec<Project>,
    last_tier_check: Option<Instant>,
}

impl Memory {
    /// Open `$DATA_DIR/memory.db`, automatically migrating any legacy
    /// `memory.toml` on first run.
    pub fn load(dir: &DataDir) -> Result<Memory, MemoryError> {
        let db_path = dir.memory_db();
        let legacy_path = dir.memory_file();
        let existed = db_path.exists();
        let mut mem = Memory::load_from(&db_path)?;
        if !existed && mem.notes.is_empty() && legacy_path.is_file() {
            mem.import_legacy_toml(&legacy_path)?;
        }
        Ok(mem)
    }

    /// Open (or create) a SQLite memory store at `path`.
    pub fn load_from(path: impl Into<PathBuf>) -> Result<Memory, MemoryError> {
        let path = path.into();
        if path.exists() {
            let meta = std::fs::metadata(&path)?;
            if meta.len() > 0 {
                use std::io::Read;
                let mut f = std::fs::File::open(&path)?;
                let mut magic = [0u8; 16];
                let n = f.read(&mut magic)?;
                if n < 16 || &magic != SQLITE_MAGIC {
                    return Err(MemoryError::Corrupt("file is not a SQLite database".into()));
                }
            }
        } else if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let conn = Connection::open(&path).map_err(|e| MemoryError::Corrupt(e.to_string()))?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )
        .map_err(|e| MemoryError::Corrupt(e.to_string()))?;
        ensure_schema(&conn)?;

        let mut mem = Memory {
            path,
            conn,
            notes: Vec::new(),
            states: Vec::new(),
            projects: Vec::new(),
            last_tier_check: None,
        };
        mem.reload_cache()?;
        Ok(mem)
    }

    /// Directory holding automated GFS & pre-destructive SQLite snapshots.
    pub fn backup_dir(&self) -> PathBuf {
        self.path
            .parent()
            .map(|p| p.join("memory-backups"))
            .unwrap_or_else(|| PathBuf::from("memory-backups"))
    }

    fn maybe_snapshot_auto(&mut self) {
        if let Some(last) = self.last_tier_check
            && last.elapsed() < Duration::from_secs(5)
        {
            return;
        }
        self.last_tier_check = Some(Instant::now());
        let dir = self.backup_dir();
        if let Err(e) = memory_sql::maybe_snapshot_tiers(&self.conn, &dir, Timestamp::now()) {
            log::warn!("automatic memory snapshot failed: {e}");
        }
    }

    fn reload_cache(&mut self) -> Result<(), MemoryError> {
        self.notes = read_notes(&self.conn)?;
        self.states = read_states(&self.conn)?;
        self.projects = read_projects(&self.conn)?;
        Ok(())
    }

    fn import_legacy_toml(&mut self, legacy: &Path) -> Result<(), MemoryError> {
        let Ok(raw) = std::fs::read_to_string(legacy) else { return Ok(()) };
        let Ok(file) = toml::from_str::<LegacyFile>(&raw) else { return Ok(()) };
        let tx = self.conn.transaction()?;
        for n in file.notes {
            let text = normalize_whitespace(&n.text);
            if text.is_empty() {
                continue;
            }
            let ts = n.created.0 as i64;
            tx.execute(
                "INSERT OR IGNORE INTO notes (id, text, category, tags, pinned, created, updated, last_accessed, access_count)
                 VALUES (?1, ?2, 'general', '', 0, ?3, ?3, ?3, 0)",
                params![n.id.as_str(), text, ts],
            )?;
        }
        tx.commit()?;
        let migrated = legacy.with_extension("toml.migrated");
        let _ = std::fs::rename(legacy, migrated);
        self.reload_cache()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// All notes, oldest first.
    pub fn list(&self) -> &[Note] {
        &self.notes
    }

    /// All structured working-state entries.
    pub fn states(&self) -> &[StateEntry] {
        &self.states
    }

    /// All configured projects, most recently used first.
    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    /// Look up one project by slug (case-insensitive / normalized).
    pub fn project(&self, id: &str) -> Option<&Project> {
        let norm = normalize_project_id(id);
        self.projects.iter().find(|p| p.id == norm)
    }

    /// Monotonic timestamp for project MRU ordering even when multiple updates
    /// occur within the same wall-clock second.
    fn next_project_ts(&self) -> i64 {
        let now = Timestamp::now().0 as i64;
        let max_existing: i64 = self
            .conn
            .query_row("SELECT COALESCE(MAX(updated), 0) FROM projects", [], |r| r.get(0))
            .unwrap_or(0);
        if max_existing >= now && max_existing - now < 3600 {
            max_existing + 1
        } else {
            now
        }
    }

    /// Bump a project's `updated` timestamp so MRU selectors rank it first.
    pub fn touch_project(&mut self, id: &str) -> Result<bool, MemoryError> {
        let norm = normalize_project_id(id);
        if norm.is_empty() {
            return Ok(false);
        }
        let ts = self.next_project_ts();
        let changed = self.conn.execute(
            "UPDATE projects SET updated = ?1 WHERE id = ?2",
            params![ts, norm],
        )?;
        if changed > 0 {
            self.reload_cache()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Create a new project; fails with [`MemoryError::AlreadyExists`] if the
    /// slug is already taken so creating never silently wipes an existing project.
    pub fn create_project(
        &mut self,
        id: &str,
        name: &str,
        paths: &[PathBuf],
        description: &str,
    ) -> Result<Project, MemoryError> {
        let norm = normalize_project_id(if id.trim().is_empty() { name } else { id });
        if norm.is_empty() {
            return Err(MemoryError::Empty);
        }
        if self.project(&norm).is_some() {
            return Err(MemoryError::AlreadyExists(norm));
        }
        self.upsert_project(&norm, name, paths, description)
    }

    /// Update selected fields of an existing project without wiping omitted fields.
    pub fn update_project(
        &mut self,
        id: &str,
        name: Option<&str>,
        paths: Option<&[PathBuf]>,
        description: Option<&str>,
    ) -> Result<Project, MemoryError> {
        let existing = self
            .project(id)
            .cloned()
            .ok_or_else(|| MemoryError::Corrupt(format!("no project '@{id}'")))?;
        let new_name = name.unwrap_or(&existing.name);
        let new_paths = paths.unwrap_or(&existing.paths);
        let new_desc = description.unwrap_or(&existing.description);
        self.upsert_project(&existing.id, new_name, new_paths, new_desc)
    }

    /// Create or update a project with one or more workspace/repository paths.
    pub fn upsert_project(
        &mut self,
        id: &str,
        name: &str,
        paths: &[PathBuf],
        description: &str,
    ) -> Result<Project, MemoryError> {
        let norm = normalize_project_id(if id.trim().is_empty() { name } else { id });
        if norm.is_empty() {
            return Err(MemoryError::Empty);
        }
        let clean_name = normalize_whitespace(if name.trim().is_empty() { &norm } else { name });
        let clean_desc = normalize_whitespace(description);
        let mut clean_paths: Vec<PathBuf> = Vec::new();
        for p in paths {
            let expanded = expand_project_path(&p.to_string_lossy());
            if !expanded.as_os_str().is_empty() && !clean_paths.contains(&expanded) {
                clean_paths.push(expanded);
            }
        }
        let paths_json = serde_json::to_string(
            &clean_paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>(),
        )
        .unwrap_or_else(|_| "[]".into());
        let now = self.next_project_ts();
        self.conn.execute(
            "INSERT INTO projects (id, name, paths, description, created, updated)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT(id) DO UPDATE SET
                 name = excluded.name,
                 paths = excluded.paths,
                 description = excluded.description,
                 updated = excluded.updated",
            params![norm, clean_name, paths_json, clean_desc, now],
        )?;
        self.reload_cache()?;
        self.maybe_snapshot_auto();
        self.project(&norm).cloned().ok_or(MemoryError::Empty)
    }

    /// Append a directory/repository path to an existing project.
    pub fn add_project_path(&mut self, id: &str, path: PathBuf) -> Result<Project, MemoryError> {
        let existing = self
            .project(id)
            .cloned()
            .ok_or_else(|| MemoryError::Corrupt(format!("no project {id:?}")))?;
        let mut paths = existing.paths.clone();
        let expanded = expand_project_path(&path.to_string_lossy());
        if !expanded.as_os_str().is_empty() && !paths.contains(&expanded) {
            paths.push(expanded);
        }
        self.upsert_project(&existing.id, &existing.name, &paths, &existing.description)
    }

    /// Remove a directory/repository path from an existing project.
    pub fn remove_project_path(&mut self, id: &str, path: &Path) -> Result<Project, MemoryError> {
        let existing = self
            .project(id)
            .cloned()
            .ok_or_else(|| MemoryError::Corrupt(format!("no project {id:?}")))?;
        let target = expand_project_path(&path.to_string_lossy());
        let paths: Vec<PathBuf> = existing.paths.into_iter().filter(|p| p != &target).collect();
        self.upsert_project(&existing.id, &existing.name, &paths, &existing.description)
    }

    /// Remove a project definition. Notes tagged only with this project are
    /// promoted to global rather than deleted so no memory is ever orphaned.
    pub fn remove_project(&mut self, id: &str) -> Result<bool, MemoryError> {
        let norm = normalize_project_id(id);
        if norm.is_empty() {
            return Ok(false);
        }
        self.maybe_snapshot_auto();
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM note_projects WHERE project_id = ?1", params![norm])?;
        // Promote any scoped note that now has no remaining project or session links.
        tx.execute(
            "UPDATE notes SET scope = 'global'
             WHERE scope != 'global'
               AND NOT EXISTS (SELECT 1 FROM note_projects np WHERE np.note_id = notes.id)
               AND NOT EXISTS (SELECT 1 FROM note_sessions ns WHERE ns.note_id = notes.id)",
            [],
        )?;
        let deleted = tx.execute("DELETE FROM projects WHERE id = ?1", params![norm])?;
        tx.commit()?;
        if deleted > 0 {
            self.reload_cache()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn add(&mut self, text: &str) -> Result<NoteId, MemoryError> {
        self.add_with(text, "general", &[], false)
    }

    pub fn add_with(
        &mut self,
        text: &str,
        category: &str,
        tags: &[String],
        pinned: bool,
    ) -> Result<NoteId, MemoryError> {
        self.add_scoped(text, category, tags, pinned, Some(true), &[], &[])
    }

    /// Store a memory note with explicit global/project/session scoping.
    ///
    /// When `global` is `None`, the note defaults to global if neither
    /// `projects` nor `sessions` is supplied, and scoped otherwise. If a note
    /// with identical text already exists, the new project/session tags (and
    /// global promotion if requested) are merged onto it cleanly.
    #[allow(clippy::too_many_arguments)]
    pub fn add_scoped(
        &mut self,
        text: &str,
        category: &str,
        tags: &[String],
        pinned: bool,
        global: Option<bool>,
        projects: &[String],
        sessions: &[String],
    ) -> Result<NoteId, MemoryError> {
        let text = clean_note_text(text)?;
        let clean_projects = clean_project_list(projects);
        let clean_sessions = clean_session_list(sessions);
        let is_global = global.unwrap_or(clean_projects.is_empty() && clean_sessions.is_empty());

        if let Some(same) = self.notes.iter().find(|n| n.text == text).cloned() {
            let promote_global = if is_global && !same.global { Some(true) } else { None };
            if !clean_projects.is_empty() || !clean_sessions.is_empty() || promote_global.is_some() {
                let _ = self.tag_note(&same.id, &clean_projects, &[], &clean_sessions, &[], promote_global);
            }
            return Ok(same.id);
        }
        if self.notes.len() >= MAX_NOTES {
            return Err(MemoryError::Full);
        }
        let category = normalize_token(category, "general");
        let tags_str = clean_tags(tags).join(" ");
        let id = self.next_note_id();
        let now = Timestamp::now().0 as i64;
        let scope = if is_global { "global" } else { "scoped" };

        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO notes (id, text, category, tags, pinned, created, updated, last_accessed, access_count, scope)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?6, 0, ?7)",
            params![id.as_str(), text, category, tags_str, i64::from(pinned), now, scope],
        )?;
        for p in &clean_projects {
            tx.execute(
                "INSERT OR IGNORE INTO note_projects (note_id, project_id) VALUES (?1, ?2)",
                params![id.as_str(), p],
            )?;
        }
        for s in &clean_sessions {
            tx.execute(
                "INSERT OR IGNORE INTO note_sessions (note_id, session_id) VALUES (?1, ?2)",
                params![id.as_str(), s],
            )?;
        }
        tx.commit()?;
        self.reload_cache()?;
        self.maybe_snapshot_auto();
        Ok(id)
    }

    /// Add/remove project or session links on an existing note, or toggle its
    /// global visibility.
    pub fn tag_note(
        &mut self,
        id: &NoteId,
        add_projects: &[String],
        remove_projects: &[String],
        add_sessions: &[String],
        remove_sessions: &[String],
        set_global: Option<bool>,
    ) -> Result<Note, MemoryError> {
        if !self.notes.iter().any(|n| n.id == *id) {
            return Err(MemoryError::Corrupt(format!("there is no note {id}")));
        }
        let add_p = clean_project_list(add_projects);
        let rem_p = clean_project_list(remove_projects);
        let add_s = clean_session_list(add_sessions);
        let rem_s = clean_session_list(remove_sessions);
        let now = Timestamp::now().0 as i64;

        let tx = self.conn.transaction()?;
        for p in &add_p {
            tx.execute(
                "INSERT OR IGNORE INTO note_projects (note_id, project_id) VALUES (?1, ?2)",
                params![id.as_str(), p],
            )?;
        }
        for p in &rem_p {
            tx.execute(
                "DELETE FROM note_projects WHERE note_id = ?1 AND project_id = ?2",
                params![id.as_str(), p],
            )?;
        }
        for s in &add_s {
            tx.execute(
                "INSERT OR IGNORE INTO note_sessions (note_id, session_id) VALUES (?1, ?2)",
                params![id.as_str(), s],
            )?;
        }
        for s in &rem_s {
            tx.execute(
                "DELETE FROM note_sessions WHERE note_id = ?1 AND session_id = ?2",
                params![id.as_str(), s],
            )?;
        }
        if let Some(g) = set_global {
            let scope = if g { "global" } else { "scoped" };
            tx.execute("UPDATE notes SET scope = ?1, updated = ?2 WHERE id = ?3", params![scope, now, id.as_str()])?;
        } else {
            tx.execute("UPDATE notes SET updated = ?1 WHERE id = ?2", params![now, id.as_str()])?;
        }
        tx.commit()?;
        self.reload_cache()?;
        self.maybe_snapshot_auto();
        self.notes
            .iter()
            .find(|n| n.id == *id)
            .cloned()
            .ok_or_else(|| MemoryError::Corrupt(format!("there is no note {id}")))
    }

    /// Change a note in place: it keeps its id, when it was made and the
    /// conversations it's about, and how it was is kept in the history. A
    /// note for no project and no conversation is for everywhere, so none is
    /// left where nothing finds it.
    pub fn edit_note(&mut self, id: &NoteId, edit: &NoteEdit) -> Result<Note, MemoryError> {
        let old = self.notes.iter().find(|n| n.id == *id).cloned().ok_or(MemoryError::NotThere("the note"))?;
        let projects = clean_project_list(&edit.projects);
        let new = Note {
            text: clean_note_text(&edit.text)?,
            category: normalize_token(&edit.category, "general"),
            tags: clean_tags(&edit.tags),
            pinned: edit.pinned,
            global: edit.global || (projects.is_empty() && old.sessions.is_empty()),
            projects,
            ..old.clone()
        };
        if new != old {
            self.maybe_snapshot_auto();
            self.write_note(&new, true)?;
        }
        Ok(new)
    }

    /// Put a note back as it was: one that was forgotten, one that was
    /// edited, or one out of a backup. It keeps its id unless another note
    /// has taken that since, and when it was made.
    pub fn put_note_back(&mut self, note: &Note) -> Result<NoteId, MemoryError> {
        let mut note = Note { text: clean_note_text(&note.text)?, tags: clean_tags(&note.tags), ..note.clone() };
        let held = self.notes.iter().find(|n| n.id == note.id);
        let here = held.is_some_and(|n| n.created == note.created);
        if !here {
            if let Some(same) = self.notes.iter().find(|n| n.text == note.text) {
                return Ok(same.id.clone());
            }
            if self.notes.len() >= MAX_NOTES {
                return Err(MemoryError::Full);
            }
            if held.is_some() {
                note.id = self.next_note_id();
            }
        }
        if held.is_none_or(|n| *n != note) {
            self.write_note(&note, here)?;
        }
        Ok(note.id)
    }

    /// Write all of a note, over the one with its id if `over`, which goes to
    /// the history.
    fn write_note(&mut self, n: &Note, over: bool) -> Result<(), MemoryError> {
        let now = Timestamp::now().0 as i64;
        let id = n.id.as_str();
        let scope = if n.global { "global" } else { "scoped" };
        let tx = self.conn.transaction()?;
        if over {
            tx.execute(
                "INSERT INTO _tasuke_note_history (note_id, text, category, tags, pinned, created, archived_at, action)
                 SELECT id, text, category, tags, pinned, created, ?2, 'edited' FROM notes WHERE id = ?1",
                params![id, now],
            )?;
        }
        tx.execute(
            "INSERT INTO notes (id, text, category, tags, pinned, created, updated, last_accessed, access_count, scope)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
                 text = excluded.text,
                 category = excluded.category,
                 tags = excluded.tags,
                 pinned = excluded.pinned,
                 updated = excluded.updated,
                 scope = excluded.scope",
            params![
                id,
                n.text,
                n.category,
                n.tags.join(" "),
                i64::from(n.pinned),
                n.created.0 as i64,
                now,
                n.access_count as i64,
                scope
            ],
        )?;
        tx.execute("DELETE FROM note_projects WHERE note_id = ?1", params![id])?;
        for p in &n.projects {
            tx.execute("INSERT OR IGNORE INTO note_projects (note_id, project_id) VALUES (?1, ?2)", params![id, p])?;
        }
        tx.execute("DELETE FROM note_sessions WHERE note_id = ?1", params![id])?;
        for s in &n.sessions {
            tx.execute("INSERT OR IGNORE INTO note_sessions (note_id, session_id) VALUES (?1, ?2)", params![id, s])?;
        }
        tx.commit()?;
        self.reload_cache()?;
        self.maybe_snapshot_auto();
        Ok(())
    }

    fn next_note_id(&self) -> NoteId {
        let last = self.notes.iter().filter_map(|n| n.id.as_str().strip_prefix('m')?.parse::<u32>().ok()).max();
        NoteId::new(format!("m{}", last.map_or(1, |n| n + 1)))
    }

    /// Remove a note by id, archiving the deleted record in `_tasuke_note_history`
    /// so nothing is silently lost. Returns whether there was such a note.
    pub fn remove(&mut self, id: &NoteId) -> Result<bool, MemoryError> {
        let now = Timestamp::now().0 as i64;
        let existing: Option<(String, String, String, i64, i64)> = self
            .conn
            .query_row(
                "SELECT text, category, tags, pinned, created FROM notes WHERE id = ?1",
                params![id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((text, category, tags, pinned, created)) = existing else {
            return Ok(false);
        };
        // Ensure tiered backup baseline exists before removing.
        self.maybe_snapshot_auto();
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO _tasuke_note_history (note_id, text, category, tags, pinned, created, archived_at, action)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'deleted')",
            params![id.as_str(), text, category, tags, pinned, created, now],
        )?;
        let deleted = tx.execute("DELETE FROM notes WHERE id = ?1", params![id.as_str()])?;
        tx.commit()?;
        if deleted > 0 {
            self.reload_cache()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Full-text BM25 search across all notes (global + project + session),
    /// optionally scoped to `category`.
    pub fn search(
        &mut self,
        query: &str,
        category: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Note>, MemoryError> {
        self.search_with(query, category, MemoryScope::All, None, None, limit)
    }

    /// Full-text BM25 search across notes with scope/project/session filters.
    ///
    /// - `scope = All` (default): searches global + every project + every session.
    /// - `scope = Global`: only global memories.
    /// - `scope = Project`: notes tagged with `project`.
    /// - `scope = Session`: notes tagged with `session`.
    /// - `scope = Relevant`: global memories plus notes matching `project` or `session`.
    /// - Passing an empty or `"*"` query returns the newest matching notes for the active filter.
    pub fn search_with(
        &mut self,
        query: &str,
        category: Option<&str>,
        scope: MemoryScope,
        project: Option<&str>,
        session: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Note>, MemoryError> {
        let limit = limit.clamp(1, 50);
        let fetch_limit = (limit * 4).clamp(40, 200) as i64;
        let cat = category.map(|c| normalize_token(c, "")).filter(|c| !c.is_empty());
        let proj = project.map(normalize_project_id).filter(|p| !p.is_empty());
        let sess = session.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());

        let matches_filter = |n: &Note| -> bool {
            if let Some(c) = &cat
                && n.category != *c
            {
                return false;
            }
            match scope {
                MemoryScope::All => {
                    if let Some(p) = &proj
                        && !n.projects.iter().any(|np| np == p)
                    {
                        return false;
                    }
                    if let Some(s) = &sess
                        && !n.sessions.iter().any(|ns| ns == s)
                    {
                        return false;
                    }
                    true
                }
                MemoryScope::Global => {
                    n.global
                        && proj.as_ref().is_none_or(|p| n.projects.iter().any(|np| np == p))
                        && sess.as_ref().is_none_or(|s| n.sessions.iter().any(|ns| ns == s))
                }
                MemoryScope::Project => match &proj {
                    Some(p) => n.projects.iter().any(|np| np == p),
                    None => !n.projects.is_empty(),
                },
                MemoryScope::Session => match &sess {
                    Some(s) => n.sessions.iter().any(|ns| ns == s),
                    None => !n.sessions.is_empty(),
                },
                MemoryScope::Relevant => n.is_relevant_to(proj.as_deref(), sess.as_deref()),
            }
        };

        let trimmed = query.trim();
        let wildcard = trimmed.is_empty() || trimmed == "*";
        let by_id: HashMap<&str, &Note> = self.notes.iter().map(|n| (n.id.as_str(), n)).collect();

        let results: Vec<Note> = if wildcard {
            let mut matched: Vec<Note> = self.notes.iter().rev().filter(|n| matches_filter(n)).cloned().collect();
            matched.sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| b.created.0.cmp(&a.created.0)));
            matched.truncate(limit);
            matched
        } else {
            let fts_q = build_fts_query(trimmed);
            let mut ordered_ids: Vec<String> = Vec::new();
            if !fts_q.is_empty() {
                let mut stmt = self.conn.prepare(
                    "SELECT n.id
                     FROM notes_fts f
                     JOIN notes n ON n.rowid = f.rowid
                     WHERE notes_fts MATCH ?1
                     ORDER BY n.pinned DESC, bm25(notes_fts), n.updated DESC
                     LIMIT ?2",
                )?;
                if let Ok(rows) = stmt.query_map(params![fts_q, fetch_limit], |r| r.get::<_, String>(0)) {
                    ordered_ids = rows.filter_map(Result::ok).collect();
                }
            }
            let mut filtered: Vec<Note> = ordered_ids
                .iter()
                .filter_map(|id| by_id.get(id.as_str()).copied())
                .filter(|n| matches_filter(n))
                .take(limit)
                .cloned()
                .collect();

            if filtered.is_empty() {
                // Substring fallback matching text, tags, category, or project slugs.
                let needle = trimmed.to_ascii_lowercase();
                filtered = self
                    .notes
                    .iter()
                    .rev()
                    .filter(|n| matches_filter(n))
                    .filter(|n| {
                        n.text.to_ascii_lowercase().contains(&needle)
                            || n.category.to_ascii_lowercase().contains(&needle)
                            || n.tags.iter().any(|t| t.to_ascii_lowercase().contains(&needle))
                            || n.projects.iter().any(|p| p.contains(&needle))
                    })
                    .take(limit)
                    .cloned()
                    .collect();
                filtered.sort_by(|a, b| b.pinned.cmp(&a.pinned).then_with(|| b.created.0.cmp(&a.created.0)));
            }
            filtered
        };

        if !results.is_empty() {
            let now = Timestamp::now().0 as i64;
            let tx = self.conn.transaction()?;
            for n in &results {
                let _ = tx.execute(
                    "UPDATE notes SET last_accessed = ?1, access_count = access_count + 1 WHERE id = ?2",
                    params![now, n.id.as_str()],
                );
            }
            let _ = tx.commit();
            let _ = self.reload_cache();
        }
        Ok(results)
    }

    /// Upsert a scoped working-state key (e.g. `scope = "wow"`, `key = "character"`).
    /// Passing an empty `value` removes the key.
    pub fn set_state(&mut self, scope: &str, key: &str, value: &str) -> Result<bool, MemoryError> {
        let scope = normalize_token(scope, "");
        let key = normalize_token(key, "");
        if scope.is_empty() || key.is_empty() {
            return Err(MemoryError::Empty);
        }
        let value = normalize_whitespace(value);
        if value.is_empty() {
            return self.delete_state(&scope, &key);
        }
        let chars = value.chars().count();
        if chars > MAX_STATE_VALUE_CHARS {
            return Err(MemoryError::TooLong { chars });
        }
        let now = Timestamp::now().0 as i64;
        let previous: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM kv_state WHERE scope = ?1 AND key = ?2",
                params![scope, key],
                |r| r.get(0),
            )
            .optional()?;
        let tx = self.conn.transaction()?;
        if let Some(old) = previous
            && old != value
        {
            tx.execute(
                "INSERT INTO _tasuke_state_history (scope, key, old_value, new_value, changed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![scope, key, old, value, now],
            )?;
        }
        tx.execute(
            "INSERT INTO kv_state (scope, key, value, updated)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value, updated = excluded.updated",
            params![scope, key, value, now],
        )?;
        tx.commit()?;
        self.reload_cache()?;
        self.maybe_snapshot_auto();
        Ok(true)
    }

    pub fn get_state(&self, scope: &str, key: &str) -> Result<Option<String>, MemoryError> {
        let scope = normalize_token(scope, "");
        let key = normalize_token(key, "");
        Ok(self
            .conn
            .query_row("SELECT value FROM kv_state WHERE scope = ?1 AND key = ?2", params![scope, key], |r| r.get(0))
            .optional()?)
    }

    pub fn delete_state(&mut self, scope: &str, key: &str) -> Result<bool, MemoryError> {
        let scope = normalize_token(scope, "");
        let key = normalize_token(key, "");
        let previous: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM kv_state WHERE scope = ?1 AND key = ?2",
                params![scope, key],
                |r| r.get(0),
            )
            .optional()?;
        let Some(old) = previous else {
            return Ok(false);
        };
        self.maybe_snapshot_auto();
        let now = Timestamp::now().0 as i64;
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO _tasuke_state_history (scope, key, old_value, new_value, changed_at)
             VALUES (?1, ?2, ?3, NULL, ?4)",
            params![scope, key, old, now],
        )?;
        let n = tx.execute("DELETE FROM kv_state WHERE scope = ?1 AND key = ?2", params![scope, key])?;
        tx.commit()?;
        if n > 0 {
            self.reload_cache()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// List all agent-created tables, views, and FTS5 virtual tables.
    pub fn custom_tables(&self) -> Vec<CustomTable> {
        memory_sql::list_custom_tables(&self.conn).unwrap_or_default()
    }

    /// Classify a raw SQL batch via SQLite's compiler + authorizer without
    /// modifying `memory.db`.
    pub fn classify_sql(&self, sql: &str) -> SqlClass {
        memory_sql::classify_sql(&self.conn, sql)
    }

    /// Run a strictly read-only SQL query (supports joins, CTEs, FTS5, JSON1,
    /// and linear-time `REGEXP`).
    pub fn query_sql(&self, sql: &str, cancel: &AtomicBool) -> Result<SqlQueryResult, String> {
        memory_sql::query_sql(&self.path, sql, cancel)
    }

    /// Execute a sandboxed SQL write/schema batch inside a transaction with
    /// authorizer enforcement, blast-radius rollback, audit logging, and
    /// automatic pre-destructive + GFS snapshots.
    pub fn exec_sql(&mut self, sql: &str, allow_destructive: bool, cancel: &AtomicBool) -> Result<SqlExecResult, String> {
        let backup_dir = self.backup_dir();
        let res = memory_sql::exec_sql(&mut self.conn, &self.path, &backup_dir, sql, allow_destructive, cancel)?;
        let _ = self.reload_cache();
        Ok(res)
    }

    /// Drop one agent-created table or view (GUI/CLI action), saving a
    /// `Safety` snapshot immediately beforehand.
    pub fn drop_custom_table(&mut self, name: &str) -> Result<SnapshotInfo, MemoryError> {
        if is_protected_table(name) {
            return Err(MemoryError::Corrupt(format!("cannot drop protected table {name:?}")));
        }
        let kind: Option<String> = self
            .conn
            .query_row(
                "SELECT type FROM sqlite_master WHERE name = ?1 AND type IN ('table', 'view')",
                params![name],
                |r| r.get(0),
            )
            .optional()?;
        let Some(kind) = kind else {
            return Err(MemoryError::Corrupt(format!("no custom table or view named {name:?}")));
        };
        let snap = self.create_snapshot(SnapshotTier::Safety, Some("pre-drop"))?;
        let escaped = format!("\"{}\"", name.replace('"', "\"\""));
        let sql = if kind == "view" {
            format!("DROP VIEW {escaped}")
        } else {
            format!("DROP TABLE {escaped}")
        };
        self.conn.execute_batch(&sql)?;
        let _ = memory_sql::record_audit(&self.conn, "drop_custom_table", &sql, 0, Some(&snap.filename));
        self.reload_cache()?;
        Ok(snap)
    }

    /// List all stored snapshots across every retention tier, newest first.
    pub fn list_snapshots(&self) -> Vec<SnapshotInfo> {
        memory_sql::list_snapshots(&self.backup_dir())
    }

    /// Take an immediate SQLite online backup snapshot in `tier`.
    pub fn create_snapshot(&self, tier: SnapshotTier, label: Option<&str>) -> Result<SnapshotInfo, MemoryError> {
        self.create_snapshot_at(tier, label, Timestamp::now())
    }

    /// Take an immediate snapshot tagged with an explicit timestamp (useful for testing).
    pub fn create_snapshot_at(
        &self,
        tier: SnapshotTier,
        label: Option<&str>,
        now: Timestamp,
    ) -> Result<SnapshotInfo, MemoryError> {
        memory_sql::create_snapshot(&self.conn, &self.backup_dir(), tier, label, now)
    }

    /// Run periodic GFS tier evaluation at an explicit timestamp (useful for testing).
    pub fn maybe_snapshot_tiers_at(&self, now: Timestamp) -> Result<Vec<SnapshotInfo>, MemoryError> {
        memory_sql::maybe_snapshot_tiers(&self.conn, &self.backup_dir(), now)
    }

    /// Restore a snapshot by filename from `memory-backups/` into the live DB,
    /// automatically taking a `pre-restore` safety snapshot first.
    pub fn restore_snapshot(&mut self, filename: &str) -> Result<SnapshotInfo, MemoryError> {
        let backup_dir = self.backup_dir();
        let pre = memory_sql::restore_snapshot(&mut self.conn, &backup_dir, filename)?;
        // The backup may be older than some of the tables.
        ensure_schema(&self.conn)?;
        self.reload_cache()?;
        Ok(pre)
    }

    /// The tables Tasuke made, with a figure for what's in each to compare
    /// with a backup's.
    pub fn table_contents(&self) -> Result<Vec<TableContents>, MemoryError> {
        memory_look::tables(&memory_look::open_live(&self.path)?)
    }

    /// All that's in a backup, without touching it or the memory.
    pub fn backup_contents(&self, filename: &str) -> Result<MemoryContents, MemoryError> {
        let path = memory_look::backup_path(&self.backup_dir(), filename)?;
        memory_look::contents(&memory_look::open_backup(&path)?)
    }

    /// Put one table back as it is in a backup, and leave the rest alone.
    /// What's here is backed up first, and that backup given.
    pub fn bring_back_table(&mut self, filename: &str, table: &str) -> Result<SnapshotInfo, MemoryError> {
        let path = memory_look::backup_path(&self.backup_dir(), filename)?;
        // Opened first: the backup made of what's here may push this one out.
        let then = memory_look::open_backup(&path)?;
        let before = self.create_snapshot(SnapshotTier::Safety, Some("pre-restore"))?;
        memory_look::bring_back_table(&mut self.conn, &then, table)?;
        self.reload_cache()?;
        Ok(before)
    }

    /// Rows of a table Tasuke made, as it is or as it was in a backup.
    pub fn table_rows(&self, backup: Option<&str>, look: &TableLook) -> Result<TableRows, MemoryError> {
        let conn = match backup {
            Some(name) => memory_look::open_backup(&memory_look::backup_path(&self.backup_dir(), name)?)?,
            None => memory_look::open_live(&self.path)?,
        };
        memory_look::rows(&conn, look)
    }

    /// Change some columns of one row of a table Tasuke made.
    pub fn edit_row(&mut self, table: &str, row: i64, changes: &[(String, Cell)]) -> Result<(), MemoryError> {
        self.maybe_snapshot_auto();
        memory_look::edit_row(&mut self.conn, table, row, changes)
    }

    /// Delete one row of a table Tasuke made; [`Memory::put_row_back`] undoes it.
    pub fn delete_row(&mut self, table: &str, row: i64) -> Result<TableRow, MemoryError> {
        self.maybe_snapshot_auto();
        memory_look::delete_row(&mut self.conn, table, row)
    }

    pub fn put_row_back(&mut self, table: &str, row: &TableRow) -> Result<(), MemoryError> {
        memory_look::put_row_back(&mut self.conn, table, row)
    }

    /// Recent entries from `_tasuke_audit` (newest first).
    pub fn audit_log(&self, limit: usize) -> Result<Vec<AuditEntry>, MemoryError> {
        memory_sql::list_audit(&self.conn, limit)
    }

    /// Recent deleted and edited notes as they were, archived in `_tasuke_note_history` (newest first).
    pub fn note_history(&self, limit: usize) -> Result<Vec<NoteHistoryEntry>, MemoryError> {
        memory_sql::list_note_history(&self.conn, limit)
    }

    /// Recent overwritten/cleared state entries in `_tasuke_state_history` (newest first).
    pub fn state_history(&self, limit: usize) -> Result<Vec<StateHistoryEntry>, MemoryError> {
        memory_sql::list_state_history(&self.conn, limit)
    }

    /// Notes, working state, and compact custom-table schema catalog as the
    /// system prompt carries them (global context), bounded by [`MAX_PROMPT_CHARS`].
    pub fn prompt_block(&self) -> String {
        self.prompt_block_for(None, None)
    }

    /// Context-aware memory prompt block for `(active_project, active_session)`:
    /// prioritizes working state & notes tagged with the active project or
    /// session alongside global memories, keeping unrelated project/session
    /// notes out of the system prompt while still searchable via `recall_memory`.
    pub fn prompt_block_for(&self, active_project: Option<&str>, active_session: Option<&str>) -> String {
        let proj = active_project.map(normalize_project_id).filter(|p| !p.is_empty());
        let sess = active_session.map(|s| s.trim()).filter(|s| !s.is_empty());

        let schema_block = memory_sql::schema_catalog_block(&self.conn, 900);
        let schema_reserve = if schema_block.is_empty() { 0 } else { schema_block.len() + 2 };
        let budget = MAX_PROMPT_CHARS.saturating_sub(schema_reserve);

        let mut used = 0usize;
        let mut head = Vec::new();
        // Prioritize working state matching the active project scope first.
        let mut state_order: Vec<&StateEntry> = self.states.iter().collect();
        if let Some(p) = &proj {
            state_order.sort_by_key(|s| usize::from(s.scope != *p));
        }
        for s in state_order {
            let line = format!("- [state:{}:{}] {}", s.scope, s.key, s.value);
            if used + line.len() > budget / 3 {
                break;
            }
            used += line.len() + 1;
            head.push(line);
        }

        // Select relevant notes in 4 priority tiers (newest first within each tier):
        //   1) Pinned matching active project/session
        //   2) Pinned global
        //   3) Unpinned matching active project/session
        //   4) Unpinned global
        let mut selected: Vec<usize> = Vec::new();
        let mut note_lines: Vec<(usize, String)> = Vec::new();
        let tiers: [(bool, bool); 4] = [(true, true), (true, false), (false, true), (false, false)];
        for (want_pinned, want_ctx) in tiers {
            for (idx, n) in self.notes.iter().enumerate().rev() {
                if n.pinned != want_pinned || selected.contains(&idx) {
                    continue;
                }
                if !n.is_relevant_to(proj.as_deref(), sess) {
                    continue;
                }
                let is_ctx = n.matches_context(proj.as_deref(), sess);
                if is_ctx != want_ctx {
                    continue;
                }
                let line = format_prompt_note(n);
                if used + line.len() > budget {
                    if want_pinned {
                        continue;
                    } else {
                        break;
                    }
                }
                used += line.len() + 1;
                selected.push(idx);
                note_lines.push((idx, line));
            }
        }
        let mut omitted = self.notes.len().saturating_sub(selected.len());
        let footer_text = |n: usize| {
            format!("({n} more notes stored; call recall_memory to search global, project, or session memories)")
        };
        if omitted > 0 {
            while !selected.is_empty() && used + footer_text(omitted).len() + 1 > budget {
                let drop_idx = selected.pop().unwrap();
                if let Some(pos) = note_lines.iter().position(|(idx, _)| *idx == drop_idx) {
                    let (_, dropped) = note_lines.remove(pos);
                    used = used.saturating_sub(dropped.len() + 1);
                    omitted += 1;
                }
            }
        }
        // Keep chronological order so the prompt prefix stays stable across turns.
        note_lines.sort_by_key(|(idx, _)| *idx);

        let mut lines = head;
        lines.extend(note_lines.into_iter().map(|(_, l)| l));
        if omitted > 0 {
            let footer = footer_text(omitted);
            if used + footer.len() + 1 <= budget {
                lines.push(footer);
            }
        }
        let mut out = lines.join("\n");
        if !schema_block.is_empty() {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(&schema_block);
        }
        out
    }
}

fn format_prompt_note(n: &Note) -> String {
    if n.global && n.projects.is_empty() && n.sessions.is_empty() && n.category == "general" && n.tags.is_empty() {
        return format!("- [{}] {}", n.id, n.text);
    }
    let mut parts = vec![n.id.as_str().to_owned()];
    if n.category != "general" {
        parts.push(n.category.clone());
    }
    if n.global && (!n.projects.is_empty() || !n.sessions.is_empty()) {
        parts.push("global".to_owned());
    }
    for p in &n.projects {
        parts.push(format!("@{p}"));
    }
    if n.sessions.len() == 1 {
        parts.push(format!("session:{}", n.sessions[0]));
    } else if n.sessions.len() > 1 {
        parts.push(format!("sessions:{}", n.sessions.len()));
    }
    for t in &n.tags {
        parts.push(format!("#{t}"));
    }
    format!("- [{}] {}", parts.join(" "), n.text)
}

/// Whether `table` has a column called `column` (and so is there at all).
fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool, MemoryError> {
    Ok(conn.prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2")?.exists([table, column])?)
}

/// Each note's links in `table`, by the note's id.
fn read_links(conn: &Connection, table: &str, column: &str) -> Result<HashMap<String, Vec<String>>, MemoryError> {
    let mut links: HashMap<String, Vec<String>> = HashMap::new();
    if has_column(conn, table, column)? {
        let mut stmt =
            conn.prepare(&format!("SELECT note_id, {column} FROM {table} ORDER BY note_id ASC, {column} ASC"))?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (note, to) = row?;
            links.entry(note).or_default().push(to);
        }
    }
    Ok(links)
}

/// The notes in the memory `conn` is open on, oldest first. It may be a
/// backup from before notes belonged to anything.
pub(crate) fn read_notes(conn: &Connection) -> Result<Vec<Note>, MemoryError> {
    let mut projects = read_links(conn, "note_projects", "project_id")?;
    let mut sessions = read_links(conn, "note_sessions", "session_id")?;
    let scope = if has_column(conn, "notes", "scope")? { "scope" } else { "'global'" };
    let mut stmt = conn.prepare(&format!(
        "SELECT id, text, created, category, tags, pinned, access_count, {scope}
         FROM notes ORDER BY created ASC, rowid ASC"
    ))?;
    let mut notes = stmt.query_map([], row_to_note)?.collect::<Result<Vec<_>, _>>()?;
    for n in &mut notes {
        n.projects = projects.remove(n.id.as_str()).unwrap_or_default();
        n.sessions = sessions.remove(n.id.as_str()).unwrap_or_default();
    }
    Ok(notes)
}

/// The working state in the memory `conn` is open on.
pub(crate) fn read_states(conn: &Connection) -> Result<Vec<StateEntry>, MemoryError> {
    let mut stmt = conn.prepare("SELECT scope, key, value, updated FROM kv_state ORDER BY scope ASC, key ASC")?;
    let rows = stmt.query_map([], |r| {
        Ok(StateEntry {
            scope: r.get(0)?,
            key: r.get(1)?,
            value: r.get(2)?,
            updated: Timestamp(r.get::<_, i64>(3)?.max(0) as u64),
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// The projects in the memory `conn` is open on, the last used first.
pub(crate) fn read_projects(conn: &Connection) -> Result<Vec<Project>, MemoryError> {
    if !has_column(conn, "projects", "id")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT id, name, paths, description, created, updated
         FROM projects ORDER BY updated DESC, LOWER(name) ASC, id ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        let paths_json: String = r.get(2)?;
        let paths: Vec<PathBuf> = serde_json::from_str::<Vec<String>>(&paths_json)
            .unwrap_or_default()
            .into_iter()
            .map(PathBuf::from)
            .collect();
        Ok(Project {
            id: r.get(0)?,
            name: r.get(1)?,
            paths,
            description: r.get(3)?,
            created: Timestamp(r.get::<_, i64>(4)?.max(0) as u64),
            updated: Timestamp(r.get::<_, i64>(5)?.max(0) as u64),
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn row_to_note(r: &rusqlite::Row<'_>) -> rusqlite::Result<Note> {
    let id_str: String = r.get(0)?;
    let text: String = r.get(1)?;
    let created: i64 = r.get(2)?;
    let category: String = r.get(3)?;
    let tags_raw: String = r.get(4)?;
    let pinned: i64 = r.get(5)?;
    let access_count: i64 = r.get(6)?;
    let scope_raw: String = r.get::<_, Option<String>>(7)?.unwrap_or_else(|| "global".into());
    let tags = tags_raw.split_whitespace().map(str::to_owned).collect();
    Ok(Note {
        id: NoteId::new(id_str),
        text,
        created: Timestamp(created.max(0) as u64),
        category,
        tags,
        pinned: pinned != 0,
        access_count: access_count.max(0) as u64,
        global: scope_raw != "scoped",
        projects: Vec::new(),
        sessions: Vec::new(),
    })
}

/// The tables a memory has, made where they're missing: in a new one, and in
/// one that came back from a backup older than some of them.
fn ensure_schema(conn: &Connection) -> Result<(), MemoryError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS notes (
             id            TEXT PRIMARY KEY,
             text          TEXT NOT NULL,
             category      TEXT NOT NULL DEFAULT 'general',
             tags          TEXT NOT NULL DEFAULT '',
             pinned        INTEGER NOT NULL DEFAULT 0,
             created       INTEGER NOT NULL,
             updated       INTEGER NOT NULL,
             last_accessed INTEGER NOT NULL,
             access_count  INTEGER NOT NULL DEFAULT 0
         );
         CREATE VIRTUAL TABLE IF NOT EXISTS notes_fts USING fts5(
             text,
             category,
             tags,
             content='notes',
             content_rowid='rowid',
             tokenize='porter unicode61'
         );
         CREATE TRIGGER IF NOT EXISTS notes_ai AFTER INSERT ON notes BEGIN
             INSERT INTO notes_fts(rowid, text, category, tags)
             VALUES (new.rowid, new.text, new.category, new.tags);
         END;
         CREATE TRIGGER IF NOT EXISTS notes_ad AFTER DELETE ON notes BEGIN
             INSERT INTO notes_fts(notes_fts, rowid, text, category, tags)
             VALUES ('delete', old.rowid, old.text, old.category, old.tags);
         END;
         CREATE TRIGGER IF NOT EXISTS notes_au AFTER UPDATE ON notes BEGIN
             INSERT INTO notes_fts(notes_fts, rowid, text, category, tags)
             VALUES ('delete', old.rowid, old.text, old.category, old.tags);
             INSERT INTO notes_fts(rowid, text, category, tags)
             VALUES (new.rowid, new.text, new.category, new.tags);
         END;
         CREATE TABLE IF NOT EXISTS kv_state (
             scope   TEXT NOT NULL,
             key     TEXT NOT NULL,
             value   TEXT NOT NULL,
             updated INTEGER NOT NULL,
             PRIMARY KEY (scope, key)
         );
         CREATE TABLE IF NOT EXISTS projects (
             id          TEXT PRIMARY KEY,
             name        TEXT NOT NULL,
             paths       TEXT NOT NULL DEFAULT '[]',
             description TEXT NOT NULL DEFAULT '',
             created     INTEGER NOT NULL,
             updated     INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS note_projects (
             note_id    TEXT NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
             project_id TEXT NOT NULL,
             PRIMARY KEY (note_id, project_id)
         );
         CREATE INDEX IF NOT EXISTS idx_note_projects_project ON note_projects(project_id);
         CREATE TABLE IF NOT EXISTS note_sessions (
             note_id    TEXT NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
             session_id TEXT NOT NULL,
             PRIMARY KEY (note_id, session_id)
         );
         CREATE INDEX IF NOT EXISTS idx_note_sessions_session ON note_sessions(session_id);",
    )
    .map_err(|e| MemoryError::Corrupt(e.to_string()))?;
    migrate_scope_columns(conn)?;
    memory_sql::ensure_internal_tables(conn)
}

fn migrate_scope_columns(conn: &Connection) -> Result<(), MemoryError> {
    let mut stmt = conn.prepare("PRAGMA table_info(notes)")?;
    let cols: Vec<String> = stmt.query_map([], |r| r.get::<_, String>(1))?.collect::<Result<Vec<_>, _>>()?;
    if !cols.iter().any(|c| c == "scope") {
        conn.execute("ALTER TABLE notes ADD COLUMN scope TEXT NOT NULL DEFAULT 'global'", [])?;
    }
    Ok(())
}

fn clean_project_list(items: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in items {
        let p = normalize_project_id(raw);
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

fn clean_session_list(items: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in items {
        let s = raw.trim();
        if !s.is_empty() && s.len() <= 80 && !out.iter().any(|x| x == s) {
            out.push(s.to_owned());
        }
    }
    out
}

/// A note's words as they're kept, if they can be.
fn clean_note_text(text: &str) -> Result<String, MemoryError> {
    let text = normalize_whitespace(text);
    match text.chars().count() {
        0 => Err(MemoryError::Empty),
        chars if chars > MAX_NOTE_CHARS => Err(MemoryError::TooLong { chars }),
        _ => Ok(text),
    }
}

fn clean_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tags.iter().map(|t| normalize_token(t, "")) {
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

fn normalize_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn normalize_token(s: &str, default: &str) -> String {
    let cleaned: String = s
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'))
        .take(40)
        .collect();
    if cleaned.is_empty() { default.to_owned() } else { cleaned }
}

/// Turn arbitrary user/model search text into a safe FTS5 query (`"tok"* OR ...`
/// / AND-joined quoted prefix terms so punctuation never causes FTS syntax errors).
fn build_fts_query(raw: &str) -> String {
    let terms: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .map(|w| w.trim_matches('-'))
        .filter(|w| w.len() >= 2)
        .take(12)
        .map(|w| format!("\"{}\"*", w.replace('"', "")))
        .collect();
    if terms.is_empty() { String::new() } else { terms.join(" OR ") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tasuke-memory-{tag}-{}", crate::ids::random_hex(4)));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn add_list_remove_persist() {
        let dir = temp_dir("persist");
        let p = dir.join("memory.db");
        let mut m = Memory::load_from(&p).unwrap();
        assert!(m.list().is_empty());
        let a = m.add("  The user's   printer is a Brother HL-L2350DW ").unwrap();
        let b = m.add("Prefers the Night theme").unwrap();
        assert_eq!((a.as_str(), b.as_str()), ("m1", "m2"));
        assert_eq!(m.add("Prefers the Night theme").unwrap(), b, "a repeat is the same note");
        let again = Memory::load_from(&p).unwrap();
        assert_eq!(again.list().len(), 2);
        assert_eq!(again.list()[0].text, "The user's printer is a Brother HL-L2350DW");
        let mut m = again;
        assert!(m.remove(&a).unwrap());
        assert!(!m.remove(&a).unwrap());
        assert_eq!(m.add("third").unwrap().as_str(), "m3");
        let m = Memory::load_from(&p).unwrap();
        assert_eq!(m.list().iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["m2", "m3"]);
        assert_eq!(m.prompt_block(), "- [m2] Prefers the Night theme\n- [m3] third");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn limits() {
        let dir = temp_dir("limits");
        let p = dir.join("memory.db");
        let mut m = Memory::load_from(&p).unwrap();
        assert!(matches!(m.add("   "), Err(MemoryError::Empty)));
        assert!(matches!(m.add(&"x".repeat(MAX_NOTE_CHARS + 1)), Err(MemoryError::TooLong { .. })));
        for i in 0..45 {
            m.add(&format!("note {i} {}", "y".repeat(200))).unwrap();
        }
        let block = m.prompt_block();
        assert!(block.len() <= MAX_PROMPT_CHARS);
        assert!(block.contains("[m45]"), "the newest notes are kept: {block}");
        assert!(!block.contains("[m1]"));
        assert!(block.contains("recall_memory"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_corrupt_file_is_an_error_and_left_alone() {
        let dir = temp_dir("corrupt");
        let p = dir.join("memory.db");
        std::fs::write(&p, "this is [not sqlite").unwrap();
        assert!(matches!(Memory::load_from(&p), Err(MemoryError::Corrupt(_))));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "this is [not sqlite");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn fts5_search_working_state_and_legacy_toml_migration() {
        let dir = temp_dir("fts-migrate");
        let data = DataDir::new(&dir);
        // Seed a legacy memory.toml as written by older Tasuke builds.
        std::fs::write(
            data.memory_file(),
            "[[note]]\nid = \"m1\"\ntext = \"Main desktop has an RTX 5090\"\ncreated = 1700000000\n",
        )
        .unwrap();

        let mut mem = Memory::load(&data).unwrap();
        assert_eq!(mem.list().len(), 1);
        assert_eq!(mem.list()[0].id.as_str(), "m1");
        assert!(dir.join("memory.toml.migrated").exists());

        mem.add_with(
            "Level 34 Frost Mage farming Stranglethorn Vale quests for fast XP",
            "game",
            &["wow".into(), "leveling".into()],
            true,
        )
        .unwrap();
        mem.add_with("Prefers push-to-talk during raids", "preference", &["voice".into()], false).unwrap();
        mem.set_state("wow", "character", "Level 34 Frost Mage in STV, 42 gold").unwrap();

        let hits = mem.search("Stranglethorn leveling", Some("game"), 5).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].text.contains("Frost Mage"));

        let prompt = mem.prompt_block();
        assert!(prompt.contains("[state:wow:character] Level 34 Frost Mage in STV, 42 gold"));
        assert!(prompt.contains("Frost Mage"));

        assert_eq!(mem.get_state("wow", "character").unwrap().as_deref(), Some("Level 34 Frost Mage in STV, 42 gold"));
        assert!(mem.delete_state("wow", "character").unwrap());
        assert!(mem.get_state("wow", "character").unwrap().is_none());

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn memory_sql_create_insert_query_regexp_fts5_and_prompt_catalog() {
        let dir = temp_dir("sql-power");
        let p = dir.join("memory.db");
        let cancel = AtomicBool::new(false);
        let mut mem = Memory::load_from(&p).unwrap();
        mem.add_with("Frost Mage leveling in Stranglethorn Vale", "game", &["wow".into()], false).unwrap();

        let ddl_and_seed = "
            CREATE TABLE wow_quests (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                zone TEXT NOT NULL,
                level INTEGER NOT NULL,
                status TEXT NOT NULL DEFAULT 'active'
            );
            CREATE INDEX idx_wow_quests_zone ON wow_quests(zone);
            INSERT INTO wow_quests (name, zone, level, status) VALUES
                ('Green Hills of Stranglethorn', 'STV', 35, 'active'),
                ('Tiger Mastery', 'STV', 31, 'done'),
                ('Panther Mastery', 'STV', 33, 'active');
        ";
        let cls = mem.classify_sql(ddl_and_seed);
        assert!(matches!(cls, SqlClass::Write { has_update: false, .. }), "unexpected class: {cls:?}");
        let res = mem.exec_sql(ddl_and_seed, false, &cancel).unwrap();
        assert_eq!(res.statements, 3);
        assert_eq!(res.rows_changed, 3);

        // Linear-time REGEXP works in read-only memory_query, including joins with notes!
        let q = mem
            .query_sql(
                "SELECT q.name, q.level FROM wow_quests q
                 WHERE q.name REGEXP '(?i)mastery$' AND q.status = 'active'
                 ORDER BY q.level",
                &cancel,
            )
            .unwrap();
        assert_eq!(q.rows.len(), 1);
        assert_eq!(q.rows[0][0], serde_json::json!("Panther Mastery"));

        // REGEXP on core notes table works too.
        let nq = mem
            .query_sql("SELECT id FROM notes WHERE text REGEXP 'Frost\\s+Mage'", &cancel)
            .unwrap();
        assert_eq!(nq.rows.len(), 1);
        assert_eq!(nq.rows[0][0], serde_json::json!("m1"));

        // Agent-created FTS5 virtual table + INSERT + MATCH works cleanly!
        let fts_sql = "
            CREATE VIRTUAL TABLE quest_notes_fts USING fts5(title, body);
            INSERT INTO quest_notes_fts(title, body) VALUES ('STV', 'Collect pages 1, 4, 6, 8 for Barnil');
        ";
        assert!(matches!(mem.classify_sql(fts_sql), SqlClass::Write { .. }));
        mem.exec_sql(fts_sql, false, &cancel).unwrap();
        let fts_hit = mem
            .query_sql("SELECT title FROM quest_notes_fts WHERE quest_notes_fts MATCH 'Barnil'", &cancel)
            .unwrap();
        assert_eq!(fts_hit.rows.len(), 1);

        // Prompt catalog carries table schema without volatile row counts.
        let tables = mem.custom_tables();
        assert_eq!(tables.len(), 2);
        let prompt = mem.prompt_block();
        assert!(prompt.contains("wow_quests(id, name, zone, level, status)"), "prompt: {prompt}");
        assert!(prompt.contains("quest_notes_fts(title, body) [fts5]"), "prompt: {prompt}");

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn memory_sql_blocks_sandbox_escapes_and_core_mutations() {
        let dir = temp_dir("sql-sandbox");
        let p = dir.join("memory.db");
        let cancel = AtomicBool::new(false);
        let mut mem = Memory::load_from(&p).unwrap();
        mem.add("Important fact").unwrap();
        mem.set_state("wow", "character", "Level 34 Mage").unwrap();

        let forbidden = [
            "ATTACH DATABASE '/tmp/escape.db' AS x",
            "PRAGMA writable_schema = ON",
            "DELETE FROM notes",
            "DROP TABLE notes",
            "UPDATE notes SET text = 'hacked'",
            "INSERT INTO notes (id, text, created, updated, last_accessed) VALUES ('m9','x',0,0,0)",
            "UPDATE kv_state SET value = 'hacked'",
            "DELETE FROM _tasuke_audit",
            "DROP TABLE _tasuke_note_history",
            "CREATE TRIGGER evil AFTER INSERT ON notes BEGIN SELECT 1; END",
            "BEGIN TRANSACTION",
            "SELECT load_extension('evil.so')",
        ];
        for sql in forbidden {
            assert!(
                matches!(mem.classify_sql(sql), SqlClass::Forbidden { .. }),
                "expected Forbidden for: {sql} (got {:?})",
                mem.classify_sql(sql)
            );
            assert!(mem.exec_sql(sql, true, &cancel).is_err(), "exec_sql should block: {sql}");
        }

        // Read-only memory_query refuses writes.
        assert!(mem.query_sql("CREATE TABLE nope (x INT)", &cancel).is_err());

        // Blob size bomb blocked by SQLITE_LIMIT_LENGTH (1 MiB).
        mem.exec_sql("CREATE TABLE blobs (b BLOB)", false, &cancel).unwrap();
        assert!(mem.exec_sql("INSERT INTO blobs VALUES (zeroblob(2000000))", false, &cancel).is_err());

        // Infinite recursive CTE killed cleanly by the 2s VM progress handler.
        let err = mem
            .query_sql("WITH RECURSIVE r(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM r) SELECT MAX(x) FROM r", &cancel)
            .unwrap_err();
        assert!(err.contains("timed out"), "expected timeout error, got: {err}");

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn memory_sql_destructive_protection_blast_radius_and_restore() {
        let dir = temp_dir("sql-destructive");
        let p = dir.join("memory.db");
        let cancel = AtomicBool::new(false);
        let mut mem = Memory::load_from(&p).unwrap();

        mem.exec_sql("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT, qty INTEGER)", false, &cancel).unwrap();
        let mut inserts = String::new();
        for i in 1..=15 {
            inserts.push_str(&format!("INSERT INTO items (id, name, qty) VALUES ({i}, 'item-{i}', 1);"));
        }
        mem.exec_sql(&inserts, false, &cancel).unwrap();

        // Destructive statements are classified Destructive and refused without approval.
        for sql in [
            "DROP TABLE items",
            "ALTER TABLE items ADD COLUMN note TEXT",
            "DELETE FROM items WHERE id = 1",
            "UPDATE items SET qty = 0",
        ] {
            assert!(
                matches!(mem.classify_sql(sql), SqlClass::Destructive { .. }),
                "expected Destructive for: {sql} (got {:?})",
                mem.classify_sql(sql)
            );
            assert!(mem.exec_sql(sql, false, &cancel).is_err());
        }

        // Bounded single-row UPDATE succeeds without approval.
        mem.exec_sql("UPDATE items SET qty = 9 WHERE id = 1", false, &cancel).unwrap();
        let row = mem.query_sql("SELECT qty FROM items WHERE id = 1", &cancel).unwrap();
        assert_eq!(row.rows[0][0], serde_json::json!(9));

        // Broad WHERE UPDATE touching 15 rows (> 10) rolls back atomically when unapproved!
        let err = mem.exec_sql("UPDATE items SET qty = 99 WHERE id >= 1", false, &cancel).unwrap_err();
        assert!(err.contains("Rolled back"), "got: {err}");
        let unchanged = mem.query_sql("SELECT qty FROM items WHERE id = 2", &cancel).unwrap();
        assert_eq!(unchanged.rows[0][0], serde_json::json!(1));

        // Approved DROP TABLE saves a safety snapshot first, then drops the table.
        let drop_res = mem.exec_sql("DROP TABLE items", true, &cancel).unwrap();
        let safety_snap = drop_res.snapshot.expect("must capture safety snapshot before DROP");
        assert!(mem.custom_tables().is_empty());

        // Audit log recorded the approved drop + snapshot filename.
        let audit = mem.audit_log(10).unwrap();
        assert!(audit.iter().any(|a| a.action == "sql_destructive" && a.snapshot.as_deref() == Some(&safety_snap)));

        // Restoring the safety snapshot brings `items` and all 15 rows back, AND creates a pre-restore snapshot!
        let pre_restore = mem.restore_snapshot(&safety_snap).unwrap();
        assert_eq!(pre_restore.tier, SnapshotTier::Safety);
        assert_eq!(mem.custom_tables().len(), 1);
        let restored = mem.query_sql("SELECT COUNT(*), SUM(qty) FROM items", &cancel).unwrap();
        assert_eq!(restored.rows[0][0], serde_json::json!(15));
        assert_eq!(restored.rows[0][1], serde_json::json!(23)); // 9 + 14*1

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn memory_history_and_tiered_gfs_snapshots() {
        let dir = temp_dir("gfs-history");
        let p = dir.join("memory.db");
        let mut mem = Memory::load_from(&p).unwrap();

        let id = mem.add("Old preference").unwrap();
        assert!(mem.remove(&id).unwrap());
        let nh = mem.note_history(10).unwrap();
        assert_eq!(nh.len(), 1);
        assert_eq!(nh[0].note_id, "m1");
        assert_eq!(nh[0].text, "Old preference");

        mem.set_state("wow", "zone", "Duskwood").unwrap();
        mem.set_state("wow", "zone", "Stranglethorn Vale").unwrap();
        mem.delete_state("wow", "zone").unwrap();
        let sh = mem.state_history(10).unwrap();
        assert_eq!(sh.len(), 2);
        assert_eq!(sh[0].old_value, "Stranglethorn Vale");
        assert_eq!(sh[0].new_value, None);
        assert_eq!(sh[1].old_value, "Duskwood");
        assert_eq!(sh[1].new_value.as_deref(), Some("Stranglethorn Vale"));

        // Exercise multi-interval GFS snapshot scheduling & retention pruning on a fresh backup dir.
        let dir2 = temp_dir("gfs-tiers");
        let mem2 = Memory::load_from(dir2.join("memory.db")).unwrap();
        // Exact UTC midnight (divisible by 86400) so +600s stays within the same hour.
        let t0 = Timestamp(1_760_054_400);
        let c0 = mem2.maybe_snapshot_tiers_at(t0).unwrap();
        assert_eq!(c0.len(), 5, "initial run populates all 5 periodic tiers");

        // 10 minutes later: no tier due yet.
        assert!(mem2.maybe_snapshot_tiers_at(Timestamp(t0.0 + 600)).unwrap().is_empty());

        // 16 minutes later: only `recent` is due.
        let c1 = mem2.maybe_snapshot_tiers_at(Timestamp(t0.0 + 960)).unwrap();
        assert_eq!(c1.iter().map(|s| s.tier).collect::<Vec<_>>(), vec![SnapshotTier::Recent]);

        // 1 hour later: `recent` + `hourly` are due.
        let c2 = mem2.maybe_snapshot_tiers_at(Timestamp(t0.0 + 3600)).unwrap();
        assert!(c2.iter().any(|s| s.tier == SnapshotTier::Hourly));

        // Simulate 12 rolling recent snapshots (every 20 min) -> pruned to keep_limit (8).
        for step in 1..=12 {
            let _ = mem2.maybe_snapshot_tiers_at(Timestamp(t0.0 + 3600 + step * 1200)).unwrap();
        }
        let snaps = mem2.list_snapshots();
        let recent_count = snaps.iter().filter(|s| s.tier == SnapshotTier::Recent).count();
        assert_eq!(recent_count, SnapshotTier::Recent.keep_limit());

        // Advance 35 days -> daily, weekly, and monthly all trigger.
        let c3 = mem2.maybe_snapshot_tiers_at(Timestamp(t0.0 + 35 * 86_400)).unwrap();
        assert!(c3.iter().any(|s| s.tier == SnapshotTier::Daily));
        assert!(c3.iter().any(|s| s.tier == SnapshotTier::Weekly));
        assert!(c3.iter().any(|s| s.tier == SnapshotTier::Monthly));

        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_dir_all(dir2).unwrap();
    }

    #[test]
    fn projects_multi_session_tags_global_search_and_prompt_isolation() {
        let dir = temp_dir("projects-memory");
        let mut mem = Memory::load_from(dir.join("memory.db")).unwrap();

        let p1 = mem
            .upsert_project(
                "wow-quest-pilot",
                "WoW Quest Pilot",
                &[PathBuf::from("/home/callen/work/wow-quest-pilot")],
                "Classic WoW leveling addons",
            )
            .unwrap();
        assert_eq!(p1.id, "wow-quest-pilot");
        let p2 = mem
            .upsert_project("sekka", "Sekka", &[PathBuf::from("/home/callen/work/sekka")], "NixOS desktop OS")
            .unwrap();
        assert_eq!(p2.id, "sekka");
        assert_eq!(mem.projects().len(), 2);

        // 1. Global memory (default when no project/session given).
        let g = mem.add_scoped("Prefers terse answers", "preference", &[], false, None, &[], &[]).unwrap();
        // 2. Project-scoped memory (tagged to wow-quest-pilot only).
        let wp = mem
            .add_scoped(
                "Stockades addon uses SavedVariablesPerCharacter",
                "project",
                &["lua".into()],
                false,
                None,
                &["wow-quest-pilot".into()],
                &[],
            )
            .unwrap();
        // 3. Multi-session memory relevant to two sessions (sess-a and sess-b).
        let ms = mem
            .add_scoped(
                "Comparing Frost vs Fire AoE pull routes",
                "game",
                &["wow".into()],
                false,
                Some(false),
                &["wow-quest-pilot".into()],
                &["sess-a".into(), "sess-b".into()],
            )
            .unwrap();
        // 4. Another project's scoped memory.
        let sk = mem
            .add_scoped(
                "Keep release workflow inhibited by default",
                "project",
                &[],
                false,
                None,
                &["sekka".into()],
                &[],
            )
            .unwrap();

        // Duplicate text merges new session tags onto the existing note cleanly!
        let ms_again = mem
            .add_scoped(
                "Comparing Frost vs Fire AoE pull routes",
                "game",
                &[],
                false,
                Some(false),
                &[],
                &["sess-c".into()],
            )
            .unwrap();
        assert_eq!(ms_again, ms);
        let ms_note = mem.list().iter().find(|n| n.id == ms).unwrap();
        assert_eq!(ms_note.sessions, vec!["sess-a", "sess-b", "sess-c"]);
        assert!(!ms_note.global);

        // tag_note promotes or edits project/session links cleanly.
        let tagged = mem
            .tag_note(&wp, &["sekka".into()], &[], &["sess-a".into()], &[], None)
            .unwrap();
        assert_eq!(tagged.projects, vec!["sekka", "wow-quest-pilot"]);
        assert_eq!(tagged.sessions, vec!["sess-a"]);

        // Prompt injection isolates unrelated project/session notes while always including globals.
        let sekka_prompt = mem.prompt_block_for(Some("sekka"), Some("sess-other"));
        assert!(sekka_prompt.contains("Prefers terse answers"), "{sekka_prompt}");
        assert!(sekka_prompt.contains("Keep release workflow inhibited"), "{sekka_prompt}");
        assert!(sekka_prompt.contains("SavedVariablesPerCharacter"), "{sekka_prompt}");
        assert!(!sekka_prompt.contains("Frost vs Fire"), "unrelated session/project note should stay out: {sekka_prompt}");
        assert!(sekka_prompt.contains("recall_memory"), "{sekka_prompt}");

        // Session B (even with no project) sees its multi-session memory + globals!
        let sess_b_prompt = mem.prompt_block_for(None, Some("sess-b"));
        assert!(sess_b_prompt.contains("Prefers terse answers"), "{sess_b_prompt}");
        assert!(sess_b_prompt.contains("Frost vs Fire"), "{sess_b_prompt}");
        assert!(!sess_b_prompt.contains("Keep release workflow"), "{sess_b_prompt}");

        // Agents can search global memories, project memories, session memories, or all scopes at will!
        let globals = mem.search_with("*", None, MemoryScope::Global, None, None, 10).unwrap();
        assert_eq!(globals.iter().map(|n| &n.id).collect::<Vec<_>>(), vec![&g]);

        let sess_c_hits = mem.search_with("AoE", None, MemoryScope::Session, None, Some("sess-c"), 10).unwrap();
        assert_eq!(sess_c_hits.len(), 1);
        assert_eq!(sess_c_hits[0].id, ms);

        let all_hits = mem.search_with("*", None, MemoryScope::All, None, None, 10).unwrap();
        assert_eq!(all_hits.len(), 4);

        // Removing a project removes its links and promotes orphaned scoped notes to global so nothing is lost.
        assert!(mem.remove_project("sekka").unwrap());
        let sk_after = mem.list().iter().find(|n| n.id == sk).unwrap();
        assert!(sk_after.global, "orphaned project note should be promoted to global");
        assert!(sk_after.projects.is_empty());

        // MRU ordering: adding projects orders newest first, and touch_project floats older ones to the top.
        mem.upsert_project("alpha", "Alpha", &[], "").unwrap();
        mem.upsert_project("beta", "Beta", &[], "").unwrap();
        let order_before: Vec<&str> = mem.projects().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(order_before[0], "beta");
        assert_eq!(order_before[1], "alpha");
        assert!(mem.touch_project("wow-quest-pilot").unwrap());
        let order_after: Vec<&str> = mem.projects().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(order_after[0], "wow-quest-pilot");
        assert_eq!(order_after[1], "beta");
        assert!(!mem.touch_project("nonexistent").unwrap());

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn create_project_rejects_duplicate_and_update_preserves_omitted_fields() {
        let dir = std::env::temp_dir().join(format!("tasuke-mem-create-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = DataDir::new(&dir);
        let mut mem = Memory::load(&data).unwrap();

        let created = mem
            .create_project("sekka", "Sekka OS", &["/home/callen/work/sekka".into()], "Sekka distro")
            .unwrap();
        assert_eq!(created.id, "sekka");
        assert_eq!(created.paths, vec![std::path::PathBuf::from("/home/callen/work/sekka")]);

        // Creating again with the same slug must fail rather than overwrite.
        let err = mem.create_project("Sekka", "Duplicate", &[], "").unwrap_err();
        assert!(matches!(err, MemoryError::AlreadyExists(_)), "unexpected error: {err:?}");
        let unchanged = mem.project("sekka").unwrap();
        assert_eq!(unchanged.name, "Sekka OS");
        assert_eq!(unchanged.paths, vec![std::path::PathBuf::from("/home/callen/work/sekka")]);
        assert_eq!(unchanged.description, "Sekka distro");

        // Partial update preserves paths and description when omitted.
        let updated = mem.update_project("sekka", Some("Sekka Linux"), None, None).unwrap();
        assert_eq!(updated.name, "Sekka Linux");
        assert_eq!(updated.paths, vec![std::path::PathBuf::from("/home/callen/work/sekka")]);
        assert_eq!(updated.description, "Sekka distro");

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_note_is_changed_in_place_and_put_back() {
        let dir = temp_dir("edit");
        let p = dir.join("memory.db");
        let mut m = Memory::load_from(&p).unwrap();
        let id = m
            .add_scoped("Uses fish as their shell", "general", &[], false, Some(false), &["sekka".into()], &["s-1".into()])
            .unwrap();
        let before = m.list()[0].clone();
        let edit = NoteEdit {
            text: "  Uses   zsh as their shell ".into(),
            category: "Preference".into(),
            tags: vec!["Shell".into(), "shell".into(), " ".into()],
            pinned: true,
            global: false,
            projects: Vec::new(),
        };
        let after = m.edit_note(&id, &edit).unwrap();
        assert_eq!((after.text.as_str(), after.category.as_str()), ("Uses zsh as their shell", "preference"));
        assert_eq!((after.tags.as_slice(), after.pinned), (["shell".to_owned()].as_slice(), true));
        assert_eq!((&after.id, after.created, &after.sessions), (&before.id, before.created, &before.sessions));
        // It still belongs to a conversation, so it isn't for everywhere.
        assert!(!after.global && after.projects.is_empty());
        let mut m = Memory::load_from(&p).unwrap();
        assert_eq!(m.list(), [after]);
        assert_eq!(m.search("zsh", None, 5).unwrap().len(), 1);
        assert!(m.search("fish", None, 5).unwrap().is_empty(), "what it said isn't found any more");
        let kept = m.note_history(10).unwrap();
        assert_eq!((kept[0].text.as_str(), kept[0].action.as_str()), ("Uses fish as their shell", "edited"));

        for bad in ["  ", &"x".repeat(MAX_NOTE_CHARS + 1)] {
            assert!(m.edit_note(&id, &NoteEdit { text: bad.into(), ..edit.clone() }).is_err());
        }
        assert!(matches!(m.edit_note(&NoteId::new("m9"), &edit), Err(MemoryError::NotThere(_))));

        // Undone, it's all as it was.
        assert_eq!(m.put_note_back(&before).unwrap(), id);
        assert_eq!(Memory::load_from(&p).unwrap().list()[0].projects, before.projects);
        assert_eq!(m.list()[0].text, before.text);

        // Forgotten and put back, it keeps its id and its date, unless another
        // note has the id by now.
        m.remove(&id).unwrap();
        assert_eq!(m.put_note_back(&before).unwrap(), id);
        assert_eq!(m.list()[0].created, before.created);
        m.remove(&id).unwrap();
        m.conn.execute("UPDATE notes SET created = created - 5", []).unwrap();
        assert_eq!(m.add("Another").unwrap(), id);
        m.conn.execute("UPDATE notes SET created = created + 5", []).unwrap();
        m.reload_cache().unwrap();
        assert_eq!(m.put_note_back(&before).unwrap().as_str(), "m2");
        assert_eq!(m.list().len(), 2);

        // A note for nothing in particular is for everywhere.
        let other = m.edit_note(&id, &NoteEdit { text: "Another one".into(), ..NoteEdit::default() }).unwrap();
        assert!(other.global);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_backup_is_read_without_touching_it() {
        let dir = temp_dir("look in a backup");
        let p = dir.join("memory.db");
        let cancel = AtomicBool::new(false);
        let mut m = Memory::load_from(&p).unwrap();
        m.add_scoped("Level 34", "game", &["wow".into()], true, Some(false), &["wow".into()], &[]).unwrap();
        m.set_state("wow", "zone", "Duskwood").unwrap();
        m.upsert_project("wow", "WoW", &["/home/x/wow".into()], "").unwrap();
        m.exec_sql("CREATE TABLE quests (id INTEGER PRIMARY KEY, name TEXT); INSERT INTO quests VALUES (1, 'Hogger')", false, &cancel)
            .unwrap();
        let snap = m.create_snapshot(SnapshotTier::Manual, None).unwrap();
        let files = |dir: &Path| {
            let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name()).collect();
            names.sort();
            names
        };
        let kept = files(&m.backup_dir());

        let then = m.backup_contents(&snap.filename).unwrap();
        assert_eq!(then.notes, m.list());
        assert_eq!(then.states, m.states());
        assert_eq!(then.projects, m.projects());
        assert_eq!(then.tables, m.table_contents().unwrap());

        m.exec_sql("UPDATE quests SET name = 'Hogger again' WHERE id = 1", false, &cancel).unwrap();
        let now = m.table_contents().unwrap();
        assert_eq!(now[0].table, then.tables[0].table, "as many rows and columns");
        assert_ne!(now[0].digest, then.tables[0].digest, "with something else in them");
        let look = TableLook { table: "quests".into(), limit: 10, ..TableLook::default() };
        let name = |backup: Option<&str>| m.table_rows(backup, &look).unwrap().rows[0].cells[1].clone();
        assert_eq!(name(Some(&snap.filename)), Cell::Text("Hogger".into()));
        assert_eq!(name(None), Cell::Text("Hogger again".into()));
        assert_eq!(files(&m.backup_dir()), kept, "no file is left beside it");
        for bad in ["../memory.db", "nothing.db", ""] {
            assert!(m.backup_contents(bad).is_err());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// From before notes belonged to projects and conversations.
    #[test]
    fn an_older_backup_is_read_and_gone_back_to() {
        let dir = temp_dir("older");
        let p = dir.join("memory.db");
        let mut m = Memory::load_from(&p).unwrap();
        m.add("Newer").unwrap();
        std::fs::create_dir_all(m.backup_dir()).unwrap();
        let name = "daily-20260101-000000Z-1767225600.db";
        Connection::open(m.backup_dir().join(name))
            .unwrap()
            .execute_batch(
                "CREATE TABLE notes (id TEXT PRIMARY KEY, text TEXT NOT NULL, category TEXT NOT NULL DEFAULT 'general',
                     tags TEXT NOT NULL DEFAULT '', pinned INTEGER NOT NULL DEFAULT 0, created INTEGER NOT NULL,
                     updated INTEGER NOT NULL, last_accessed INTEGER NOT NULL, access_count INTEGER NOT NULL DEFAULT 0);
                 CREATE TABLE kv_state (scope TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
                     updated INTEGER NOT NULL, PRIMARY KEY (scope, key));
                 INSERT INTO notes (id, text, created, updated, last_accessed) VALUES ('m1', 'Older', 5, 5, 5);",
            )
            .unwrap();
        let then = m.backup_contents(name).unwrap();
        assert_eq!(then.notes[0].text, "Older");
        assert!(then.notes[0].global && then.projects.is_empty());
        let pre = m.restore_snapshot(name).unwrap();
        assert_eq!(m.list(), then.notes);
        m.add("And it still takes notes").unwrap();
        assert_eq!(m.search("notes", None, 5).unwrap().len(), 1);
        m.restore_snapshot(&pre.filename).unwrap();
        assert_eq!(m.list()[0].text, "Newer");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Backing up what's here before going back pushes the oldest such backup
    /// out, which may be the one gone back to.
    #[test]
    fn the_oldest_safety_backup_is_gone_back_to() {
        let dir = temp_dir("oldest");
        let mut m = Memory::load_from(dir.join("memory.db")).unwrap();
        m.add("From the start").unwrap();
        for i in 0..SnapshotTier::Safety.keep_limit() as u64 {
            m.create_snapshot_at(SnapshotTier::Safety, None, Timestamp(1_000 + i)).unwrap();
        }
        let oldest = m.list_snapshots().pop().unwrap();
        m.add("Since").unwrap();
        m.restore_snapshot(&oldest.filename).unwrap();
        assert_eq!(m.list().iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["From the start"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn one_table_is_brought_back_without_the_rest() {
        let dir = temp_dir("one table");
        let cancel = AtomicBool::new(false);
        let mut m = Memory::load_from(dir.join("memory.db")).unwrap();
        m.exec_sql(
            "CREATE TABLE zones (id INTEGER PRIMARY KEY, name TEXT);
             CREATE TABLE quests (id INTEGER PRIMARY KEY, name TEXT, zone INTEGER REFERENCES zones(id) ON DELETE CASCADE);
             CREATE INDEX quests_by_name ON quests (name);
             CREATE VIEW names AS SELECT name FROM quests;
             INSERT INTO zones VALUES (1, 'Duskwood'), (2, 'Westfall');
             INSERT INTO quests VALUES (7, 'Hogger', 1), (9, 'Stalvan', 2);",
            false,
            &cancel,
        )
        .unwrap();
        let then = m.create_snapshot(SnapshotTier::Manual, None).unwrap();
        let was = m.table_contents().unwrap();
        m.exec_sql("UPDATE zones SET name = 'Elsewhere' WHERE id = 1; INSERT INTO zones VALUES (3, 'New')", false, &cancel).unwrap();
        m.add("Written since").unwrap();

        // One that others refer to: their rows stay.
        let before = m.bring_back_table(&then.filename, "zones").unwrap();
        assert_eq!(m.table_contents().unwrap(), was);
        assert_eq!(m.list().len(), 1, "the notes are left alone");
        assert_eq!(m.backup_contents(&before.filename).unwrap().tables[2].table.row_count, 3, "what was here is kept");

        // One that's gone, with its index and its rows' numbers.
        m.drop_custom_table("quests").unwrap();
        m.drop_custom_table("names").unwrap();
        m.bring_back_table(&then.filename, "quests").unwrap();
        m.bring_back_table(&then.filename, "names").unwrap();
        assert_eq!(m.table_contents().unwrap(), was);
        let index: i64 =
            m.conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE name = 'quests_by_name'", [], |r| r.get(0)).unwrap();
        assert_eq!(index, 1);
        let look = TableLook { table: "quests".into(), limit: 9, ..TableLook::default() };
        let quests = m.table_rows(None, &look).unwrap();
        assert_eq!((quests.number, quests.rows[0].id), (Some(0), Some(7)));
        assert!(m.bring_back_table(&then.filename, "nothing").is_err());
        assert!(m.bring_back_table(&then.filename, "notes").is_err(), "only tables of Tasuke's own");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_tables_rows_are_found_changed_and_put_back() {

        let dir = temp_dir("rows");
        let cancel = AtomicBool::new(false);
        let mut m = Memory::load_from(dir.join("memory.db")).unwrap();
        m.exec_sql(
            "CREATE TABLE quests (name TEXT UNIQUE, zone TEXT, xp INTEGER, rowid TEXT);
             INSERT INTO quests VALUES ('Hogger', 'Elwynn', 420, 'a'), ('100% wool', 'Duskwood', 80, 'b'),
                 ('Wool_gathering', 'Elwynn', NULL, 'c');
             CREATE VIEW elwynn AS SELECT name FROM quests WHERE zone = 'Elwynn';
             CREATE TABLE pairs (a TEXT PRIMARY KEY, b TEXT) WITHOUT ROWID;
             INSERT INTO pairs VALUES ('x', 'y');",
            false,
            &cancel,
        )
        .unwrap();
        let look = |find: &str, sort: Option<(&str, bool)>| TableLook {
            table: "quests".into(),
            find: find.into(),
            sort: sort.map(|(c, up)| (c.to_owned(), up)),
            limit: 2,
        };
        let names = |r: &TableRows| r.rows.iter().map(|r| r.cells[0].clone()).collect::<Vec<_>>();
        let text = |t: &str| Cell::Text(t.into());
        let all = m.table_rows(None, &look("", None)).unwrap();
        assert_eq!((all.found, all.rows.len(), all.editable), (3, 2, true));
        assert_eq!(all.table.columns, ["name", "zone", "xp", "rowid"]);
        assert_eq!(names(&m.table_rows(None, &look("elwynn HOG", None)).unwrap()), [text("Hogger")]);
        assert_eq!(names(&m.table_rows(None, &look("0%", None)).unwrap()), [text("100% wool")]);
        assert_eq!(names(&m.table_rows(None, &look("l_g", None)).unwrap()), [text("Wool_gathering")]);
        let by_xp = m.table_rows(None, &look("", Some(("xp", false)))).unwrap();
        assert_eq!(names(&by_xp), [text("Hogger"), text("100% wool")]);
        for (table, columns) in [("elwynn", 1), ("pairs", 2)] {
            let r = m.table_rows(None, &TableLook { table: table.into(), limit: 9, ..TableLook::default() }).unwrap();
            assert!(!r.editable && r.rows.iter().all(|r| r.id.is_none() && r.cells.len() == columns), "{r:?}");
            assert!(m.delete_row(table, 1).is_err());
        }

        // A number written as text is a number again in a column of them.
        let row = all.rows[0].id.unwrap();
        m.edit_row("quests", row, &[("xp".into(), text("500")), ("zone".into(), Cell::Null)]).unwrap();
        let changed = m.table_rows(None, &look("hogger", None)).unwrap().rows[0].clone();
        assert_eq!(changed.cells[1..3], [Cell::Null, Cell::Integer(500)]);
        assert!(m.edit_row("quests", row, &[("name".into(), text("100% wool"))]).is_err(), "two of one name");
        assert!(m.edit_row("quests", 99, &[("xp".into(), Cell::Null)]).is_err());
        assert!(m.edit_row("quests", row, &[("nothing".into(), Cell::Null)]).is_err());

        let gone = m.delete_row("quests", row).unwrap();
        assert_eq!(gone, changed);
        assert_eq!(m.table_rows(None, &look("", None)).unwrap().found, 2);
        m.put_row_back("quests", &gone).unwrap();
        assert_eq!(m.table_rows(None, &look("hogger", None)).unwrap().rows, [gone]);
        // Its own tables aren't reached this way.
        for own in ["notes", "kv_state", "_tasuke_audit"] {
            assert!(m.table_rows(None, &TableLook { table: own.into(), limit: 1, ..TableLook::default() }).is_err());
            assert!(m.delete_row(own, 1).is_err());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

//! Read-only importer for T3 Code projects and conversation threads
//! (`~/.t3/userdata/statev2.sqlite`).
//!
//! Opens T3 Code's SQLite database strictly read-only (`SQLITE_OPEN_READ_ONLY`
//! + `PRAGMA query_only = ON` + busy timeout) so it is safe to run while T3
//! Code is open. Re-running an import is idempotent:
//! - Projects match existing Tasuke projects by normalized slug or primary
//!   directory path without overwriting user descriptions.
//! - Threads record `Record::ImportedFrom { source: "t3code", external_id }`
//!   and are skipped on subsequent imports.
//! - Subagent/child threads and deleted threads are excluded automatically.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tasuke_models::CloudProvider;

use crate::chat::Message;
use crate::event::{Event, FinishReason, Usage};
use crate::ids::{Timestamp, TurnNumber};
use crate::memory::Memory;
use crate::options::{DataDir, home_dir};
use crate::projects::{Project, expand_project_path, normalize_project_id};
use crate::session::{Record, Session};

pub const SOURCE_NAME: &str = "t3code";

/// Which T3 Code conversations to bring over alongside selected projects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadScope {
    /// Import only projects; leave conversation history out.
    None,
    /// Import active (unsettled, unarchived) conversations only.
    #[default]
    ActiveOnly,
    /// Import all non-deleted conversations; settled or archived ones are marked Completed.
    All,
}

impl ThreadScope {
    pub fn parse(raw: &str) -> Option<ThreadScope> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "none" | "projects_only" | "off" => Some(ThreadScope::None),
            "active" | "active_only" => Some(ThreadScope::ActiveOnly),
            "all" => Some(ThreadScope::All),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ThreadScope::None => "Projects only",
            ThreadScope::ActiveOnly => "Active threads",
            ThreadScope::All => "All threads",
        }
    }
}

/// Scope filters controlling what [`import`] brings over from T3 Code.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportOptions {
    /// Selected T3 Code project IDs or normalized slugs. Empty means every
    /// non-scratch project found in the database.
    #[serde(default)]
    pub project_ids: Vec<String>,
    /// Also import top-level threads from T3 Code's `No project` scratch area
    /// (attached to no project in Tasuke).
    #[serde(default)]
    pub include_scratch_threads: bool,
    /// Which conversations to import for the selected projects.
    #[serde(default)]
    pub threads: ThreadScope,
    /// Compute counts without modifying `memory.db` or writing session files.
    #[serde(default)]
    pub dry_run: bool,
}

/// Summary of one project discovered in T3 Code's database.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct T3CodeProjectPreview {
    pub external_id: String,
    pub slug: String,
    pub name: String,
    pub paths: Vec<PathBuf>,
    pub is_scratch: bool,
    pub active_threads: usize,
    pub settled_threads: usize,
    pub already_imported_threads: usize,
    pub already_in_tasuke: bool,
}

/// Snapshot of what can be imported from T3 Code before the user confirms.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct T3CodePreview {
    pub db_path: PathBuf,
    pub projects: Vec<T3CodeProjectPreview>,
    pub scratch_active_threads: usize,
    pub scratch_settled_threads: usize,
    pub scratch_already_imported: usize,
}

/// Result counts returned by [`import`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub dry_run: bool,
    pub projects_created: usize,
    pub projects_existing: usize,
    pub projects_updated: usize,
    pub sessions_imported: usize,
    pub sessions_skipped_existing: usize,
    pub sessions_skipped_empty: usize,
    pub imported_project_slugs: Vec<String>,
}

/// Default path to T3 Code's SQLite database (`$TASUKE_T3CODE_DB`, else
/// `~/.t3/userdata/statev2.sqlite`).
pub fn default_db_path() -> PathBuf {
    if let Some(v) = std::env::var_os("TASUKE_T3CODE_DB").filter(|v| !v.is_empty()) {
        return PathBuf::from(v);
    }
    home_dir().join(".t3/userdata/statev2.sqlite")
}

/// True when T3 Code's local database file is present on this machine.
pub fn is_available() -> bool {
    default_db_path().is_file()
}

fn open_readonly(db_path: &Path) -> Result<Connection, String> {
    if !db_path.is_file() {
        return Err(format!("T3 Code database not found at {}", db_path.display()));
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db_path, flags)
        .map_err(|e| format!("opening T3 Code database {}: {e}", db_path.display()))?;
    let _ = conn.busy_timeout(Duration::from_secs(2));
    let _ = conn.execute_batch("PRAGMA query_only = ON;");
    Ok(conn)
}

fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
        [name],
        |_| Ok(()),
    )
    .is_ok()
}

#[derive(Clone, Debug)]
struct RawProject {
    external_id: String,
    name: String,
    slug: String,
    paths: Vec<PathBuf>,
    is_scratch: bool,
}

#[derive(Clone, Debug)]
struct RawThread {
    thread_id: String,
    project_id: String,
    title: String,
    created_at: Timestamp,
    updated_at: Timestamp,
    settled: bool,
    settled_at: Timestamp,
    pinned: bool,
    pinned_at: Timestamp,
    provider: Option<CloudProvider>,
    model: Option<String>,
    v2: bool,
}

#[derive(Clone, Debug)]
struct RawMessage {
    role: String,
    text: String,
    is_thinking: bool,
    created_at: Timestamp,
}

fn is_scratch_project(title: &str, workspace_root: &Path) -> bool {
    let norm_title = title.trim().to_ascii_lowercase();
    let path_str = workspace_root.to_string_lossy();
    norm_title == "no project" || path_str.ends_with("/.t3/scratch") || path_str.ends_with("\\.t3\\scratch")
}

fn parse_project_paths(workspace_root: &str, tracked_json: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let root = expand_project_path(workspace_root);
    if !root.as_os_str().is_empty() {
        paths.push(root);
    }
    // Include explicitly tracked (non-auto-discovered) folders; auto-discovered
    // child repos are usually separate projects in T3 Code already.
    if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(tracked_json) {
        for item in items {
            if item.get("discovered").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            if let Some(p) = item.get("path").and_then(Value::as_str) {
                let expanded = expand_project_path(p);
                if !expanded.as_os_str().is_empty() && !paths.contains(&expanded) {
                    paths.push(expanded);
                }
            }
        }
    }
    paths
}

fn load_projects(conn: &Connection) -> Result<Vec<RawProject>, String> {
    if !table_exists(conn, "projection_projects") {
        return Ok(Vec::new());
    }
    // Some older DBs may not have `tracked_folders_json` or `archived_at`.
    let has_tracked = column_exists(conn, "projection_projects", "tracked_folders_json");
    let has_archived = column_exists(conn, "projection_projects", "archived_at");
    let tracked_expr = if has_tracked { "COALESCE(tracked_folders_json, '[]')" } else { "'[]'" };
    let archived_filter = if has_archived { "AND archived_at IS NULL" } else { "" };
    let sql = format!(
        "SELECT project_id, title, workspace_root, {tracked_expr}
         FROM projection_projects
         WHERE deleted_at IS NULL {archived_filter}
         ORDER BY updated_at DESC, title COLLATE NOCASE ASC"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| format!("reading T3 Code projects: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|e| format!("querying T3 Code projects: {e}"))?;

    let mut out = Vec::new();
    for row in rows.flatten() {
        let (external_id, title, workspace_root, tracked_json) = row;
        let paths = parse_project_paths(&workspace_root, &tracked_json);
        let scratch = paths.first().is_some_and(|p| is_scratch_project(&title, p))
            || title.trim().eq_ignore_ascii_case("no project");
        let name = if title.trim().is_empty() {
            paths
                .first()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| external_id.clone())
        } else {
            title.trim().to_owned()
        };
        let slug = normalize_project_id(&name);
        if !scratch && slug.is_empty() {
            continue;
        }
        out.push(RawProject { external_id, name, slug, paths, is_scratch: scratch });
    }
    Ok(out)
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> bool {
    let sql = format!("PRAGMA table_info({table})");
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return false;
    };
    let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) else {
        return false;
    };
    rows.flatten().any(|name| name == column)
}

fn map_provider(instance_or_provider: Option<&str>) -> Option<CloudProvider> {
    let raw = instance_or_provider?.trim().to_ascii_lowercase();
    if raw.contains("claude") || raw.contains("anthropic") {
        Some(CloudProvider::Anthropic)
    } else if raw.contains("antigravity") || raw.contains("google") || raw.contains("gemini") {
        Some(CloudProvider::Google)
    } else if raw.contains("codex") || raw.contains("openai") || raw.contains("chatgpt") {
        Some(CloudProvider::OpenAi)
    } else {
        None
    }
}

fn load_threads(conn: &Connection) -> Result<Vec<RawThread>, String> {
    if table_exists(conn, "orchestration_v2_projection_threads") {
        return load_threads_v2(conn);
    }
    if table_exists(conn, "projection_threads") {
        return load_threads_v1(conn);
    }
    Ok(Vec::new())
}

fn load_threads_v2(conn: &Connection) -> Result<Vec<RawThread>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT thread_id, project_id, title, default_provider, created_at, updated_at, archived_at, payload_json
             FROM orchestration_v2_projection_threads
             WHERE deleted_at IS NULL
             ORDER BY updated_at DESC",
        )
        .map_err(|e| format!("reading T3 Code v2 threads: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
            ))
        })
        .map_err(|e| format!("querying T3 Code v2 threads: {e}"))?;

    let mut out = Vec::new();
    for row in rows.flatten() {
        let (thread_id, project_id, title, default_provider, created_s, updated_s, archived_s, payload_s) = row;
        if thread_id.starts_with("thread:subagent:") {
            continue;
        }
        let payload: Value = serde_json::from_str(&payload_s).unwrap_or(Value::Null);
        let is_child = payload
            .pointer("/lineage/parentThreadId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        if is_child {
            continue;
        }
        let created_at = parse_iso8601_utc(&created_s).unwrap_or_else(Timestamp::now);
        let updated_at = parse_iso8601_utc(&updated_s).unwrap_or(created_at);
        let settled_override = payload.get("settledOverride").and_then(Value::as_str);
        let settled_at_str = payload.get("settledAt").and_then(Value::as_str);
        let settled = archived_s.is_some()
            || settled_override == Some("settled")
            || (settled_at_str.is_some() && settled_override != Some("active"));
        let settled_at = archived_s
            .as_deref()
            .and_then(parse_iso8601_utc)
            .or_else(|| settled_at_str.and_then(parse_iso8601_utc))
            .unwrap_or(updated_at);
        let pinned_at_str = payload.get("pinnedAt").and_then(Value::as_str);
        let pinned = pinned_at_str.is_some();
        let pinned_at = pinned_at_str.and_then(parse_iso8601_utc).unwrap_or(updated_at);

        let model_sel = payload.get("modelSelection");
        let provider = map_provider(
            model_sel
                .and_then(|m| m.get("instanceId").or_else(|| m.get("provider")))
                .and_then(Value::as_str)
                .or(Some(default_provider.as_str())),
        );
        let model = model_sel
            .and_then(|m| m.get("model"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        out.push(RawThread {
            thread_id,
            project_id,
            title: title.trim().to_owned(),
            created_at,
            updated_at,
            settled,
            settled_at,
            pinned,
            pinned_at,
            provider,
            model,
            v2: true,
        });
    }
    Ok(out)
}

fn load_threads_v1(conn: &Connection) -> Result<Vec<RawThread>, String> {
    let has_archived = column_exists(conn, "projection_threads", "archived_at");
    let has_settled = column_exists(conn, "projection_threads", "settled_at");
    let has_pinned = column_exists(conn, "projection_threads", "pinned_at");
    let arch_expr = if has_archived { "archived_at" } else { "NULL" };
    let settled_expr = if has_settled { "settled_at" } else { "NULL" };
    let pinned_expr = if has_pinned { "pinned_at" } else { "NULL" };
    let sql = format!(
        "SELECT thread_id, project_id, title, created_at, updated_at, {arch_expr}, {settled_expr}, {pinned_expr}
         FROM projection_threads
         WHERE deleted_at IS NULL
         ORDER BY updated_at DESC"
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| format!("reading T3 Code threads: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
            ))
        })
        .map_err(|e| format!("querying T3 Code threads: {e}"))?;
    let mut out = Vec::new();
    for row in rows.flatten() {
        let (thread_id, project_id, title, created_s, updated_s, arch_s, settled_s, pinned_s) = row;
        if thread_id.starts_with("thread:subagent:") {
            continue;
        }
        let created_at = parse_iso8601_utc(&created_s).unwrap_or_else(Timestamp::now);
        let updated_at = parse_iso8601_utc(&updated_s).unwrap_or(created_at);
        let settled = arch_s.is_some() || settled_s.is_some();
        let settled_at = arch_s
            .as_deref()
            .and_then(parse_iso8601_utc)
            .or_else(|| settled_s.as_deref().and_then(parse_iso8601_utc))
            .unwrap_or(updated_at);
        let pinned = pinned_s.is_some();
        let pinned_at = pinned_s.as_deref().and_then(parse_iso8601_utc).unwrap_or(updated_at);
        out.push(RawThread {
            thread_id,
            project_id,
            title: title.trim().to_owned(),
            created_at,
            updated_at,
            settled,
            settled_at,
            pinned,
            pinned_at,
            provider: None,
            model: None,
            v2: false,
        });
    }
    Ok(out)
}

fn load_messages(conn: &Connection, thread: &RawThread) -> Result<Vec<RawMessage>, String> {
    if thread.v2 && table_exists(conn, "orchestration_v2_projection_messages") {
        let mut stmt = conn
            .prepare(
                "SELECT message_id, role, created_at, payload_json
                 FROM orchestration_v2_projection_messages
                 WHERE thread_id = ?1
                 ORDER BY created_at ASC, rowid ASC",
            )
            .map_err(|e| format!("reading T3 Code messages: {e}"))?;
        let rows = stmt
            .query_map([&thread.thread_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .map_err(|e| format!("querying T3 Code messages: {e}"))?;
        let mut out = Vec::new();
        for row in rows.flatten() {
            let (msg_id, role, created_s, payload_s) = row;
            let payload: Value = serde_json::from_str(&payload_s).unwrap_or(Value::Null);
            // Skip synthetic background-command notification messages injected into the user role.
            if role == "user" && payload.get("notification").is_some_and(|v| !v.is_null()) {
                continue;
            }
            let Some(text) = payload.get("text").and_then(Value::as_str) else {
                continue;
            };
            if text.trim().is_empty() {
                continue;
            }
            let is_thinking = role == "assistant"
                && (msg_id.contains("%3Athinking%3A")
                    || msg_id.contains(":thinking:")
                    || payload.get("kind").and_then(Value::as_str) == Some("thinking"));
            let created_at = parse_iso8601_utc(&created_s).unwrap_or(thread.created_at);
            out.push(RawMessage { role, text: text.to_owned(), is_thinking, created_at });
        }
        return Ok(out);
    }

    if table_exists(conn, "projection_thread_messages") {
        let mut stmt = conn
            .prepare(
                "SELECT role, text, created_at
                 FROM projection_thread_messages
                 WHERE thread_id = ?1
                 ORDER BY created_at ASC, rowid ASC",
            )
            .map_err(|e| format!("reading T3 Code v1 messages: {e}"))?;
        let rows = stmt
            .query_map([&thread.thread_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
            })
            .map_err(|e| format!("querying T3 Code v1 messages: {e}"))?;
        let mut out = Vec::new();
        for row in rows.flatten() {
            let (role, text, created_s) = row;
            if text.trim().is_empty() {
                continue;
            }
            let created_at = parse_iso8601_utc(&created_s).unwrap_or(thread.created_at);
            out.push(RawMessage { role, text, is_thinking: false, created_at });
        }
        return Ok(out);
    }

    Ok(Vec::new())
}

fn find_matching_tasuke_project<'a>(existing: &'a [Project], raw: &RawProject) -> Option<&'a Project> {
    if let Some(p) = existing.iter().find(|p| p.id == raw.slug) {
        return Some(p);
    }
    let primary = raw.paths.first()?;
    existing.iter().find(|p| p.paths.iter().any(|ep| ep == primary))
}

/// Inspect T3 Code's database and compare against Tasuke's current projects and
/// already-imported conversations. Never writes to either database.
pub fn inspect(db_path: &Path, data_dir: &DataDir) -> Result<T3CodePreview, String> {
    let conn = open_readonly(db_path)?;
    let raw_projects = load_projects(&conn)?;
    let raw_threads = load_threads(&conn)?;
    let imported_ids = Session::imported_external_ids(data_dir, SOURCE_NAME);
    let existing_projects = Memory::load(data_dir).map(|m| m.projects().to_vec()).unwrap_or_default();

    let scratch_ids: HashSet<&str> = raw_projects
        .iter()
        .filter(|p| p.is_scratch)
        .map(|p| p.external_id.as_str())
        .collect();
    let known_non_scratch: HashSet<&str> = raw_projects
        .iter()
        .filter(|p| !p.is_scratch)
        .map(|p| p.external_id.as_str())
        .collect();

    let mut active_by_proj: HashMap<&str, usize> = HashMap::new();
    let mut settled_by_proj: HashMap<&str, usize> = HashMap::new();
    let mut imported_by_proj: HashMap<&str, usize> = HashMap::new();
    let mut scratch_active = 0usize;
    let mut scratch_settled = 0usize;
    let mut scratch_imported = 0usize;

    for t in &raw_threads {
        let already = imported_ids.contains(&t.thread_id);
        if scratch_ids.contains(t.project_id.as_str()) || !known_non_scratch.contains(t.project_id.as_str()) {
            if already {
                scratch_imported += 1;
            }
            if t.settled {
                scratch_settled += 1;
            } else {
                scratch_active += 1;
            }
        } else {
            if already {
                *imported_by_proj.entry(t.project_id.as_str()).or_default() += 1;
            }
            if t.settled {
                *settled_by_proj.entry(t.project_id.as_str()).or_default() += 1;
            } else {
                *active_by_proj.entry(t.project_id.as_str()).or_default() += 1;
            }
        }
    }

    let projects = raw_projects
        .iter()
        .filter(|p| !p.is_scratch)
        .map(|p| T3CodeProjectPreview {
            external_id: p.external_id.clone(),
            slug: p.slug.clone(),
            name: p.name.clone(),
            paths: p.paths.clone(),
            is_scratch: false,
            active_threads: active_by_proj.get(p.external_id.as_str()).copied().unwrap_or(0),
            settled_threads: settled_by_proj.get(p.external_id.as_str()).copied().unwrap_or(0),
            already_imported_threads: imported_by_proj.get(p.external_id.as_str()).copied().unwrap_or(0),
            already_in_tasuke: find_matching_tasuke_project(&existing_projects, p).is_some(),
        })
        .collect();

    Ok(T3CodePreview {
        db_path: db_path.to_path_buf(),
        projects,
        scratch_active_threads: scratch_active,
        scratch_settled_threads: scratch_settled,
        scratch_already_imported: scratch_imported,
    })
}

fn project_selected(raw: &RawProject, filters: &[String]) -> bool {
    if raw.is_scratch {
        return false;
    }
    if filters.is_empty() {
        return true;
    }
    filters.iter().any(|f| {
        let trimmed = f.trim();
        let norm = normalize_project_id(trimmed);
        trimmed == raw.external_id
            || (!norm.is_empty() && norm == raw.slug)
            || trimmed.eq_ignore_ascii_case(&raw.name)
    })
}

/// Import selected projects and conversations from T3 Code into Tasuke.
pub fn import(db_path: &Path, data_dir: &DataDir, opts: &ImportOptions) -> Result<ImportReport, String> {
    let conn = open_readonly(db_path)?;
    let raw_projects = load_projects(&conn)?;
    let raw_threads = load_threads(&conn)?;
    let mut imported_ids = Session::imported_external_ids(data_dir, SOURCE_NAME);
    let mut mem = Memory::load(data_dir).map_err(|e| format!("opening Tasuke memory.db: {e}"))?;

    let mut report = ImportReport { dry_run: opts.dry_run, ..ImportReport::default() };
    let mut external_to_tasuke_slug: HashMap<String, String> = HashMap::new();
    let scratch_ids: HashSet<&str> = raw_projects
        .iter()
        .filter(|p| p.is_scratch)
        .map(|p| p.external_id.as_str())
        .collect();
    let known_non_scratch: HashSet<&str> = raw_projects
        .iter()
        .filter(|p| !p.is_scratch)
        .map(|p| p.external_id.as_str())
        .collect();

    for raw in &raw_projects {
        if !project_selected(raw, &opts.project_ids) {
            continue;
        }
        if let Some(existing) = find_matching_tasuke_project(mem.projects(), raw).cloned() {
            let mut merged_paths = existing.paths.clone();
            let mut changed = false;
            for p in &raw.paths {
                if !merged_paths.contains(p) {
                    merged_paths.push(p.clone());
                    changed = true;
                }
            }
            if changed {
                if !opts.dry_run {
                    mem.upsert_project(&existing.id, &existing.name, &merged_paths, &existing.description)
                        .map_err(|e| format!("updating project {}: {e}", existing.id))?;
                }
                report.projects_updated += 1;
            } else {
                report.projects_existing += 1;
            }
            external_to_tasuke_slug.insert(raw.external_id.clone(), existing.id.clone());
            report.imported_project_slugs.push(existing.id);
        } else {
            if !opts.dry_run {
                let created = mem
                    .upsert_project(&raw.slug, &raw.name, &raw.paths, "")
                    .map_err(|e| format!("creating project {}: {e}", raw.slug))?;
                external_to_tasuke_slug.insert(raw.external_id.clone(), created.id.clone());
                report.imported_project_slugs.push(created.id);
            } else {
                external_to_tasuke_slug.insert(raw.external_id.clone(), raw.slug.clone());
                report.imported_project_slugs.push(raw.slug.clone());
            }
            report.projects_created += 1;
        }
    }

    if opts.threads == ThreadScope::None {
        return Ok(report);
    }

    for thread in &raw_threads {
        if opts.threads == ThreadScope::ActiveOnly && thread.settled {
            continue;
        }
        let is_scratch = scratch_ids.contains(thread.project_id.as_str())
            || !known_non_scratch.contains(thread.project_id.as_str());
        let tasuke_project: Option<String> = if is_scratch {
            if !opts.include_scratch_threads {
                continue;
            }
            None
        } else {
            let Some(slug) = external_to_tasuke_slug.get(&thread.project_id) else {
                continue;
            };
            Some(slug.clone())
        };

        if imported_ids.contains(&thread.thread_id) {
            report.sessions_skipped_existing += 1;
            continue;
        }

        let msgs = load_messages(&conn, thread)?;
        let records = build_session_records(thread, tasuke_project.as_deref(), &msgs);
        let has_turns = records.iter().any(|r| matches!(r, Record::User { .. }));
        if !has_turns {
            report.sessions_skipped_empty += 1;
            continue;
        }

        if !opts.dry_run {
            Session::create_imported(data_dir, thread.created_at, thread.updated_at, &records)
                .map_err(|e| format!("writing imported session for {}: {e}", thread.thread_id))?;
        }
        imported_ids.insert(thread.thread_id.clone());
        report.sessions_imported += 1;
    }

    Ok(report)
}

fn build_session_records(thread: &RawThread, project_slug: Option<&str>, msgs: &[RawMessage]) -> Vec<Record> {
    let mut records = Vec::new();
    records.push(Record::ImportedFrom {
        source: SOURCE_NAME.to_owned(),
        external_id: thread.thread_id.clone(),
        at: Timestamp::now(),
    });
    if let Some(slug) = project_slug {
        records.push(Record::Project { project: Some(slug.to_owned()), at: thread.created_at });
    }
    if !thread.title.trim().is_empty() {
        records.push(Record::Title { title: thread.title.trim().to_owned(), auto: false });
    }

    // Group sequential user -> assistant messages into canonical Tasuke turns.
    struct TurnAcc {
        user_text: String,
        user_at: Timestamp,
        reasoning: Vec<String>,
        replies: Vec<String>,
    }

    let mut turns: Vec<TurnAcc> = Vec::new();
    for m in msgs {
        if m.role == "user" {
            if let Some(last) = turns.last_mut()
                && last.replies.is_empty()
                && last.reasoning.is_empty()
            {
                if !last.user_text.is_empty() {
                    last.user_text.push_str("\n\n");
                }
                last.user_text.push_str(&m.text);
            } else {
                turns.push(TurnAcc {
                    user_text: m.text.clone(),
                    user_at: m.created_at,
                    reasoning: Vec::new(),
                    replies: Vec::new(),
                });
            }
        } else if m.role == "assistant" {
            if turns.is_empty() {
                turns.push(TurnAcc {
                    user_text: "(Imported T3 Code conversation)".into(),
                    user_at: m.created_at,
                    reasoning: Vec::new(),
                    replies: Vec::new(),
                });
            }
            let last = turns.last_mut().unwrap();
            if m.is_thinking {
                last.reasoning.push(m.text.clone());
            } else {
                last.replies.push(m.text.clone());
            }
        }
    }

    for (idx, t) in turns.into_iter().enumerate() {
        let turn = TurnNumber((idx as u32) + 1);
        records.push(Record::User {
            turn,
            text: t.user_text.clone(),
            attachments: Vec::new(),
            at: t.user_at,
        });
        records.push(Record::Message { message: Message::user(t.user_text) });
        records.push(Record::Event {
            turn,
            event: Event::TurnStarted {
                turn,
                provider: thread.provider,
                model: thread.model.clone(),
            },
        });
        for thought in t.reasoning {
            records.push(Record::Event { turn, event: Event::ReasoningDelta { text: thought } });
        }
        let reply = t.replies.join("\n\n");
        if !reply.is_empty() {
            records.push(Record::Event { turn, event: Event::TextDelta { text: reply.clone() } });
            records.push(Record::Message { message: Message::assistant(reply) });
        }
        records.push(Record::Event {
            turn,
            event: Event::TurnFinished {
                reason: FinishReason::Answered,
                usage: Usage::default(),
                decode_tps: None,
                resolved_model: thread.model.clone(),
            },
        });
    }

    if thread.pinned {
        records.push(Record::Pinned { pinned: true, at: thread.pinned_at });
    }
    if thread.settled {
        records.push(Record::Completed { completed: true, at: thread.settled_at });
    }

    records
}

/// Parse an ISO-8601 UTC timestamp like `2026-12-17T21:41:09.123Z` into Unix seconds.
pub(crate) fn parse_iso8601_utc(raw: &str) -> Option<Timestamp> {
    let s = raw.trim();
    if s.len() < 19 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' || (bytes[10] != b'T' && bytes[10] != b' ')
        || bytes[13] != b':' || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: u32 = s[11..13].parse().ok()?;
    let minute: u32 = s[14..16].parse().ok()?;
    let second: u32 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second.min(59));
    if secs < 0 {
        return None;
    }
    Some(Timestamp(secs as u64))
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::random_hex;

    fn make_synthetic_t3_db(path: &Path, root_a: &Path, root_b: &Path) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE projection_projects (
                project_id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                workspace_root TEXT NOT NULL,
                scripts_json TEXT NOT NULL DEFAULT '[]',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                deleted_at TEXT,
                archived_at TEXT,
                tracked_folders_json TEXT NOT NULL DEFAULT '[]'
             );
             CREATE TABLE orchestration_v2_projection_threads (
                thread_id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                title TEXT NOT NULL,
                default_provider TEXT NOT NULL,
                runtime_mode TEXT NOT NULL,
                interaction_mode TEXT NOT NULL,
                active_provider_thread_id TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                archived_at TEXT,
                deleted_at TEXT,
                payload_json TEXT NOT NULL
             );
             CREATE TABLE orchestration_v2_projection_messages (
                message_id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                run_id TEXT,
                node_id TEXT,
                role TEXT NOT NULL,
                streaming INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                payload_json TEXT NOT NULL
             );",
        )
        .unwrap();

        conn.execute(
            "INSERT INTO projection_projects (project_id, title, workspace_root, created_at, updated_at, tracked_folders_json)
             VALUES (?1, ?2, ?3, '2026-11-24T06:00:00Z', '2026-12-17T20:00:00Z', ?4)",
            (
                "proj-sekka",
                "sekka",
                root_a.to_string_lossy().as_ref(),
                format!(
                    r#"[{{"path":"{}","name":"child","discovered":true}}]"#,
                    root_b.display()
                ),
            ),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, title, workspace_root, created_at, updated_at)
             VALUES ('proj-tasuke', 'tasuke', ?1, '2026-12-01T06:00:00Z', '2026-12-17T21:00:00Z')",
            [root_b.to_string_lossy().as_ref()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO projection_projects (project_id, title, workspace_root, created_at, updated_at)
             VALUES ('proj-scratch', 'No project', '/home/scott/.t3/scratch', '2026-11-24T06:00:00Z', '2026-12-01T06:00:00Z')",
            [],
        )
        .unwrap();

        // Active pinned thread in sekka
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES (
                'th-active-1', 'proj-sekka', 'Battery Charge Limit', 'antigravity', 'full-access', 'default',
                NULL, '2026-12-10T10:00:00Z', '2026-12-17T19:00:00Z', NULL, NULL,
                '{\"pinnedAt\":\"2026-12-11T00:00:00Z\",\"modelSelection\":{\"instanceId\":\"antigravity\",\"model\":\"gemini-4-neon\"}}'
             )",
            [],
        )
        .unwrap();
        // Settled thread in sekka
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES (
                'th-settled-1', 'proj-sekka', 'Old Touchpad Fix', 'claudeAgent', 'full-access', 'default',
                NULL, '2026-11-25T10:00:00Z', '2026-11-26T10:00:00Z', NULL, NULL,
                '{\"settledAt\":\"2026-11-26T10:00:00Z\",\"settledOverride\":\"settled\",\"modelSelection\":{\"instanceId\":\"claudeAgent\",\"model\":\"claude-opus-5-5\"}}'
             )",
            [],
        )
        .unwrap();
        // Subagent thread (must be filtered out)
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES (
                'thread:subagent:abc', 'proj-sekka', 'Subagent helper', 'claudeAgent', 'full-access', 'default',
                NULL, '2026-12-10T10:01:00Z', '2026-12-10T10:02:00Z', NULL, NULL,
                '{\"lineage\":{\"parentThreadId\":\"th-active-1\"}}'
             )",
            [],
        )
        .unwrap();
        // Active thread in tasuke
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES (
                'th-tasuke-1', 'proj-tasuke', 'Tasuke QoL', 'claudeAgent', 'full-access', 'default',
                NULL, '2026-12-17T18:00:00Z', '2026-12-17T20:30:00Z', NULL, NULL,
                '{\"modelSelection\":{\"instanceId\":\"claudeAgent\",\"model\":\"claude-opus-5-5\"}}'
             )",
            [],
        )
        .unwrap();
        // Scratch thread
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads VALUES (
                'th-scratch-1', 'proj-scratch', 'Quick scratch question', 'antigravity', 'full-access', 'default',
                NULL, '2026-12-01T08:00:00Z', '2026-12-01T08:05:00Z', NULL, NULL,
                '{}'
             )",
            [],
        )
        .unwrap();

        // Messages for th-active-1 (including notification to skip & thinking block)
        let msgs = [
            ("m1", "th-active-1", "user", "2026-12-10T10:00:01Z", r#"{"text":"Add battery charge limit"}"#),
            ("m2", "th-active-1", "user", "2026-12-10T10:00:02Z", r#"{"text":"Background cmd done","notification":{"kind":"bg"}}"#),
            ("m3", "th-active-1", "assistant", "2026-12-10T10:00:05Z", r#"{"text":"Checking sysfs threshold...","kind":"thinking"}"#),
            ("m4", "th-active-1", "assistant", "2026-12-10T10:00:10Z", r#"{"text":"Implemented charge limit support in Settei."}"#),
            ("m5", "th-settled-1", "user", "2026-11-25T10:00:01Z", r#"{"text":"Fix 13 Pro touchpad"}"#),
            ("m6", "th-settled-1", "assistant", "2026-11-25T10:00:10Z", r#"{"text":"Done."}"#),
            ("m7", "th-tasuke-1", "user", "2026-12-17T18:00:01Z", r#"{"text":"Compare Tasuke to T3 Code"}"#),
            ("m8", "th-tasuke-1", "assistant", "2026-12-17T18:00:10Z", r#"{"text":"Here is how they differ."}"#),
            ("m9", "th-scratch-1", "user", "2026-12-01T08:00:01Z", r#"{"text":"Quick question"}"#),
            ("m10", "th-scratch-1", "assistant", "2026-12-01T08:00:05Z", r#"{"text":"Quick answer."}"#),
        ];
        for (id, tid, role, ts, payload) in msgs {
            conn.execute(
                "INSERT INTO orchestration_v2_projection_messages (message_id, thread_id, role, created_at, updated_at, payload_json)
                 VALUES (?1, ?2, ?3, ?4, ?4, ?5)",
                (id, tid, role, ts, payload),
            )
            .unwrap();
        }
    }

    #[test]
    fn parse_iso8601_utc_matches_known_epochs() {
        assert_eq!(parse_iso8601_utc("1970-01-01T00:00:00Z"), Some(Timestamp(0)));
        assert_eq!(parse_iso8601_utc("2026-12-17T21:41:09.123Z"), Some(Timestamp(1_797_543_669)));
        assert_eq!(parse_iso8601_utc("not-a-date"), None);
    }

    #[test]
    fn inspect_and_import_respect_scope_filters_and_idempotency() {
        let root = std::env::temp_dir().join(format!("tasuke-t3import-{}", random_hex(6)));
        let repo_a = root.join("sekka");
        let repo_b = root.join("tasuke");
        std::fs::create_dir_all(&repo_a).unwrap();
        std::fs::create_dir_all(&repo_b).unwrap();
        let db = root.join("statev2.sqlite");
        make_synthetic_t3_db(&db, &repo_a, &repo_b);
        let data_dir = DataDir::new(root.join("data"));

        let preview = inspect(&db, &data_dir).unwrap();
        assert_eq!(preview.projects.len(), 2, "scratch project must stay separate");
        let sekka = preview.projects.iter().find(|p| p.slug == "sekka").unwrap();
        assert_eq!(sekka.active_threads, 1);
        assert_eq!(sekka.settled_threads, 1);
        assert_eq!(sekka.paths, vec![repo_a.clone()], "auto-discovered child repo must not duplicate into parent");
        assert_eq!(preview.scratch_active_threads, 1);

        // 1. Import only `sekka` with ActiveOnly threads.
        let r1 = import(
            &db,
            &data_dir,
            &ImportOptions {
                project_ids: vec!["sekka".into()],
                include_scratch_threads: false,
                threads: ThreadScope::ActiveOnly,
                dry_run: false,
            },
        )
        .unwrap();
        assert_eq!(r1.projects_created, 1);
        assert_eq!(r1.sessions_imported, 1);

        let sessions = Session::list(&data_dir).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title(), "Battery Charge Limit");
        assert_eq!(sessions[0].project(), Some("sekka"));
        assert!(sessions[0].is_pinned());
        assert!(!sessions[0].is_completed());
        // Handoff sees the imported turn cleanly.
        let handoff = sessions[0]
            .handoff_transcript_between(TurnNumber(0), TurnNumber(2), crate::session::HANDOFF_MAX_CHARS)
            .unwrap();
        assert!(handoff.contains("Add battery charge limit"), "{handoff}");
        assert!(handoff.contains("Implemented charge limit support"), "{handoff}");
        assert!(!handoff.contains("Background cmd done"), "notification messages must be skipped");

        // 2. Re-running with All threads + all projects + scratch imports only the missing ones.
        let r2 = import(
            &db,
            &data_dir,
            &ImportOptions {
                project_ids: Vec::new(),
                include_scratch_threads: true,
                threads: ThreadScope::All,
                dry_run: false,
            },
        )
        .unwrap();
        assert_eq!(r2.projects_created, 1, "only tasuke is new");
        assert_eq!(r2.projects_existing, 1, "sekka already exists");
        assert_eq!(r2.sessions_imported, 3, "settled sekka + active tasuke + scratch");
        assert_eq!(r2.sessions_skipped_existing, 1, "th-active-1 not duplicated");

        let all_sessions = Session::list(&data_dir).unwrap();
        assert_eq!(all_sessions.len(), 4);
        let settled = all_sessions.iter().find(|s| s.title() == "Old Touchpad Fix").unwrap();
        assert!(settled.is_completed());
        let scratch = all_sessions.iter().find(|s| s.title() == "Quick scratch question").unwrap();
        assert_eq!(scratch.project(), None);

        let _ = std::fs::remove_dir_all(&root);
    }
}

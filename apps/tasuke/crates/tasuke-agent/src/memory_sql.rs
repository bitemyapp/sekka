//! Sandboxed raw SQLite access, destructive-change protection, temporal audit
//! trails, safe `REGEXP` matching, and tiered GFS + pre-destructive snapshots
//! for Tasuke's persistent `memory.db`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use regex::RegexBuilder;
use rusqlite::config::DbConfig;
use rusqlite::fallible_iterator::FallibleIterator;
use rusqlite::functions::FunctionFlags;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::limits::Limit;
use rusqlite::types::ValueRef;
use rusqlite::{Batch, Connection, MAIN_DB, OpenFlags, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ids::Timestamp;
use crate::memory::MemoryError;

/// Hard per-query execution timeout enforced by SQLite's VM progress handler.
pub const SQL_TIMEOUT: Duration = Duration::from_secs(2);
/// Maximum database pages (16,384 × 4 KiB = 64 MiB hard file cap).
pub const MAX_DB_PAGES: i64 = 16_384;
/// Maximum size in bytes of any single string, BLOB, or row (1 MiB).
pub const MAX_VALUE_BYTES: i32 = 1_048_576;
/// Maximum SQL payload length accepted from the agent (64 KiB).
pub const MAX_SQL_BYTES: i32 = 65_536;
/// Maximum rows returned to the model from a single `memory_query`.
pub const MAX_QUERY_ROWS: usize = 100;
/// Maximum formatted output bytes returned to the model from `memory_query`.
pub const MAX_QUERY_OUTPUT_BYTES: usize = 12_000;
/// Maximum rows an unapproved `UPDATE` / upsert may modify in one transaction.
/// Exceeding this rolls back the transaction cleanly to prevent accidental
/// bulk overwrites.
pub const MAX_UNAPPROVED_UPDATE_ROWS: usize = 10;
/// Maximum rows retained in `_tasuke_audit`.
const MAX_AUDIT_ROWS: i64 = 1_000;
/// Maximum bytes for the compiled regex NFA/DFA inside SQLite `REGEXP`.
const MAX_REGEX_BYTES: usize = 256 * 1024;
/// Minimum seconds between rolling `recent` snapshots.
const RECENT_INTERVAL_SECS: u64 = 15 * 60;

/// Protected internal/core tables that agent SQL may read (where applicable)
/// but never mutate or drop directly.
pub fn is_protected_table(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "notes"
        || lower == "notes_fts"
        || lower.starts_with("notes_fts_")
        || lower == "kv_state"
        || lower == "projects"
        || lower == "note_projects"
        || lower == "note_sessions"
        || lower.starts_with("_tasuke_")
        || lower.starts_with("sqlite_")
}

/// Internal SQLite catalog tables that SQLite itself updates during legitimate
/// DDL (`CREATE TABLE`, `DROP TABLE`, `ALTER TABLE`) or `AUTOINCREMENT` inserts.
/// Direct user DML on `sqlite_master` / `sqlite_schema` is already blocked by
/// `SQLITE_DBCONFIG_DEFENSIVE = 1` and `SQLITE_DBCONFIG_WRITABLE_SCHEMA = 0`.
fn is_sqlite_internal_catalog(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(lower.as_str(), "sqlite_master" | "sqlite_schema" | "sqlite_temp_master" | "sqlite_temp_schema" | "sqlite_sequence")
}

/// Retention tiers for automated multi-interval backups (Grandfather-Father-Son
/// + rolling recent + pre-destructive safety + user manual).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotTier {
    /// Taken immediately before destructive SQL (`DROP`, `ALTER`, `DELETE`,
    /// approved bulk `UPDATE`) or before restoring an older snapshot.
    Safety,
    /// Explicitly triggered by the user via CLI or GUI.
    Manual,
    /// Rolling short-interval snapshots (every 15 min on mutation).
    Recent,
    /// One snapshot per active UTC hour.
    Hourly,
    /// One snapshot per active UTC day ("Son").
    Daily,
    /// One snapshot per active UTC week ("Father").
    Weekly,
    /// One snapshot per active UTC calendar month ("Grandfather").
    Monthly,
}

impl SnapshotTier {
    pub const PERIODIC: [SnapshotTier; 5] = [
        SnapshotTier::Recent,
        SnapshotTier::Hourly,
        SnapshotTier::Daily,
        SnapshotTier::Weekly,
        SnapshotTier::Monthly,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            SnapshotTier::Safety => "safety",
            SnapshotTier::Manual => "manual",
            SnapshotTier::Recent => "recent",
            SnapshotTier::Hourly => "hourly",
            SnapshotTier::Daily => "daily",
            SnapshotTier::Weekly => "weekly",
            SnapshotTier::Monthly => "monthly",
        }
    }

    pub fn parse(s: &str) -> Option<SnapshotTier> {
        match s {
            "safety" => Some(SnapshotTier::Safety),
            "manual" => Some(SnapshotTier::Manual),
            "recent" => Some(SnapshotTier::Recent),
            "hourly" => Some(SnapshotTier::Hourly),
            "daily" => Some(SnapshotTier::Daily),
            "weekly" => Some(SnapshotTier::Weekly),
            "monthly" => Some(SnapshotTier::Monthly),
            _ => None,
        }
    }

    /// Maximum snapshots retained in this tier before pruning oldest.
    pub fn keep_limit(self) -> usize {
        match self {
            SnapshotTier::Safety => 12,
            SnapshotTier::Manual => 20,
            SnapshotTier::Recent => 8,
            SnapshotTier::Hourly => 24,
            SnapshotTier::Daily => 14,
            SnapshotTier::Weekly => 8,
            SnapshotTier::Monthly => 12,
        }
    }
}

/// Metadata for one on-disk SQLite memory snapshot in `memory-backups/`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotInfo {
    pub filename: String,
    pub tier: SnapshotTier,
    pub created: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub bytes: u64,
}

/// Summary of one agent-created table or view in `memory.db`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomTable {
    pub name: String,
    /// `"table"`, `"view"`, or `"fts5"`.
    pub kind: String,
    pub columns: Vec<String>,
    pub row_count: u64,
}

/// One row from `_tasuke_audit`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: i64,
    pub at: Timestamp,
    pub action: String,
    pub sql_text: String,
    pub rows_changed: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
}

/// One archived row from `_tasuke_note_history`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteHistoryEntry {
    pub seq: i64,
    pub note_id: String,
    pub text: String,
    pub category: String,
    pub tags: Vec<String>,
    pub pinned: bool,
    pub created: Timestamp,
    pub archived_at: Timestamp,
    pub action: String,
}

/// One archived row from `_tasuke_state_history`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateHistoryEntry {
    pub seq: i64,
    pub scope: String,
    pub key: String,
    pub old_value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_value: Option<String>,
    pub changed_at: Timestamp,
}

/// Result of compiling a SQL batch against a schema-only clone with SQLite's
/// native authorizer before touching the live database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SqlClass {
    Empty,
    ReadOnly,
    Write { has_update: bool, tables: Vec<String> },
    Destructive { reasons: Vec<String> },
    Forbidden { reason: String },
}

/// Result of a sandboxed read-only `memory_query`.
#[derive(Clone, Debug, PartialEq)]
pub struct SqlQueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub truncated: bool,
}

impl SqlQueryResult {
    /// Format rows compactly for the model within [`MAX_QUERY_OUTPUT_BYTES`].
    pub fn format_for_model(&self) -> String {
        if self.columns.is_empty() {
            return "Query returned no columns.".to_owned();
        }
        if self.rows.is_empty() {
            return format!("Columns: {}\n(0 rows)", self.columns.join(", "));
        }
        let mut out = String::new();
        out.push_str(&self.columns.join(" | "));
        out.push('\n');
        let mut shown = 0usize;
        let mut cut = self.truncated;
        for row in &self.rows {
            let line = row.iter().map(format_cell).collect::<Vec<_>>().join(" | ");
            if out.len() + line.len() + 1 > MAX_QUERY_OUTPUT_BYTES {
                cut = true;
                break;
            }
            out.push_str(&line);
            out.push('\n');
            shown += 1;
        }
        if cut {
            out.push_str(&format!(
                "(truncated after {shown} row(s); narrow with WHERE, LIMIT, or aggregate with COUNT/GROUP BY)"
            ));
        } else {
            out.push_str(&format!("({shown} row{})", if shown == 1 { "" } else { "s" }));
        }
        out
    }
}

fn format_cell(v: &Value) -> String {
    match v {
        Value::Null => "NULL".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.replace('\n', "\\n"),
        other => other.to_string(),
    }
}

/// Result of a sandboxed `memory_exec` transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqlExecResult {
    pub statements: usize,
    pub rows_changed: usize,
    pub snapshot: Option<String>,
    pub summary: String,
}

/// Initialize the internal version-history and audit tables in `memory.db`.
pub(crate) fn ensure_internal_tables(conn: &Connection) -> Result<(), MemoryError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS _tasuke_note_history (
             seq         INTEGER PRIMARY KEY AUTOINCREMENT,
             note_id     TEXT NOT NULL,
             text        TEXT NOT NULL,
             category    TEXT NOT NULL,
             tags        TEXT NOT NULL,
             pinned      INTEGER NOT NULL,
             created     INTEGER NOT NULL,
             archived_at INTEGER NOT NULL,
             action      TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS _tasuke_state_history (
             seq        INTEGER PRIMARY KEY AUTOINCREMENT,
             scope      TEXT NOT NULL,
             key        TEXT NOT NULL,
             old_value  TEXT NOT NULL,
             new_value  TEXT,
             changed_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS _tasuke_audit (
             id           INTEGER PRIMARY KEY AUTOINCREMENT,
             at           INTEGER NOT NULL,
             action       TEXT NOT NULL,
             sql_text     TEXT NOT NULL,
             rows_changed INTEGER NOT NULL DEFAULT 0,
             snapshot     TEXT
         );",
    )?;
    Ok(())
}

/// Apply defensive SQLite connection flags, runtime resource limits, and the
/// linear-time `REGEXP` scalar function.
pub(crate) fn harden_connection(conn: &Connection, read_only: bool) -> Result<(), MemoryError> {
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true);
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false);
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_WRITABLE_SCHEMA, false);
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_ATTACH_CREATE, false);
    let _ = conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_ATTACH_WRITE, false);

    conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_VALUE_BYTES)?;
    conn.set_limit(Limit::SQLITE_LIMIT_SQL_LENGTH, MAX_SQL_BYTES)?;
    conn.set_limit(Limit::SQLITE_LIMIT_EXPR_DEPTH, 64)?;
    conn.set_limit(Limit::SQLITE_LIMIT_COMPOUND_SELECT, 16)?;
    conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
    conn.set_limit(Limit::SQLITE_LIMIT_TRIGGER_DEPTH, 8)?;

    if read_only {
        conn.pragma_update(None, "query_only", true)?;
    } else {
        let _ = conn.pragma_update(None, "max_page_count", MAX_DB_PAGES);
        let _ = conn.pragma_update(None, "temp_store", "MEMORY");
    }

    register_regexp(conn)?;
    Ok(())
}

/// Register SQLite's `REGEXP` operator backed by Rust's linear-time `regex`
/// engine (immune to catastrophic backtracking) with auxiliary pattern caching.
pub(crate) fn register_regexp(conn: &Connection) -> Result<(), MemoryError> {
    type BoxErr = Box<dyn std::error::Error + Send + Sync + 'static>;
    conn.create_scalar_function(
        "regexp",
        2,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            if matches!(ctx.get_raw(0), ValueRef::Null) || matches!(ctx.get_raw(1), ValueRef::Null) {
                return Ok(None::<bool>);
            }
            let re: Arc<regex::Regex> = ctx.get_or_create_aux(0, |vr| -> Result<_, BoxErr> {
                let pat = vr.as_str()?;
                let compiled = RegexBuilder::new(pat)
                    .size_limit(MAX_REGEX_BYTES)
                    .dfa_size_limit(MAX_REGEX_BYTES)
                    .build()?;
                Ok(compiled)
            })?;
            let matched = match ctx.get_raw(1) {
                ValueRef::Text(bytes) => {
                    let s = std::str::from_utf8(bytes).map_err(|e| rusqlite::Error::UserFunctionError(e.into()))?;
                    re.is_match(s)
                }
                ValueRef::Integer(i) => re.is_match(&i.to_string()),
                ValueRef::Real(f) => re.is_match(&f.to_string()),
                ValueRef::Blob(_) | ValueRef::Null => false,
            };
            Ok(Some(matched))
        },
    )?;
    Ok(())
}

pub(crate) fn install_timeout_handler(conn: &Connection, timeout: Duration) -> Result<(), MemoryError> {
    let deadline = Instant::now() + timeout;
    conn.progress_handler(1000, Some(move || Instant::now() >= deadline))?;
    Ok(())
}

pub(crate) fn clear_progress_handler(conn: &Connection) {
    let _ = conn.progress_handler(0, None::<fn() -> bool>);
}

fn clear_authorizer(conn: &Connection) {
    let _ = conn.authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
}

/// List all agent-created tables, views, and FTS5 virtual tables along with
/// their column names and current row counts.
pub(crate) fn list_custom_tables(conn: &Connection) -> Result<Vec<CustomTable>, MemoryError> {
    let mut vtabs: HashSet<String> = HashSet::new();
    let mut raw: Vec<(String, String, String)> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT name, type, COALESCE(sql, '')
             FROM sqlite_master
             WHERE type IN ('table', 'view')
               AND name NOT LIKE 'sqlite_%'
             ORDER BY name ASC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
        for row in rows {
            let (name, ty, sql) = row?;
            if is_protected_table(&name) {
                continue;
            }
            if sql.trim_start().to_ascii_uppercase().starts_with("CREATE VIRTUAL TABLE") {
                vtabs.insert(name.to_ascii_lowercase());
            }
            raw.push((name, ty, sql));
        }
    }

    let mut out = Vec::new();
    for (name, ty, _sql) in raw {
        let lower = name.to_ascii_lowercase();
        if is_fts_shadow_of(&lower, &vtabs) {
            continue;
        }
        let kind = if vtabs.contains(&lower) {
            "fts5".to_owned()
        } else {
            ty
        };
        let escaped = quote_ident(&name);
        let columns = {
            let mut cstmt = conn.prepare(&format!("PRAGMA table_info({escaped})"))?;
            let crows = cstmt.query_map([], |r| r.get::<_, String>(1))?;
            crows.collect::<Result<Vec<_>, _>>()?
        };
        let row_count = conn
            .query_row(&format!("SELECT COUNT(*) FROM {escaped}"), [], |r| r.get::<_, i64>(0))
            .unwrap_or(0)
            .max(0) as u64;
        out.push(CustomTable { name, kind, columns, row_count });
    }
    Ok(out)
}

fn is_fts_shadow_of(lower_name: &str, vtabs: &HashSet<String>) -> bool {
    for suffix in ["_data", "_idx", "_docsize", "_config", "_content"] {
        if let Some(stem) = lower_name.strip_suffix(suffix)
            && vtabs.contains(stem)
        {
            return true;
        }
    }
    false
}

pub(crate) fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Format a cache-stable schema catalog of agent-created tables for the system
/// prompt (omitting volatile row counts so inserts/updates don't bust LLM
/// prompt caches).
pub(crate) fn schema_catalog_block(conn: &Connection, max_chars: usize) -> String {
    let Ok(tables) = list_custom_tables(conn) else { return String::new() };
    if tables.is_empty() || max_chars < 64 {
        return String::new();
    }
    let header = "Structured tables (query with memory_query, edit with memory_exec):";
    let mut lines = vec![header.to_owned()];
    let mut used = header.len();
    let mut omitted = 0usize;
    for t in &tables {
        let suffix = match t.kind.as_str() {
            "view" => " [view]",
            "fts5" => " [fts5]",
            _ => "",
        };
        let line = format!("- {}({}){suffix}", t.name, t.columns.join(", "));
        if used + line.len() + 1 > max_chars {
            omitted += 1;
            continue;
        }
        used += line.len() + 1;
        lines.push(line);
    }
    if omitted > 0 && used + 48 <= max_chars {
        lines.push(format!("({omitted} more table(s); query sqlite_master to list all)"));
    }
    if lines.len() <= 1 { String::new() } else { lines.join("\n") }
}

/// Run a strictly read-only SQL query against `db_path` using SQLite's
/// read-only open flag, `PRAGMA query_only`, strict read-only authorizer,
/// `REGEXP`, resource limits, and a 2-second VM progress timeout.
pub(crate) fn query_sql(db_path: &Path, sql: &str, cancel: &AtomicBool) -> Result<SqlQueryResult, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    if sql.trim().is_empty() {
        return Err("SQL query is empty".into());
    }
    if sql.len() > MAX_SQL_BYTES as usize {
        return Err(format!("SQL query exceeds {} bytes limit", MAX_SQL_BYTES));
    }

    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| format!("couldn't open memory.db read-only: {e}"))?;
    conn.busy_timeout(Duration::from_secs(2)).map_err(|e| e.to_string())?;
    harden_connection(&conn, true).map_err(|e| e.to_string())?;
    install_timeout_handler(&conn, SQL_TIMEOUT).map_err(|e| e.to_string())?;

    let denied_reason: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let denied_hook = Arc::clone(&denied_reason);
    conn.authorizer(Some(move |ctx: AuthContext<'_>| -> Authorization {
        match ctx.action {
            AuthAction::Select | AuthAction::Read { .. } | AuthAction::Recursive => Authorization::Allow,
            AuthAction::Pragma { pragma_name, pragma_value: None }
                if matches!(
                    pragma_name.to_ascii_lowercase().as_str(),
                    "data_version" | "table_info" | "table_xinfo" | "index_list" | "index_info" | "foreign_key_list"
                ) =>
            {
                // FTS5 queries invoke `PRAGMA data_version` internally, and
                // read-only schema pragmas are useful for table inspection.
                Authorization::Allow
            }
            AuthAction::Function { function_name } => {
                if function_name.eq_ignore_ascii_case("load_extension") {
                    *denied_hook.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some("load_extension is forbidden".into());
                    Authorization::Deny
                } else {
                    Authorization::Allow
                }
            }
            other => {
                *denied_hook.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(format!("memory_query is read-only ({other:?} is not allowed; use memory_exec for writes)"));
                Authorization::Deny
            }
        }
    }))
    .map_err(|e| e.to_string())?;

    let mut batch = Batch::new(&conn, sql);
    let mut last_result: Option<SqlQueryResult> = None;
    let mut count = 0usize;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let stmt = match batch.next() {
            Ok(Some(s)) => s,
            Ok(None) => break,
            Err(e) => {
                if let Some(reason) = denied_reason.lock().unwrap_or_else(|x| x.into_inner()).take() {
                    return Err(reason);
                }
                return Err(format_sqlite_error(e));
            }
        };
        count += 1;
        if count > 1 {
            return Err("memory_query accepts a single SELECT statement at a time".into());
        }
        let columns: Vec<String> = stmt.column_names().into_iter().map(str::to_owned).collect();
        let col_count = columns.len();
        let mut stmt = stmt;
        let mut rows_iter = match stmt.query([]) {
            Ok(r) => r,
            Err(e) => {
                if let Some(reason) = denied_reason.lock().unwrap_or_else(|x| x.into_inner()).take() {
                    return Err(reason);
                }
                return Err(format_sqlite_error(e));
            }
        };
        let mut rows = Vec::new();
        let mut truncated = false;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            match rows_iter.next() {
                Ok(Some(row)) => {
                    if rows.len() >= MAX_QUERY_ROWS {
                        truncated = true;
                        break;
                    }
                    let mut vals = Vec::with_capacity(col_count);
                    for i in 0..col_count {
                        let v = match row.get_ref(i) {
                            Ok(ValueRef::Null) => Value::Null,
                            Ok(ValueRef::Integer(n)) => json!(n),
                            Ok(ValueRef::Real(f)) => json!(f),
                            Ok(ValueRef::Text(b)) => Value::String(String::from_utf8_lossy(b).into_owned()),
                            Ok(ValueRef::Blob(b)) => Value::String(format!("<blob {} bytes>", b.len())),
                            Err(_) => Value::Null,
                        };
                        vals.push(v);
                    }
                    rows.push(vals);
                }
                Ok(None) => break,
                Err(e) => {
                    if let Some(reason) = denied_reason.lock().unwrap_or_else(|x| x.into_inner()).take() {
                        return Err(reason);
                    }
                    return Err(format_sqlite_error(e));
                }
            }
        }
        last_result = Some(SqlQueryResult { columns, rows, truncated });
    }
    last_result.ok_or_else(|| "SQL query is empty".into())
}

#[derive(Default)]
struct InspectState {
    forbidden: Option<String>,
    destructive: Vec<String>,
    write_tables: Vec<String>,
    /// Existing + newly created non-protected FTS5 virtual table names (lowercase).
    /// SQLite's `SQLITE_DBCONFIG_DEFENSIVE = 1` already blocks direct user writes
    /// to their `_data/_idx/_docsize/_config/_content` shadow tables; allowing
    /// SQLite's internal FTS5 shadow updates keeps `INSERT` into FTS5 smooth.
    fts_vtabs: HashSet<String>,
    has_write: bool,
    ddl_count: usize,
    has_update: bool,
    has_read: bool,
}

fn known_fts_vtabs(conn: &Connection) -> HashSet<String> {
    let mut out = HashSet::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT name, COALESCE(sql, '') FROM sqlite_master
         WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
    ) else {
        return out;
    };
    if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
        for row in rows.flatten() {
            let (name, sql) = row;
            if !is_protected_table(&name)
                && sql.trim_start().to_ascii_uppercase().starts_with("CREATE VIRTUAL TABLE")
            {
                out.insert(name.to_ascii_lowercase());
            }
        }
    }
    out
}

impl InspectState {
    fn forbid(&mut self, msg: impl Into<String>) -> Authorization {
        if self.forbidden.is_none() {
            self.forbidden = Some(msg.into());
        }
        Authorization::Deny
    }

    fn note_destructive(&mut self, msg: String) {
        if !self.destructive.contains(&msg) {
            self.destructive.push(msg);
        }
    }

    fn note_table(&mut self, table: &str) {
        let t = table.to_owned();
        if !self.write_tables.contains(&t) {
            self.write_tables.push(t);
        }
    }
}

fn authorize_write_action(ctx: AuthContext<'_>, st: &mut InspectState, allow_destructive: bool) -> Authorization {
    match ctx.action {
        AuthAction::Select | AuthAction::Read { .. } | AuthAction::Recursive => {
            st.has_read = true;
            Authorization::Allow
        }
        AuthAction::Function { function_name } => {
            if function_name.eq_ignore_ascii_case("load_extension") {
                st.forbid("load_extension is forbidden")
            } else {
                Authorization::Allow
            }
        }
        AuthAction::Attach { .. } | AuthAction::Detach { .. } => {
            st.forbid("ATTACH / DETACH database is forbidden in memory SQL")
        }
        AuthAction::Pragma { pragma_name, pragma_value: None }
            if pragma_name.eq_ignore_ascii_case("data_version") =>
        {
            // Invoked internally by SQLite's FTS5 virtual table engine.
            Authorization::Allow
        }
        AuthAction::Pragma { .. } => st.forbid("PRAGMA is forbidden in memory SQL"),
        AuthAction::Transaction { .. } | AuthAction::Savepoint { .. } => {
            st.forbid("explicit BEGIN/COMMIT/ROLLBACK/SAVEPOINT is managed automatically by Tasuke")
        }
        AuthAction::Reindex { .. } => {
            // SQLite invokes Reindex internally when creating indexes; rebuilding
            // an index never alters table data or escapes the sandbox.
            Authorization::Allow
        }
        AuthAction::Analyze { table_name } => {
            if is_protected_table(table_name) {
                st.forbid(format!("cannot ANALYZE protected table {table_name:?}"))
            } else {
                Authorization::Allow
            }
        }
        AuthAction::CreateTrigger { .. }
        | AuthAction::DropTrigger { .. }
        | AuthAction::CreateTempTrigger { .. }
        | AuthAction::DropTempTrigger { .. } => st.forbid("triggers are forbidden in memory SQL"),
        AuthAction::CreateTempTable { .. }
        | AuthAction::CreateTempIndex { .. }
        | AuthAction::CreateTempView { .. }
        | AuthAction::DropTempTable { .. }
        | AuthAction::DropTempIndex { .. }
        | AuthAction::DropTempView { .. } => {
            st.forbid("TEMP tables/views are forbidden; use CTEs (WITH ...) or persistent tables")
        }
        AuthAction::CreateVtable { table_name, module_name } => {
            if is_protected_table(table_name) {
                return st.forbid(format!("cannot create protected table {table_name:?}"));
            }
            if !module_name.eq_ignore_ascii_case("fts5") {
                return st.forbid(format!("virtual table module {module_name:?} is forbidden (only fts5 is allowed)"));
            }
            st.fts_vtabs.insert(table_name.to_ascii_lowercase());
            st.has_write = true;
            st.ddl_count += 1;
            st.note_table(table_name);
            Authorization::Allow
        }
        AuthAction::DropVtable { table_name, module_name } => {
            if is_protected_table(table_name) {
                return st.forbid(format!("cannot drop protected table {table_name:?}"));
            }
            if !module_name.eq_ignore_ascii_case("fts5") {
                return st.forbid(format!("cannot drop virtual table module {module_name:?}"));
            }
            st.has_write = true;
            st.ddl_count += 1;
            st.note_destructive(format!("drop virtual table {table_name}"));
            if allow_destructive { Authorization::Allow } else { Authorization::Deny }
        }
        AuthAction::CreateTable { table_name } => {
            if is_sqlite_internal_catalog(table_name)
                || is_fts_shadow_of(&table_name.to_ascii_lowercase(), &st.fts_vtabs)
            {
                return Authorization::Allow;
            }
            if is_protected_table(table_name) {
                return st.forbid(format!("cannot create or overwrite protected table {table_name:?}"));
            }
            st.has_write = true;
            st.ddl_count += 1;
            st.note_table(table_name);
            Authorization::Allow
        }
        AuthAction::CreateIndex { table_name, .. } => {
            if is_protected_table(table_name) {
                return st.forbid(format!("cannot index protected table {table_name:?}"));
            }
            st.has_write = true;
            st.ddl_count += 1;
            st.note_table(table_name);
            Authorization::Allow
        }
        AuthAction::CreateView { view_name } => {
            if is_protected_table(view_name) {
                return st.forbid(format!("cannot create protected view {view_name:?}"));
            }
            st.has_write = true;
            st.ddl_count += 1;
            st.note_table(view_name);
            Authorization::Allow
        }
        AuthAction::Insert { table_name } => {
            if is_sqlite_internal_catalog(table_name)
                || is_fts_shadow_of(&table_name.to_ascii_lowercase(), &st.fts_vtabs)
            {
                return Authorization::Allow;
            }
            if is_protected_table(table_name) {
                return st.forbid(format!(
                    "table {table_name:?} is protected; use remember / update_state for core notes and working state"
                ));
            }
            st.has_write = true;
            st.note_table(table_name);
            Authorization::Allow
        }
        AuthAction::Update { table_name, .. } => {
            if is_sqlite_internal_catalog(table_name)
                || is_fts_shadow_of(&table_name.to_ascii_lowercase(), &st.fts_vtabs)
            {
                return Authorization::Allow;
            }
            if is_protected_table(table_name) {
                return st.forbid(format!(
                    "table {table_name:?} is protected; use remember / update_state for core notes and working state"
                ));
            }
            st.has_write = true;
            st.has_update = true;
            st.note_table(table_name);
            Authorization::Allow
        }
        AuthAction::Delete { table_name } => {
            if is_sqlite_internal_catalog(table_name) {
                // Allowed only as an internal side-effect of DROP TABLE/VIEW/INDEX,
                // which is already authorized as destructive. Direct DML on
                // sqlite_master is blocked by SQLITE_DBCONFIG_DEFENSIVE = 1.
                return if table_name.eq_ignore_ascii_case("sqlite_sequence") {
                    st.forbid("cannot delete from sqlite_sequence")
                } else {
                    Authorization::Allow
                };
            }
            if is_fts_shadow_of(&table_name.to_ascii_lowercase(), &st.fts_vtabs) {
                // Direct user DELETE on FTS5 shadow tables is blocked by
                // SQLITE_DBCONFIG_DEFENSIVE = 1; only FTS5 internal updates hit this.
                return Authorization::Allow;
            }
            if is_protected_table(table_name) {
                return st.forbid(format!(
                    "table {table_name:?} is protected; use forget / update_state to remove notes or working state"
                ));
            }
            st.has_write = true;
            st.note_table(table_name);
            st.note_destructive(format!("delete rows from {table_name}"));
            if allow_destructive { Authorization::Allow } else { Authorization::Deny }
        }
        AuthAction::DropTable { table_name } => {
            if is_fts_shadow_of(&table_name.to_ascii_lowercase(), &st.fts_vtabs) {
                return Authorization::Allow;
            }
            if is_protected_table(table_name) {
                return st.forbid(format!("cannot drop protected table {table_name:?}"));
            }
            st.has_write = true;
            st.ddl_count += 1;
            st.note_destructive(format!("drop table {table_name}"));
            if allow_destructive { Authorization::Allow } else { Authorization::Deny }
        }
        AuthAction::DropView { view_name } => {
            if is_protected_table(view_name) {
                return st.forbid(format!("cannot drop protected view {view_name:?}"));
            }
            st.has_write = true;
            st.ddl_count += 1;
            st.note_destructive(format!("drop view {view_name}"));
            if allow_destructive { Authorization::Allow } else { Authorization::Deny }
        }
        AuthAction::DropIndex { index_name, table_name } => {
            if is_protected_table(table_name) {
                return st.forbid(format!("cannot drop index on protected table {table_name:?}"));
            }
            st.has_write = true;
            st.ddl_count += 1;
            st.note_destructive(format!("drop index {index_name} on {table_name}"));
            if allow_destructive { Authorization::Allow } else { Authorization::Deny }
        }
        AuthAction::AlterTable { table_name, .. } => {
            if is_protected_table(table_name) {
                return st.forbid(format!("cannot alter protected table {table_name:?}"));
            }
            st.has_write = true;
            st.ddl_count += 1;
            st.note_destructive(format!("alter table {table_name}"));
            if allow_destructive { Authorization::Allow } else { Authorization::Deny }
        }
        AuthAction::Unknown { code, .. } => st.forbid(format!("unsupported SQLite operation (code {code})")),
        _ => st.forbid("unsupported SQLite operation"),
    }
}

/// Inspect a SQL batch against an in-memory clone of `conn`'s schema using
/// SQLite's own compiler and authorizer, without taking any write lock on
/// `memory.db`.
pub(crate) fn classify_sql(conn: &Connection, sql: &str) -> SqlClass {
    if sql.trim().is_empty() {
        return SqlClass::Empty;
    }
    if sql.len() > MAX_SQL_BYTES as usize {
        return SqlClass::Forbidden { reason: format!("SQL exceeds {} bytes limit", MAX_SQL_BYTES) };
    }

    let Ok(scratch) = Connection::open_in_memory() else {
        return SqlClass::Forbidden { reason: "couldn't create SQL inspection sandbox".into() };
    };
    // Clone schema definitions (tables, views, indexes) from live memory.db so
    // SQLite compiles multi-statement batches against real columns without
    // touching the real file.
    if let Ok(mut stmt) = conn.prepare(
        "SELECT sql FROM sqlite_master
         WHERE sql IS NOT NULL
           AND type IN ('table', 'view', 'index')
           AND name NOT LIKE 'sqlite_%'
         ORDER BY CASE type WHEN 'table' THEN 0 WHEN 'view' THEN 1 ELSE 2 END",
    ) {
        let mut vtab_stems: HashSet<String> = HashSet::new();
        let ddls: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .ok()
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default();
        for ddl in &ddls {
            let up = ddl.trim_start().to_ascii_uppercase();
            if up.starts_with("CREATE VIRTUAL TABLE")
                && let Some(name) = extract_created_name(ddl)
            {
                vtab_stems.insert(name.to_ascii_lowercase());
            }
        }
        for ddl in &ddls {
            // Skip FTS5 shadow table DDL; creating the virtual table creates them.
            if let Some(name) = extract_created_name(ddl)
                && is_fts_shadow_of(&name.to_ascii_lowercase(), &vtab_stems)
            {
                continue;
            }
            let _ = scratch.execute_batch(ddl);
        }
    }

    if let Err(e) = harden_connection(&scratch, false) {
        return SqlClass::Forbidden { reason: e.to_string() };
    }
    let _ = install_timeout_handler(&scratch, SQL_TIMEOUT);

    let initial = InspectState { fts_vtabs: known_fts_vtabs(conn), ..InspectState::default() };
    let state = Arc::new(Mutex::new(initial));
    let hook_state = Arc::clone(&state);
    if let Err(e) = scratch.authorizer(Some(move |ctx: AuthContext<'_>| -> Authorization {
        let mut st = hook_state.lock().unwrap_or_else(|e| e.into_inner());
        // Pass allow_destructive = true during inspection so we collect EVERY
        // destructive action across the whole batch instead of stopping early.
        authorize_write_action(ctx, &mut st, true)
    })) {
        return SqlClass::Forbidden { reason: e.to_string() };
    }

    let mut batch = Batch::new(&scratch, sql);
    let mut stmt_count = 0usize;
    loop {
        let prev_ddl = state.lock().unwrap_or_else(|e| e.into_inner()).ddl_count;
        match batch.next() {
            Ok(Some(mut stmt)) => {
                stmt_count += 1;
                let expanded = stmt.expanded_sql().unwrap_or_default();
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(reason) = st.forbidden.clone() {
                    return SqlClass::Forbidden { reason };
                }
                check_statement_shape(&expanded, &mut st);
                let did_ddl = st.ddl_count > prev_ddl;
                drop(st);
                if did_ddl {
                    // Execute schema changes on the in-memory clone so later
                    // statements in the same batch (e.g. CREATE TABLE + INSERT)
                    // prepare cleanly against the newly created table.
                    let _ = stmt.raw_execute();
                }
            }
            Ok(None) => break,
            Err(e) => {
                let st = state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(reason) = st.forbidden.clone() {
                    return SqlClass::Forbidden { reason };
                }
                // Let syntax errors surface cleanly at execution time instead of
                // triggering a spurious approval prompt.
                let msg = e.to_string();
                if msg.contains("not authorized") {
                    return SqlClass::Forbidden { reason: msg };
                }
                return SqlClass::Write { has_update: st.has_update, tables: st.write_tables.clone() };
            }
        }
    }

    let st = state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(reason) = &st.forbidden {
        return SqlClass::Forbidden { reason: reason.clone() };
    }
    if stmt_count == 0 {
        return SqlClass::Empty;
    }
    if !st.destructive.is_empty() {
        return SqlClass::Destructive { reasons: st.destructive.clone() };
    }
    if !st.has_write {
        return SqlClass::ReadOnly;
    }
    SqlClass::Write { has_update: st.has_update, tables: st.write_tables.clone() }
}

/// Execute a sandboxed SQL write/schema batch inside an atomic `BEGIN IMMEDIATE`
/// transaction, enforcing authorizer policy, blast-radius rollback on unapproved
/// bulk updates, pre-destructive safety snapshots, audit logging, and tiered
/// backup maintenance.
pub(crate) fn exec_sql(
    conn: &mut Connection,
    db_path: &Path,
    backup_dir: &Path,
    sql: &str,
    allow_destructive: bool,
    cancel: &AtomicBool,
) -> Result<SqlExecResult, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    let class = classify_sql(conn, sql);
    match &class {
        SqlClass::Empty => return Err("SQL statement is empty".into()),
        SqlClass::Forbidden { reason } => return Err(reason.clone()),
        SqlClass::ReadOnly => {
            let res = query_sql(db_path, sql, cancel)?;
            return Ok(SqlExecResult {
                statements: 1,
                rows_changed: 0,
                snapshot: None,
                summary: res.format_for_model(),
            });
        }
        SqlClass::Destructive { reasons } if !allow_destructive => {
            return Err(format!(
                "destructive memory SQL requires approval ({})",
                reasons.join("; ")
            ));
        }
        _ => {}
    }

    let is_destructive = matches!(class, SqlClass::Destructive { .. });
    let has_update = matches!(class, SqlClass::Write { has_update: true, .. });

    // Always capture a pre-destructive safety snapshot before running approved
    // destructive SQL (DROP / ALTER / DELETE / bulk UPDATE).
    let safety_snap = if is_destructive {
        match create_snapshot(conn, backup_dir, SnapshotTier::Safety, Some("pre-destructive"), Timestamp::now()) {
            Ok(info) => Some(info.filename),
            Err(e) => return Err(format!("aborted destructive SQL because pre-change safety snapshot failed: {e}")),
        }
    } else {
        None
    };

    // Ensure tiered periodic backups exist before mutating.
    let _ = maybe_snapshot_tiers(conn, backup_dir, Timestamp::now());

    harden_connection(conn, false).map_err(|e| e.to_string())?;
    let initial = InspectState { fts_vtabs: known_fts_vtabs(conn), ..InspectState::default() };
    conn.execute_batch("BEGIN IMMEDIATE").map_err(|e| format!("couldn't start transaction: {e}"))?;

    let state = Arc::new(Mutex::new(initial));
    let hook_state = Arc::clone(&state);
    if let Err(e) = conn.authorizer(Some(move |ctx: AuthContext<'_>| -> Authorization {
        let mut st = hook_state.lock().unwrap_or_else(|e| e.into_inner());
        authorize_write_action(ctx, &mut st, allow_destructive)
    })) {
        let _ = conn.execute_batch("ROLLBACK");
        return Err(e.to_string());
    }
    if let Err(e) = install_timeout_handler(conn, SQL_TIMEOUT) {
        clear_authorizer(conn);
        let _ = conn.execute_batch("ROLLBACK");
        return Err(e.to_string());
    }

    let before_total = conn.total_changes();
    let mut statements = 0usize;
    let exec_res: Result<(), String> = (|| {
        let mut batch = Batch::new(conn, sql);
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            let mut stmt = match batch.next() {
                Ok(Some(s)) => s,
                Ok(None) => break,
                Err(e) => {
                    if let Some(reason) = state.lock().unwrap_or_else(|x| x.into_inner()).forbidden.clone() {
                        return Err(reason);
                    }
                    return Err(format_sqlite_error(e));
                }
            };
            statements += 1;
            if let Err(e) = stmt.raw_execute() {
                if let Some(reason) = state.lock().unwrap_or_else(|x| x.into_inner()).forbidden.clone() {
                    return Err(reason);
                }
                return Err(format_sqlite_error(e));
            }
        }
        Ok(())
    })();

    clear_progress_handler(conn);
    clear_authorizer(conn);

    if let Err(e) = exec_res {
        let _ = conn.execute_batch("ROLLBACK");
        return Err(e);
    }

    let rows_changed = (conn.total_changes() - before_total) as usize;
    let touched_update = has_update || state.lock().unwrap_or_else(|e| e.into_inner()).has_update;
    if !allow_destructive && touched_update && rows_changed > MAX_UNAPPROVED_UPDATE_ROWS {
        let _ = conn.execute_batch("ROLLBACK");
        return Err(format!(
            "Rolled back: UPDATE/REPLACE would modify {rows_changed} rows (unapproved limit is {MAX_UNAPPROVED_UPDATE_ROWS}). \
             Narrow your WHERE clause or ask the user to approve a bulk update."
        ));
    }

    // Record audit entry inside the same transaction so the audit log is atomic
    // with the mutation itself.
    let audit_action = if is_destructive { "sql_destructive" } else { "sql_exec" };
    let _ = record_audit(conn, audit_action, sql, rows_changed as i64, safety_snap.as_deref());

    conn.execute_batch("COMMIT").map_err(|e| {
        let _ = conn.execute_batch("ROLLBACK");
        format!("commit failed: {e}")
    })?;

    let mut summary = format!(
        "Executed {statements} SQL statement{} ({rows_changed} row{} affected).",
        if statements == 1 { "" } else { "s" },
        if rows_changed == 1 { "" } else { "s" },
    );
    if let Some(snap) = &safety_snap {
        summary.push_str(&format!(" Safety snapshot saved: {snap}."));
    }

    Ok(SqlExecResult { statements, rows_changed, snapshot: safety_snap, summary })
}

pub(crate) fn record_audit(
    conn: &Connection,
    action: &str,
    sql_text: &str,
    rows_changed: i64,
    snapshot: Option<&str>,
) -> Result<(), MemoryError> {
    let trimmed: String = sql_text.trim().chars().take(2000).collect();
    let now = Timestamp::now().0 as i64;
    conn.execute(
        "INSERT INTO _tasuke_audit (at, action, sql_text, rows_changed, snapshot)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![now, action, trimmed, rows_changed, snapshot],
    )?;
    let _ = conn.execute(
        "DELETE FROM _tasuke_audit
         WHERE id NOT IN (SELECT id FROM _tasuke_audit ORDER BY id DESC LIMIT ?1)",
        params![MAX_AUDIT_ROWS],
    );
    Ok(())
}

/// Recent entries from `_tasuke_audit` (newest first).
pub(crate) fn list_audit(conn: &Connection, limit: usize) -> Result<Vec<AuditEntry>, MemoryError> {
    let limit = limit.clamp(1, 200) as i64;
    let mut stmt = conn.prepare(
        "SELECT id, at, action, sql_text, rows_changed, snapshot
         FROM _tasuke_audit
         ORDER BY id DESC
         LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit], |r| {
        Ok(AuditEntry {
            id: r.get(0)?,
            at: Timestamp(r.get::<_, i64>(1)?.max(0) as u64),
            action: r.get(2)?,
            sql_text: r.get(3)?,
            rows_changed: r.get(4)?,
            snapshot: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// Recent archived notes from `_tasuke_note_history` (newest first).
pub(crate) fn list_note_history(conn: &Connection, limit: usize) -> Result<Vec<NoteHistoryEntry>, MemoryError> {
    let limit = limit.clamp(1, 200) as i64;
    let mut stmt = conn.prepare(
        "SELECT seq, note_id, text, category, tags, pinned, created, archived_at, action
         FROM _tasuke_note_history
         ORDER BY seq DESC
         LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit], |r| {
        let tags_raw: String = r.get(4)?;
        Ok(NoteHistoryEntry {
            seq: r.get(0)?,
            note_id: r.get(1)?,
            text: r.get(2)?,
            category: r.get(3)?,
            tags: tags_raw.split_whitespace().map(str::to_owned).collect(),
            pinned: r.get::<_, i64>(5)? != 0,
            created: Timestamp(r.get::<_, i64>(6)?.max(0) as u64),
            archived_at: Timestamp(r.get::<_, i64>(7)?.max(0) as u64),
            action: r.get(8)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// Recent overwritten/cleared working state entries from `_tasuke_state_history` (newest first).
pub(crate) fn list_state_history(conn: &Connection, limit: usize) -> Result<Vec<StateHistoryEntry>, MemoryError> {
    let limit = limit.clamp(1, 200) as i64;
    let mut stmt = conn.prepare(
        "SELECT seq, scope, key, old_value, new_value, changed_at
         FROM _tasuke_state_history
         ORDER BY seq DESC
         LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit], |r| {
        Ok(StateHistoryEntry {
            seq: r.get(0)?,
            scope: r.get(1)?,
            key: r.get(2)?,
            old_value: r.get(3)?,
            new_value: r.get(4)?,
            changed_at: Timestamp(r.get::<_, i64>(5)?.max(0) as u64),
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

// ---------------------------------------------------------------------------
// Tiered GFS + Pre-Destructive Snapshots (SQLite Online Backup API)
// ---------------------------------------------------------------------------

/// List all valid snapshots in `backup_dir`, newest first.
pub(crate) fn list_snapshots(backup_dir: &Path) -> Vec<SnapshotInfo> {
    let Ok(entries) = std::fs::read_dir(backup_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else { continue };
        let Some((tier, created, label)) = parse_snapshot_filename(&name) else { continue };
        let bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
        out.push(SnapshotInfo { filename: name, tier, created, label, bytes });
    }
    out.sort_by(|a, b| b.created.0.cmp(&a.created.0).then_with(|| b.filename.cmp(&a.filename)));
    out
}

/// Create any periodic GFS snapshots (`recent`, `hourly`, `daily`, `weekly`,
/// `monthly`) that are currently due at `now`. Runs SQLite's online backup
/// once and hard-links (or copies) across co-due tiers.
pub(crate) fn maybe_snapshot_tiers(
    conn: &Connection,
    backup_dir: &Path,
    now: Timestamp,
) -> Result<Vec<SnapshotInfo>, MemoryError> {
    let existing = list_snapshots(backup_dir);
    let mut due = Vec::new();
    for tier in SnapshotTier::PERIODIC {
        if tier_is_due(tier, &existing, now) {
            due.push(tier);
        }
    }
    if due.is_empty() {
        return Ok(Vec::new());
    }

    std::fs::create_dir_all(backup_dir)?;
    let tmp = backup_dir.join(format!(".tmp-backup-{}-{}.db", now.0, crate::ids::random_hex(4)));
    let backup_res = conn.backup(MAIN_DB, &tmp, None);
    if let Err(e) = backup_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }

    let mut created = Vec::new();
    let mut first_path: Option<PathBuf> = None;
    for tier in due {
        let target = unique_snapshot_path(backup_dir, tier, now, None);
        if let Some(primary) = &first_path {
            if std::fs::hard_link(primary, &target).is_err() {
                std::fs::copy(primary, &target)?;
            }
        } else {
            std::fs::rename(&tmp, &target)?;
            first_path = Some(target.clone());
        }
        let bytes = std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
        let filename = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
        created.push(SnapshotInfo { filename, tier, created: now, label: None, bytes });
        prune_tier(backup_dir, tier);
    }
    let _ = std::fs::remove_file(&tmp);
    Ok(created)
}

/// Immediately create a standalone SQLite snapshot in `tier` (e.g. `Safety` or
/// `Manual`) using SQLite's online backup API.
pub(crate) fn create_snapshot(
    conn: &Connection,
    backup_dir: &Path,
    tier: SnapshotTier,
    label: Option<&str>,
    now: Timestamp,
) -> Result<SnapshotInfo, MemoryError> {
    std::fs::create_dir_all(backup_dir)?;
    let clean_label = label.and_then(sanitize_label);
    let tmp = backup_dir.join(format!(".tmp-backup-{}-{}.db", now.0, crate::ids::random_hex(4)));
    if let Err(e) = conn.backup(MAIN_DB, &tmp, None) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    let target = unique_snapshot_path(backup_dir, tier, now, clean_label.as_deref());
    std::fs::rename(&tmp, &target)?;
    let bytes = std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
    let filename = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
    prune_tier(backup_dir, tier);
    Ok(SnapshotInfo { filename, tier, created: now, label: clean_label, bytes })
}

/// Restore `filename` from `backup_dir` into the live `conn` via SQLite's
/// online restore API, automatically capturing a `Safety` (`pre-restore`)
/// snapshot of the current database first so every restore is itself undoable.
pub(crate) fn restore_snapshot(
    conn: &mut Connection,
    backup_dir: &Path,
    filename: &str,
) -> Result<SnapshotInfo, MemoryError> {
    let snap_path = crate::memory_look::backup_path(backup_dir, filename)?;

    // Held open from here on: saving the current state below drops the oldest
    // safety snapshot, which may be this one, and opening it again by name
    // would then make an empty database and restore that.
    let snap = crate::memory_look::open_backup(&snap_path)
        .map_err(|e| MemoryError::Corrupt(format!("couldn't open snapshot: {e}")))?;
    // Validate the snapshot before touching the live database.
    let status: String = snap
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(|e| MemoryError::Corrupt(format!("snapshot integrity check failed: {e}")))?;
    if !status.eq_ignore_ascii_case("ok") {
        return Err(MemoryError::Corrupt(format!("snapshot failed integrity check: {status}")));
    }

    // Always save current state before overwriting it.
    let pre = create_snapshot(conn, backup_dir, SnapshotTier::Safety, Some("pre-restore"), Timestamp::now())?;

    // Atomically restore over live database via SQLite's online Backup API.
    copy_over(&snap, conn)?;
    ensure_internal_tables(conn)?;
    let _ = record_audit(conn, "restore_snapshot", filename, 0, Some(&pre.filename));
    Ok(pre)
}

/// Make `to` hold what `from` does, all of it or nothing.
fn copy_over(from: &Connection, to: &mut Connection) -> Result<(), MemoryError> {
    let copy = rusqlite::backup::Backup::new(from, to)?;
    for wait in 0..=20 {
        // All the pages at once: it only stops short while someone else is
        // using the memory.
        if copy.step(-1)? == rusqlite::backup::StepResult::Done {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10 * wait));
    }
    Err(MemoryError::Busy)
}

fn tier_is_due(tier: SnapshotTier, existing: &[SnapshotInfo], now: Timestamp) -> bool {
    let latest = existing.iter().filter(|s| s.tier == tier).max_by_key(|s| s.created.0);
    let Some(last) = latest else {
        return true;
    };
    if now.0 < last.created.0 {
        return false;
    }
    match tier {
        SnapshotTier::Recent => now.0.saturating_sub(last.created.0) >= RECENT_INTERVAL_SECS,
        SnapshotTier::Hourly => now.0 / 3600 != last.created.0 / 3600,
        SnapshotTier::Daily => now.0 / 86_400 != last.created.0 / 86_400,
        SnapshotTier::Weekly => now.0 / (86_400 * 7) != last.created.0 / (86_400 * 7),
        SnapshotTier::Monthly => {
            let (ny, nm, _, _, _, _) = utc_ymdhms(now.0);
            let (ly, lm, _, _, _, _) = utc_ymdhms(last.created.0);
            (ny, nm) != (ly, lm)
        }
        SnapshotTier::Safety | SnapshotTier::Manual => true,
    }
}

fn prune_tier(backup_dir: &Path, tier: SnapshotTier) {
    let mut tier_snaps: Vec<SnapshotInfo> =
        list_snapshots(backup_dir).into_iter().filter(|s| s.tier == tier).collect();
    let keep = tier.keep_limit();
    if tier_snaps.len() <= keep {
        return;
    }
    // `list_snapshots` is sorted newest-first; remove everything after `keep`.
    for stale in tier_snaps.drain(keep..) {
        let _ = std::fs::remove_file(backup_dir.join(&stale.filename));
    }
}

fn unique_snapshot_path(backup_dir: &Path, tier: SnapshotTier, now: Timestamp, label: Option<&str>) -> PathBuf {
    let (y, mo, d, h, mi, s) = utc_ymdhms(now.0);
    let stamp = format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}Z");
    let base = match label {
        Some(l) if !l.is_empty() => format!("{}-{stamp}-{}-{l}", tier.as_str(), now.0),
        _ => format!("{}-{stamp}-{}", tier.as_str(), now.0),
    };
    let candidate = backup_dir.join(format!("{base}.db"));
    if !candidate.exists() {
        return candidate;
    }
    backup_dir.join(format!("{base}-{}.db", crate::ids::random_hex(2)))
}

fn sanitize_label(raw: &str) -> Option<String> {
    let clean: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .take(28)
        .collect();
    (!clean.is_empty()).then_some(clean)
}

/// Parse `<tier>-<YYYYMMDD>-<HHMMSSZ>-<epoch>[-<label>].db`.
fn parse_snapshot_filename(name: &str) -> Option<(SnapshotTier, Timestamp, Option<String>)> {
    let stem = name.strip_suffix(".db")?;
    if stem.starts_with('.') {
        return None;
    }
    let mut parts = stem.splitn(5, '-');
    let tier = SnapshotTier::parse(parts.next()?)?;
    let _date = parts.next()?;
    let _time = parts.next()?;
    let epoch: u64 = parts.next()?.parse().ok()?;
    let label = parts.next().filter(|s| !s.is_empty()).map(str::to_owned);
    Some((tier, Timestamp(epoch), label))
}

/// Howard Hinnant's exact proleptic Gregorian UTC decomposition from Unix epoch.
fn utc_ymdhms(epoch: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (epoch / 86_400) as i64;
    let rem = epoch % 86_400;
    let h = (rem / 3600) as u32;
    let mi = ((rem % 3600) / 60) as u32;
    let s = (rem % 60) as u32;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let mo = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let y = if mo <= 2 { y + 1 } else { y };
    (y, mo, d, h, mi, s)
}

// ---------------------------------------------------------------------------
// Minimal comment/quote-aware SQL shape helpers
// ---------------------------------------------------------------------------

/// Inspect one compiled SQL statement for unbounded `UPDATE` (no top-level
/// `WHERE`) and `REPLACE INTO` / `INSERT OR REPLACE` overwrites.
fn check_statement_shape(sql: &str, st: &mut InspectState) {
    let tokens = tokenize_top_level(sql);
    let Some(first) = tokens.first().map(String::as_str) else { return };
    // Skip leading WITH ... CTEs to reach the main verb at depth 0.
    let main_idx = if first == "WITH" {
        tokens
            .iter()
            .position(|t| matches!(t.as_str(), "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "REPLACE"))
            .unwrap_or(0)
    } else {
        0
    };
    let rest = &tokens[main_idx..];
    match rest.first().map(String::as_str) {
        Some("UPDATE") => {
            if !rest.iter().any(|t| t == "WHERE") {
                let target = rest
                    .iter()
                    .skip(1)
                    .find(|t| !matches!(t.as_str(), "OR" | "ABORT" | "FAIL" | "IGNORE" | "REPLACE" | "ROLLBACK"))
                    .cloned()
                    .unwrap_or_else(|| "table".into());
                st.note_destructive(format!("update all rows in {target} without a WHERE clause"));
            }
        }
        Some("REPLACE") => {
            st.has_update = true;
        }
        Some("INSERT") => {
            if rest.len() >= 3 && rest[1] == "OR" && rest[2] == "REPLACE" {
                st.has_update = true;
            }
        }
        _ => {}
    }
}

/// Extract the table/view name from a `CREATE [VIRTUAL] TABLE|VIEW [IF NOT EXISTS] <name>` DDL.
fn extract_created_name(ddl: &str) -> Option<String> {
    let tokens = tokenize_top_level(ddl);
    let mut i = 0;
    if tokens.get(i).map(String::as_str) != Some("CREATE") {
        return None;
    }
    i += 1;
    if matches!(tokens.get(i).map(String::as_str), Some("VIRTUAL" | "TEMP" | "TEMPORARY")) {
        i += 1;
    }
    if !matches!(tokens.get(i).map(String::as_str), Some("TABLE" | "VIEW")) {
        return None;
    }
    i += 1;
    if tokens.get(i).map(String::as_str) == Some("IF")
        && tokens.get(i + 1).map(String::as_str) == Some("NOT")
        && tokens.get(i + 2).map(String::as_str) == Some("EXISTS")
    {
        i += 3;
    }
    tokens.get(i).cloned()
}

/// Lex uppercased SQL words at parenthesis depth 0, skipping comments and
/// string literals so keywords inside strings or subqueries never fool checks.
fn tokenize_top_level(sql: &str) -> Vec<String> {
    let bytes = sql.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut out = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        // Line comment --
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment /* ... */
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        // Single-quoted string literal
        if b == b'\'' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    i += 1;
                    if i < bytes.len() && bytes[i] == b'\'' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            continue;
        }
        // Quoted identifier ("...", `...`, [...])
        if b == b'"' || b == b'`' || b == b'[' {
            let end = if b == b'[' { b']' } else { b };
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i] != end {
                i += 1;
            }
            if depth == 0 && i > start {
                out.push(String::from_utf8_lossy(&bytes[start..i]).to_ascii_uppercase());
            }
            i = (i + 1).min(bytes.len());
            continue;
        }
        if b == b'(' {
            depth += 1;
            i += 1;
            continue;
        }
        if b == b')' {
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if depth == 0 {
                out.push(String::from_utf8_lossy(&bytes[start..i]).to_ascii_uppercase());
            }
            continue;
        }
        i += 1;
    }
    out
}

fn format_sqlite_error(e: rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqliteFailure(err, _) if err.code == rusqlite::ErrorCode::OperationInterrupted => {
            format!("SQL timed out after {}s (add an index, WHERE filter, or LIMIT)", SQL_TIMEOUT.as_secs())
        }
        other => other.to_string(),
    }
}

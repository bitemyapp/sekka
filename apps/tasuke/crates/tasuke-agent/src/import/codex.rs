//! Read-only importer for Codex CLI / App Server sessions (`~/.codex/`).
//!
//! Combines metadata from:
//! - `~/.codex/state_*.sqlite` (`threads` + `thread_spawn_edges`, strictly read-only)
//! - `~/.codex/session_index.jsonl` (append-only thread names)
//! - `~/.codex/sessions/**/rollout-*.jsonl` (full conversation transcripts)
//!
//! Automatically filters out:
//! - spawned subagent threads (`thread_spawn_edges`, `attached_thread_parent_id`, subagent `source`)
//! - injected system/instruction user messages (`# AGENTS.md instructions`, `<environment_context>`, etc.)
//! - sessions originated by T3 Code (`originator == "T3 Code"`, skipped by default unless opted in)

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;
use tasuke_models::CloudProvider;

use super::{
    DiscoveredSession, ImportOptions, ImportPreview, ImportReport, ImportSource, RawMessage, ScanResult,
    build_preview_from_scan, dir_has_jsonl, file_mtime_timestamp, open_sqlite_readonly, parse_iso8601_utc,
    run_import_from_scan, sqlite_column_exists, sqlite_table_exists, text_has_t3code_marker,
};
use crate::ids::Timestamp;
use crate::options::{DataDir, home_dir};

pub const SOURCE_NAME: &str = "codex";

/// Default path to Codex's data directory (`$TASUKE_CODEX_DIR`, else `~/.codex`).
pub fn default_codex_dir() -> PathBuf {
    if let Some(v) = std::env::var_os("TASUKE_CODEX_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(v);
    }
    home_dir().join(".codex")
}

/// True when Codex has session rollouts or a state database on disk.
pub fn is_available() -> bool {
    let dir = default_codex_dir();
    if !dir.is_dir() {
        return false;
    }
    let sessions = dir.join("sessions");
    (sessions.is_dir() && dir_has_jsonl(&sessions, 4, false)) || find_latest_state_db(&dir).is_some()
}

/// Inspect Codex sessions and group them into Tasuke project buckets.
pub fn inspect(
    codex_dir: &Path,
    data_dir: &DataDir,
    include_t3code_sessions: bool,
) -> Result<ImportPreview, String> {
    let scan = scan_codex_dir(codex_dir, include_t3code_sessions)?;
    Ok(build_preview_from_scan(
        ImportSource::Codex,
        codex_dir.to_path_buf(),
        data_dir,
        scan,
    ))
}

/// Import selected projects and Codex sessions into Tasuke.
pub fn import(
    codex_dir: &Path,
    data_dir: &DataDir,
    opts: &ImportOptions,
) -> Result<ImportReport, String> {
    let scan = scan_codex_dir(codex_dir, opts.include_t3code_sessions)?;
    run_import_from_scan(
        ImportSource::Codex,
        "(Imported Codex conversation)",
        data_dir,
        opts,
        scan,
    )
}

#[derive(Clone, Debug, Default)]
struct SqliteThreadMeta {
    rollout_path: Option<PathBuf>,
    cwd: Option<PathBuf>,
    title: Option<String>,
    model: Option<String>,
    git_origin_url: Option<String>,
    originator: Option<String>,
    source: Option<String>,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
    archived: bool,
    archived_at: Option<Timestamp>,
    pinned: bool,
    is_child: bool,
}

fn find_latest_state_db(codex_dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(codex_dir).ok()?;
    let mut best: Option<(u32, PathBuf)> = None;
    for e in entries.filter_map(Result::ok) {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(rest) = name.strip_prefix("state_").and_then(|r| r.strip_suffix(".sqlite"))
            && let Ok(ver) = rest.parse::<u32>()
            && best.as_ref().is_none_or(|(b, _)| ver > *b)
        {
            best = Some((ver, p));
        }
    }
    best.map(|(_, p)| p)
}

fn normalize_unix_ts(raw: i64) -> Option<Timestamp> {
    if raw <= 0 {
        return None;
    }
    // Codex stores some timestamps in seconds and newer `*_ms` columns in milliseconds.
    let secs = if raw > 10_000_000_000 { raw / 1_000 } else { raw };
    u64::try_from(secs).ok().map(Timestamp)
}

fn load_sqlite_meta(codex_dir: &Path) -> (HashMap<String, SqliteThreadMeta>, HashSet<String>) {
    let mut threads = HashMap::new();
    let mut spawned_children = HashSet::new();
    let Some(db_path) = find_latest_state_db(codex_dir) else {
        return (threads, spawned_children);
    };
    let Ok(conn) = open_sqlite_readonly(&db_path, "Codex") else {
        return (threads, spawned_children);
    };

    if sqlite_table_exists(&conn, "thread_spawn_edges")
        && let Ok(mut stmt) = conn.prepare("SELECT child_thread_id FROM thread_spawn_edges")
        && let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0))
    {
        for id in rows.flatten() {
            spawned_children.insert(id);
        }
    }

    if !sqlite_table_exists(&conn, "threads") {
        return (threads, spawned_children);
    }

    let col = |name: &str, fallback: &str| {
        if sqlite_column_exists(&conn, "threads", name) {
            name.to_owned()
        } else {
            fallback.to_owned()
        }
    };
    let sql = format!(
        "SELECT id, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}
         FROM threads",
        col("rollout_path", "''"),
        col("cwd", "''"),
        col("title", "''"),
        col("name", "NULL"),
        col("model", "NULL"),
        col("git_origin_url", "NULL"),
        col("originator", "NULL"),
        col("source", "''"),
        col("created_at", "0"),
        col("updated_at", "0"),
        col("archived", "0"),
        col("archived_at", "NULL"),
        col("is_pinned", "0"),
    );
    let has_parent = sqlite_column_exists(&conn, "threads", "attached_thread_parent_id");
    let full_sql = if has_parent {
        format!(
            "{} , attached_thread_parent_id FROM threads",
            sql.trim_end_matches("FROM threads").trim_end()
        )
    } else {
        format!("{} , NULL FROM threads", sql.trim_end_matches("FROM threads").trim_end())
    };

    if let Ok(mut stmt) = conn.prepare(&full_sql)
        && let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<i64>>(9)?,
                row.get::<_, Option<i64>>(10)?,
                row.get::<_, Option<i64>>(11)?,
                row.get::<_, Option<i64>>(12)?,
                row.get::<_, Option<i64>>(13)?,
                row.get::<_, Option<String>>(14)?,
            ))
        })
    {
        for r in rows.flatten() {
            let (
                id,
                rollout_s,
                cwd_s,
                title_s,
                name_s,
                model_s,
                git_url,
                originator,
                source,
                created_i,
                updated_i,
                archived_i,
                archived_at_i,
                pinned_i,
                parent_id,
            ) = r;
            let best_title = name_s
                .filter(|s| !s.trim().is_empty())
                .or_else(|| title_s.filter(|s| !s.trim().is_empty()));
            threads.insert(
                id,
                SqliteThreadMeta {
                    rollout_path: rollout_s.filter(|s| !s.trim().is_empty()).map(PathBuf::from),
                    cwd: cwd_s.filter(|s| !s.trim().is_empty()).map(PathBuf::from),
                    title: best_title.map(|s| s.trim().to_owned()),
                    model: model_s.filter(|s| !s.trim().is_empty()),
                    git_origin_url: git_url.filter(|s| !s.trim().is_empty()),
                    originator: originator.filter(|s| !s.trim().is_empty()),
                    source: source.filter(|s| !s.trim().is_empty()),
                    created_at: created_i.and_then(normalize_unix_ts),
                    updated_at: updated_i.and_then(normalize_unix_ts),
                    archived: archived_i.unwrap_or(0) != 0,
                    archived_at: archived_at_i.and_then(normalize_unix_ts),
                    pinned: pinned_i.unwrap_or(0) != 0,
                    is_child: parent_id.is_some_and(|s| !s.trim().is_empty()),
                },
            );
        }
    }

    (threads, spawned_children)
}

fn load_session_index_titles(codex_dir: &Path) -> HashMap<String, String> {
    let mut titles = HashMap::new();
    let index_path = codex_dir.join("session_index.jsonl");
    let Ok(file) = File::open(index_path) else {
        return titles;
    };
    for line in BufReader::new(file).lines().flatten() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(obj) = serde_json::from_str::<Value>(trimmed)
            && let Some(id) = obj.get("id").and_then(Value::as_str).filter(|s| !s.is_empty())
            && let Some(name) = obj
                .get("thread_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            titles.insert(id.to_owned(), name.to_owned());
        }
    }
    titles
}

fn collect_rollout_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.filter_map(Result::ok) {
        let p = e.path();
        if p.is_dir() {
            collect_rollout_files(&p, out);
        } else if p.is_file() && p.extension().and_then(|x| x.to_str()) == Some("jsonl") {
            out.push(p);
        }
    }
}

fn scan_codex_dir(codex_dir: &Path, include_t3code_sessions: bool) -> Result<ScanResult, String> {
    if !codex_dir.is_dir() {
        return Err(format!("Codex directory not found at {}", codex_dir.display()));
    }
    let (sql_meta, spawned_children) = load_sqlite_meta(codex_dir);
    let index_titles = load_session_index_titles(codex_dir);

    let mut rollout_paths: Vec<PathBuf> = Vec::new();
    let sessions_dir = codex_dir.join("sessions");
    if sessions_dir.is_dir() {
        collect_rollout_files(&sessions_dir, &mut rollout_paths);
    }
    let archived_dir = codex_dir.join("archived_sessions");
    if archived_dir.is_dir() {
        collect_rollout_files(&archived_dir, &mut rollout_paths);
    }
    // Include any rollout_path referenced by sqlite outside standard folders.
    let mut seen_paths: HashSet<PathBuf> = rollout_paths.iter().cloned().collect();
    for meta in sql_meta.values() {
        if let Some(ref rp) = meta.rollout_path
            && rp.is_file()
            && seen_paths.insert(rp.clone())
        {
            rollout_paths.push(rp.clone());
        }
    }

    let mut scan = ScanResult::default();
    let mut seen_ids = HashSet::new();

    for path in rollout_paths {
        match parse_codex_rollout(
            &path,
            &sql_meta,
            &spawned_children,
            &index_titles,
            include_t3code_sessions,
        ) {
            RolloutOutcome::Session(sess) => {
                if seen_ids.insert(sess.external_id.clone()) {
                    scan.sessions.push(sess);
                }
            }
            RolloutOutcome::SkippedT3Code => scan.skipped_t3code_overlap += 1,
            RolloutOutcome::Skipped => {}
        }
    }

    scan.sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(scan)
}

enum RolloutOutcome {
    Session(DiscoveredSession),
    SkippedT3Code,
    Skipped,
}

fn is_injected_codex_user_block(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "# AGENTS.md instructions",
        "<INSTRUCTIONS>",
        "<environment_context>",
        "<permissions instructions>",
        "<collaboration_mode>",
        "<user_instructions>",
        "<app-context>",
        "<turn_aborted>",
        "<skill>",
    ];
    PREFIXES.iter().any(|p| t.starts_with(p))
}

fn is_subagent_source(val: &Value) -> bool {
    match val {
        Value::String(s) => s.to_ascii_lowercase().contains("subagent"),
        Value::Object(map) => map.keys().any(|k| k.to_ascii_lowercase().contains("subagent")),
        _ => false,
    }
}

fn originator_is_t3code(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower == "t3 code" || lower.contains("t3code") || lower.contains("t3-code")
}

fn parse_codex_rollout(
    path: &Path,
    sql_meta: &HashMap<String, SqliteThreadMeta>,
    spawned_children: &HashSet<String>,
    index_titles: &HashMap<String, String>,
    include_t3code_sessions: bool,
) -> RolloutOutcome {
    let Ok(file) = File::open(path) else {
        return RolloutOutcome::Skipped;
    };
    let mtime = file_mtime_timestamp(path);

    let mut session_id: Option<String> = None;
    let mut cwd: Option<PathBuf> = None;
    let mut git_remote: Option<String> = None;
    let mut model: Option<String> = None;
    let mut created_at: Option<Timestamp> = None;
    let mut updated_at: Option<Timestamp> = None;
    let mut is_t3code = false;
    let mut is_subagent = false;

    let mut resp_messages: Vec<RawMessage> = Vec::new();
    let mut event_messages: Vec<RawMessage> = Vec::new();

    for line in BufReader::new(file).lines().flatten() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let ts = obj.get("timestamp").and_then(Value::as_str).and_then(parse_iso8601_utc);
        if let Some(t) = ts {
            created_at = Some(created_at.map_or(t, |cur| cur.min(t)));
            updated_at = Some(updated_at.map_or(t, |cur| cur.max(t)));
        }

        let rec_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
        let payload = obj.get("payload").unwrap_or(&Value::Null);

        match rec_type {
            "session_meta" => {
                if let Some(id) = payload
                    .get("id")
                    .or_else(|| payload.get("session_id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    session_id = Some(id.to_owned());
                }
                if let Some(c) = payload.get("cwd").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                    cwd = Some(PathBuf::from(c));
                }
                if let Some(orig) = payload.get("originator").and_then(Value::as_str)
                    && originator_is_t3code(orig)
                {
                    is_t3code = true;
                }
                if let Some(src) = payload.get("source")
                    && is_subagent_source(src)
                {
                    is_subagent = true;
                }
                if let Some(repo) = payload
                    .pointer("/git/repository_url")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    git_remote = Some(repo.to_owned());
                }
                if let Some(mts) = payload.get("timestamp").and_then(Value::as_str).and_then(parse_iso8601_utc) {
                    created_at = Some(created_at.map_or(mts, |cur| cur.min(mts)));
                }
            }
            "turn_context" => {
                if let Some(m) = payload.get("model").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                    model = Some(m.to_owned());
                }
                if cwd.is_none()
                    && let Some(c) = payload.get("cwd").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                {
                    cwd = Some(PathBuf::from(c));
                }
            }
            "event_msg" => {
                let ptype = payload.get("type").and_then(Value::as_str).unwrap_or("");
                match ptype {
                    "thread_settings_applied" => {
                        if let Some(m) = payload
                            .pointer("/thread_settings/model")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            model = Some(m.to_owned());
                        }
                    }
                    "user_message" => {
                        if let Some(text) = payload.get("message").and_then(Value::as_str) {
                            let clean = text.trim();
                            if !is_injected_codex_user_block(clean) {
                                if text_has_t3code_marker(clean) {
                                    is_t3code = true;
                                }
                                event_messages.push(RawMessage {
                                    role: "user".into(),
                                    text: clean.to_owned(),
                                    is_thinking: false,
                                    created_at: ts.unwrap_or(mtime),
                                });
                            }
                        }
                    }
                    "agent_message" => {
                        if let Some(text) = payload.get("message").and_then(Value::as_str) {
                            let clean = text.trim();
                            if !clean.is_empty() {
                                event_messages.push(RawMessage {
                                    role: "assistant".into(),
                                    text: clean.to_owned(),
                                    is_thinking: false,
                                    created_at: ts.unwrap_or(mtime),
                                });
                            }
                        }
                    }
                    "agent_reasoning" => {
                        if let Some(text) = payload.get("text").and_then(Value::as_str) {
                            let clean = text.trim();
                            if !clean.is_empty() {
                                event_messages.push(RawMessage {
                                    role: "assistant".into(),
                                    text: clean.to_owned(),
                                    is_thinking: true,
                                    created_at: ts.unwrap_or(mtime),
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
            "response_item" => {
                let ptype = payload.get("type").and_then(Value::as_str).unwrap_or("");
                match ptype {
                    "message" => {
                        let role = payload.get("role").and_then(Value::as_str).unwrap_or("");
                        if role != "user" && role != "assistant" {
                            continue;
                        }
                        let Some(blocks) = payload.get("content").and_then(Value::as_array) else {
                            continue;
                        };
                        let mut parts = Vec::new();
                        for b in blocks {
                            let btype = b.get("type").and_then(Value::as_str).unwrap_or("");
                            if matches!(btype, "input_text" | "output_text" | "text")
                                && let Some(text) = b.get("text").and_then(Value::as_str)
                            {
                                let clean = text.trim();
                                if !clean.is_empty() {
                                    parts.push(clean);
                                }
                            }
                        }
                        if parts.is_empty() {
                            continue;
                        }
                        let joined = parts.join("\n\n");
                        if role == "user" {
                            if is_injected_codex_user_block(&joined) {
                                continue;
                            }
                            if text_has_t3code_marker(&joined) {
                                is_t3code = true;
                            }
                        }
                        resp_messages.push(RawMessage {
                            role: role.to_owned(),
                            text: joined,
                            is_thinking: false,
                            created_at: ts.unwrap_or(mtime),
                        });
                    }
                    "reasoning" => {
                        if let Some(summary) = payload.get("summary").and_then(Value::as_array) {
                            let texts: Vec<&str> = summary
                                .iter()
                                .filter_map(|s| s.get("text").and_then(Value::as_str))
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .collect();
                            if !texts.is_empty() {
                                resp_messages.push(RawMessage {
                                    role: "assistant".into(),
                                    text: texts.join("\n"),
                                    is_thinking: true,
                                    created_at: ts.unwrap_or(mtime),
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    let external_id = session_id.unwrap_or_else(|| {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_owned()
    });
    if external_id.is_empty() || is_subagent || spawned_children.contains(&external_id) {
        return RolloutOutcome::Skipped;
    }

    let meta = sql_meta.get(&external_id);
    if let Some(m) = meta {
        if m.is_child {
            return RolloutOutcome::Skipped;
        }
        if let Some(ref orig) = m.originator
            && originator_is_t3code(orig)
        {
            is_t3code = true;
        }
        if let Some(ref src) = m.source
            && src.to_ascii_lowercase().contains("subagent")
        {
            return RolloutOutcome::Skipped;
        }
    }

    // Prefer response_item messages when they include user turns; fall back to event_msg.
    let resp_has_user = resp_messages.iter().any(|m| m.role == "user");
    let event_has_user = event_messages.iter().any(|m| m.role == "user");
    let messages = if resp_has_user {
        resp_messages
    } else if event_has_user {
        event_messages
    } else {
        return RolloutOutcome::Skipped;
    };

    if is_t3code && !include_t3code_sessions {
        return RolloutOutcome::SkippedT3Code;
    }

    let final_cwd = cwd.or_else(|| meta.and_then(|m| m.cwd.clone()));
    let final_remote = git_remote.or_else(|| meta.and_then(|m| m.git_origin_url.clone()));
    let final_model = model.or_else(|| meta.and_then(|m| m.model.clone()));
    let final_created = created_at
        .or_else(|| meta.and_then(|m| m.created_at))
        .unwrap_or(mtime);
    let final_updated = updated_at
        .or_else(|| meta.and_then(|m| m.updated_at))
        .unwrap_or(mtime)
        .max(final_created);
    let in_archived_dir = path.components().any(|c| c.as_os_str() == "archived_sessions");
    let settled = in_archived_dir || meta.is_some_and(|m| m.archived);
    let settled_at = meta.and_then(|m| m.archived_at).unwrap_or(final_updated);
    let pinned = meta.is_some_and(|m| m.pinned);
    let title = index_titles
        .get(&external_id)
        .cloned()
        .or_else(|| meta.and_then(|m| m.title.clone()))
        .unwrap_or_default();

    RolloutOutcome::Session(DiscoveredSession {
        external_id,
        title,
        cwd: final_cwd,
        git_remote_slug: final_remote,
        created_at: final_created,
        updated_at: final_updated,
        settled,
        settled_at,
        pinned,
        pinned_at: final_updated,
        provider: Some(CloudProvider::OpenAi),
        model: final_model,
        messages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{TurnNumber, random_hex};
    use crate::import::ThreadScope;
    use crate::session::Session;
    use rusqlite::Connection;

    #[test]
    fn codex_importer_reads_sqlite_index_and_rollouts_with_t3code_overlap_filter() {
        let root = std::env::temp_dir().join(format!("tasuke-codex-import-{}", random_hex(6)));
        let repo = root.join("space_game");
        std::fs::create_dir_all(repo.join(".git")).unwrap();

        let codex_dir = root.join("codex");
        let day_dir = codex_dir.join("sessions/2026/12/18");
        std::fs::create_dir_all(&day_dir).unwrap();

        // Write state_5.sqlite with active, archived, subagent, and T3-Code-originated threads.
        let db = Connection::open(codex_dir.join("state_5.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE threads (
                id TEXT PRIMARY KEY,
                rollout_path TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                source TEXT NOT NULL,
                model_provider TEXT NOT NULL,
                cwd TEXT NOT NULL,
                title TEXT NOT NULL,
                archived INTEGER NOT NULL DEFAULT 0,
                archived_at INTEGER,
                git_origin_url TEXT,
                model TEXT,
                name TEXT,
                is_pinned INTEGER NOT NULL DEFAULT 0,
                originator TEXT,
                attached_thread_parent_id TEXT
             );
             CREATE TABLE thread_spawn_edges (
                parent_thread_id TEXT NOT NULL,
                child_thread_id TEXT NOT NULL PRIMARY KEY,
                status TEXT NOT NULL
             );",
        )
        .unwrap();

        let r_active = day_dir.join("rollout-active.jsonl");
        let r_archived = day_dir.join("rollout-archived.jsonl");
        let r_t3 = day_dir.join("rollout-t3.jsonl");
        let r_child = day_dir.join("rollout-child.jsonl");

        std::fs::write(
            &r_active,
            [
                format!(r#"{{"timestamp":"2026-12-18T10:00:00Z","type":"session_meta","payload":{{"id":"codex-1","cwd":"{}","originator":"codex_cli_rs","source":"cli"}}}}"#, repo.display()),
                r#"{"timestamp":"2026-12-18T10:00:01Z","type":"event_msg","payload":{"type":"thread_settings_applied","thread_settings":{"model":"gpt-6.3-astra"}}}"#.into(),
                r##"{"timestamp":"2026-12-18T10:00:02Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions\n<INSTRUCTIONS>rules</INSTRUCTIONS>"}]}}"##.into(),
                r#"{"timestamp":"2026-12-18T10:00:03Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Optimize sky depth shader"}]}}"#.into(),
                r#"{"timestamp":"2026-12-18T10:00:05Z","type":"response_item","payload":{"type":"reasoning","summary":[{"text":"Checking fragment pass"}]}}"#.into(),
                r#"{"timestamp":"2026-12-18T10:00:10Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Reduced overdraw by 40%."}]}}"#.into(),
            ]
            .join("\n"),
        )
        .unwrap();

        std::fs::write(
            &r_archived,
            [
                format!(r#"{{"timestamp":"2026-12-10T10:00:00Z","type":"session_meta","payload":{{"id":"codex-2","cwd":"{}","originator":"codex_cli_rs","source":"cli"}}}}"#, repo.display()),
                r#"{"timestamp":"2026-12-10T10:00:01Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Old shader bug"}]}}"#.into(),
                r#"{"timestamp":"2026-12-10T10:00:05Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Fixed."}]}}"#.into(),
            ]
            .join("\n"),
        )
        .unwrap();

        std::fs::write(
            &r_t3,
            [
                format!(r#"{{"timestamp":"2026-12-18T11:00:00Z","type":"session_meta","payload":{{"id":"codex-t3","cwd":"{}","originator":"T3 Code","source":"vscode"}}}}"#, repo.display()),
                r#"{"timestamp":"2026-12-18T11:00:01Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Run benchmark"}]}}"#.into(),
            ]
            .join("\n"),
        )
        .unwrap();

        std::fs::write(
            &r_child,
            [
                format!(r#"{{"timestamp":"2026-12-18T10:01:00Z","type":"session_meta","payload":{{"id":"codex-child","cwd":"{}","originator":"codex_cli_rs","source":"cli"}}}}"#, repo.display()),
                r#"{"timestamp":"2026-12-18T10:01:01Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Child helper"}]}}"#.into(),
            ]
            .join("\n"),
        )
        .unwrap();

        db.execute(
            "INSERT INTO threads VALUES ('codex-1', ?1, 1797588000, 1797588010, 'cli', 'openai', ?2, 'Sky depth', 0, NULL, NULL, 'gpt-6.3-astra', NULL, 1, 'codex_cli_rs', NULL)",
            (r_active.to_string_lossy().as_ref(), repo.to_string_lossy().as_ref()),
        )
        .unwrap();
        db.execute(
            "INSERT INTO threads VALUES ('codex-2', ?1, 1796896800, 1796896805, 'cli', 'openai', ?2, 'Old shader bug', 1, 1796896900, NULL, 'gpt-6.3-astra', NULL, 0, 'codex_cli_rs', NULL)",
            (r_archived.to_string_lossy().as_ref(), repo.to_string_lossy().as_ref()),
        )
        .unwrap();
        db.execute(
            "INSERT INTO threads VALUES ('codex-t3', ?1, 1797591600, 1797591601, 'vscode', 'openai', ?2, 'T3 benchmark', 0, NULL, NULL, 'gpt-6.3-astra', NULL, 0, 'T3 Code', NULL)",
            (r_t3.to_string_lossy().as_ref(), repo.to_string_lossy().as_ref()),
        )
        .unwrap();
        db.execute(
            "INSERT INTO threads VALUES ('codex-child', ?1, 1797588060, 1797588061, 'cli', 'openai', ?2, 'Child', 0, NULL, NULL, 'gpt-6.3-astra', NULL, 0, 'codex_cli_rs', NULL)",
            (r_child.to_string_lossy().as_ref(), repo.to_string_lossy().as_ref()),
        )
        .unwrap();
        db.execute("INSERT INTO thread_spawn_edges VALUES ('codex-1', 'codex-child', 'completed')", [])
            .unwrap();
        drop(db);

        std::fs::write(
            codex_dir.join("session_index.jsonl"),
            r#"{"id":"codex-1","thread_name":"Sky Depth Optimization","updated_at":"2026-12-18T10:00:10Z"}"#,
        )
        .unwrap();

        let data_dir = DataDir::new(root.join("data"));
        let preview = inspect(&codex_dir, &data_dir, false).unwrap();
        assert_eq!(preview.projects.len(), 1);
        assert_eq!(preview.projects[0].slug, "space_game");
        assert_eq!(preview.projects[0].active_threads, 1);
        assert_eq!(preview.projects[0].settled_threads, 1);
        assert_eq!(preview.skipped_t3code_overlap, 1);

        // With include_t3code_sessions = true, the T3 Code rollout appears too.
        let preview_all = inspect(&codex_dir, &data_dir, true).unwrap();
        assert_eq!(preview_all.projects[0].active_threads, 2);
        assert_eq!(preview_all.skipped_t3code_overlap, 0);

        let report = import(
            &codex_dir,
            &data_dir,
            &ImportOptions {
                project_ids: Vec::new(),
                include_scratch_threads: false,
                threads: ThreadScope::All,
                include_t3code_sessions: false,
                dry_run: false,
            },
        )
        .unwrap();
        assert_eq!(report.projects_created, 1);
        assert_eq!(report.sessions_imported, 2);

        let sessions = Session::list(&data_dir).unwrap();
        assert_eq!(sessions.len(), 2);
        let active = sessions.iter().find(|s| s.title() == "Sky Depth Optimization").unwrap();
        assert!(active.is_pinned());
        assert!(!active.is_completed());
        let handoff = active
            .handoff_transcript_between(TurnNumber(0), TurnNumber(3), crate::session::HANDOFF_MAX_CHARS)
            .unwrap();
        assert!(handoff.contains("Optimize sky depth shader"), "{handoff}");
        assert!(handoff.contains("Reduced overdraw by 40%."), "{handoff}");
        assert!(!handoff.contains("AGENTS.md"), "injected AGENTS.md instructions must be stripped");

        let archived = sessions.iter().find(|s| s.title() == "Old shader bug").unwrap();
        assert!(archived.is_completed());

        let _ = std::fs::remove_dir_all(&root);
    }
}

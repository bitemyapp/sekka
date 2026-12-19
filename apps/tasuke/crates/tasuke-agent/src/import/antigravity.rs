//! Read-only importer for Google Antigravity / AGY conversations
//! (`~/.gemini/antigravity/` and `~/.gemini/antigravity-cli/`).
//!
//! Reads:
//! - `conversation_summaries.db` (strictly read-only SQLite) for titles,
//!   `workspace_uris`, timestamps, archived/killed status, and subagent lineage
//! - `brain/<conversation-id>/.system_generated/logs/transcript_full.jsonl`
//!   (falling back to `transcript.jsonl`) for canonical user & planner turns
//!
//! Automatically filters out:
//! - Tasuke's own Antigravity directory (`~/.local/share/tasuke/antigravity/...`)
//! - conversations already owned natively by Tasuke (`Record::AcpSession`)
//! - subagent / child conversations (`parent_conversation_id != ""` or `nesting_depth > 0`)
//! - harness wrappers (`<USER_REQUEST>...<user_request>...</user_request>`)

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;
use tasuke_models::CloudProvider;

use super::{
    DiscoveredSession, ImportOptions, ImportPreview, ImportReport, ImportSource, RawMessage, ScanResult,
    build_preview_from_scan, dedup_sessions, file_mtime_timestamp, open_sqlite_readonly, parse_iso8601_utc,
    run_import_from_scan, sqlite_column_exists, sqlite_table_exists, text_has_t3code_marker,
};
use crate::ids::Timestamp;
use crate::options::{DataDir, home_dir};
use crate::session::Session;

pub const SOURCE_NAME: &str = "antigravity";

/// Default path shown for Antigravity (`$TASUKE_ANTIGRAVITY_DIR`, else
/// `~/.gemini/antigravity` if present, else `~/.gemini/antigravity-cli`).
pub fn default_antigravity_dir() -> PathBuf {
    if let Some(v) = std::env::var_os("TASUKE_ANTIGRAVITY_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(v);
    }
    let ide = home_dir().join(".gemini/antigravity");
    if ide.is_dir() {
        return ide;
    }
    home_dir().join(".gemini/antigravity-cli")
}

/// All default Antigravity appDataDir locations to scan when no custom override
/// path was supplied.
fn default_roots() -> Vec<PathBuf> {
    if let Some(v) = std::env::var_os("TASUKE_ANTIGRAVITY_DIR").filter(|v| !v.is_empty()) {
        return vec![PathBuf::from(v)];
    }
    let home = home_dir();
    vec![home.join(".gemini/antigravity"), home.join(".gemini/antigravity-cli")]
}

fn root_has_transcripts(root: &Path) -> bool {
    let brain = root.join("brain");
    let Ok(entries) = std::fs::read_dir(&brain) else {
        return false;
    };
    for e in entries.filter_map(Result::ok) {
        let logs = e.path().join(".system_generated/logs");
        if logs.join("transcript.jsonl").is_file() || logs.join("transcript_full.jsonl").is_file() {
            return true;
        }
    }
    false
}

/// True when standalone Antigravity IDE/App or CLI has local conversations on disk.
pub fn is_available() -> bool {
    default_roots().iter().any(|r| r.is_dir() && root_has_transcripts(r))
}

fn resolve_scan_roots(explicit: &Path, data_dir: &DataDir) -> Vec<PathBuf> {
    let tasuke_own = data_dir.path().join("antigravity");
    let tasuke_canon = std::fs::canonicalize(&tasuke_own).unwrap_or(tasuke_own);

    let candidates = if explicit == default_antigravity_dir() {
        default_roots()
    } else {
        vec![explicit.to_path_buf()]
    };

    candidates
        .into_iter()
        .filter(|r| {
            if !r.is_dir() {
                return false;
            }
            let canon = std::fs::canonicalize(r).unwrap_or_else(|_| r.clone());
            !canon.starts_with(&tasuke_canon)
        })
        .collect()
}

/// Inspect Antigravity conversations and group them into Tasuke project buckets.
pub fn inspect(
    agy_dir: &Path,
    data_dir: &DataDir,
    include_t3code_sessions: bool,
) -> Result<ImportPreview, String> {
    let scan = scan_antigravity(agy_dir, data_dir, include_t3code_sessions)?;
    Ok(build_preview_from_scan(
        ImportSource::Antigravity,
        agy_dir.to_path_buf(),
        data_dir,
        scan,
    ))
}

/// Import selected projects and Antigravity conversations into Tasuke.
pub fn import(
    agy_dir: &Path,
    data_dir: &DataDir,
    opts: &ImportOptions,
) -> Result<ImportReport, String> {
    let scan = scan_antigravity(agy_dir, data_dir, opts.include_t3code_sessions)?;
    run_import_from_scan(
        ImportSource::Antigravity,
        "(Imported Antigravity conversation)",
        data_dir,
        opts,
        scan,
    )
}

#[derive(Clone, Debug, Default)]
struct AgySummaryMeta {
    title: Option<String>,
    workspace_paths: Vec<PathBuf>,
    last_modified: Option<Timestamp>,
    settled: bool,
    is_child: bool,
}

fn scan_antigravity(
    agy_dir: &Path,
    data_dir: &DataDir,
    include_t3code_sessions: bool,
) -> Result<ScanResult, String> {
    let roots = resolve_scan_roots(agy_dir, data_dir);
    if roots.is_empty() {
        return Err(format!("Antigravity data directory not found at {}", agy_dir.display()));
    }
    let (_, native_acp_ids) = Session::native_provider_session_ids(data_dir);
    let mut scan = ScanResult::default();

    for root in roots {
        let summaries = load_summaries_db(&root);
        let brain = root.join("brain");
        let Ok(entries) = std::fs::read_dir(&brain) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let conv_dir = entry.path();
            if !conv_dir.is_dir() {
                continue;
            }
            let Some(conv_id) = conv_dir.file_name().and_then(|n| n.to_str()).filter(|s| !s.is_empty()) else {
                continue;
            };
            if native_acp_ids.contains(conv_id) {
                scan.skipped_native_tasuke += 1;
                continue;
            }
            let summary = summaries.get(conv_id);
            if summary.is_some_and(|s| s.is_child) {
                continue;
            }
            let logs = conv_dir.join(".system_generated/logs");
            let transcript_path = if logs.join("transcript_full.jsonl").is_file() {
                logs.join("transcript_full.jsonl")
            } else if logs.join("transcript.jsonl").is_file() {
                logs.join("transcript.jsonl")
            } else {
                continue;
            };

            match parse_agy_transcript(&transcript_path, conv_id, summary, include_t3code_sessions) {
                TranscriptOutcome::Session(sess) => scan.sessions.push(sess),
                TranscriptOutcome::SkippedT3Code => scan.skipped_t3code_overlap += 1,
                TranscriptOutcome::Empty => {}
            }
        }
    }

    scan.sessions = dedup_sessions(scan.sessions);
    scan.sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(scan)
}

fn load_summaries_db(root: &Path) -> HashMap<String, AgySummaryMeta> {
    let mut out = HashMap::new();
    let db_path = root.join("conversation_summaries.db");
    let Ok(conn) = open_sqlite_readonly(&db_path, "Antigravity") else {
        return out;
    };
    if !sqlite_table_exists(&conn, "conversation_summaries") {
        return out;
    }

    let col = |name: &str, fallback: &str| {
        if sqlite_column_exists(&conn, "conversation_summaries", name) {
            name.to_owned()
        } else {
            fallback.to_owned()
        }
    };
    let sql = format!(
        "SELECT conversation_id, {}, {}, {}, {}, {}, {}, {}
         FROM conversation_summaries",
        col("title", "''"),
        col("workspace_uris", "''"),
        col("last_modified_time", "''"),
        col("status", "''"),
        col("parent_conversation_id", "''"),
        col("nesting_depth", "0"),
        col("killed", "0"),
    );

    if let Ok(mut stmt) = conn.prepare(&sql)
        && let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<i64>>(6)?,
                row.get::<_, Option<i64>>(7)?,
            ))
        })
    {
        for r in rows.flatten() {
            let (id, title_s, uris_s, mod_s, status_s, parent_s, depth, killed) = r;
            let is_child = parent_s.is_some_and(|p| !p.trim().is_empty()) || depth.unwrap_or(0) > 0;
            let status_lower = status_s.unwrap_or_default().to_ascii_lowercase();
            let settled = status_lower.contains("archived") || killed.unwrap_or(0) != 0;
            out.insert(
                id,
                AgySummaryMeta {
                    title: title_s.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
                    workspace_paths: parse_workspace_uris(uris_s.as_deref().unwrap_or("")),
                    last_modified: mod_s.as_deref().and_then(parse_iso8601_utc),
                    settled,
                    is_child,
                },
            );
        }
    }
    out
}

fn parse_workspace_uris(raw: &str) -> Vec<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let items: Vec<String> = if trimmed.starts_with('[') {
        serde_json::from_str::<Vec<String>>(trimmed).unwrap_or_default()
    } else {
        trimmed
            .split([',', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let path_str = item
            .strip_prefix("file://")
            .map(percent_decode_path)
            .unwrap_or(item);
        let p = PathBuf::from(path_str.trim());
        if !p.as_os_str().is_empty() && seen.insert(p.clone()) {
            out.push(p);
        }
    }
    out
}

fn percent_decode_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn unwrap_agy_user_input(raw: &str) -> (String, bool) {
    let is_t3 = text_has_t3code_marker(raw);
    // Unwrap `<user_request>...</user_request>` if present inside `<USER_REQUEST>`.
    if let Some((_, rest)) = raw.split_once("<user_request>")
        && let Some((inner, _)) = rest.split_once("</user_request>")
    {
        return (inner.trim().to_owned(), is_t3);
    }
    if let Some((_, rest)) = raw.split_once("<USER_REQUEST>")
        && let Some((inner, _)) = rest.split_once("</USER_REQUEST>")
    {
        return (inner.trim().to_owned(), is_t3);
    }
    (raw.trim().to_owned(), is_t3)
}

enum TranscriptOutcome {
    Session(DiscoveredSession),
    SkippedT3Code,
    Empty,
}

fn parse_agy_transcript(
    path: &Path,
    conv_id: &str,
    summary: Option<&AgySummaryMeta>,
    include_t3code_sessions: bool,
) -> TranscriptOutcome {
    let Ok(file) = File::open(path) else {
        return TranscriptOutcome::Empty;
    };
    let mtime = file_mtime_timestamp(path);

    let mut created_at: Option<Timestamp> = None;
    let mut updated_at: Option<Timestamp> = None;
    let mut model: Option<String> = None;
    let mut messages: Vec<RawMessage> = Vec::new();
    let mut has_user = false;
    let mut is_t3code = false;

    for line in BufReader::new(file).lines().flatten() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let ts = obj.get("created_at").and_then(Value::as_str).and_then(parse_iso8601_utc);
        if let Some(t) = ts {
            created_at = Some(created_at.map_or(t, |cur| cur.min(t)));
            updated_at = Some(updated_at.map_or(t, |cur| cur.max(t)));
        }

        let source = obj.get("source").and_then(Value::as_str).unwrap_or("");
        let step_type = obj.get("type").and_then(Value::as_str).unwrap_or("");

        if source == "USER_EXPLICIT" && step_type == "USER_INPUT" {
            let Some(raw_content) = obj.get("content").and_then(Value::as_str) else {
                continue;
            };
            let (clean, marked_t3) = unwrap_agy_user_input(raw_content);
            if marked_t3 {
                is_t3code = true;
            }
            if clean.is_empty() {
                continue;
            }
            has_user = true;
            messages.push(RawMessage {
                role: "user".into(),
                text: clean,
                is_thinking: false,
                created_at: ts.unwrap_or(mtime),
            });
        } else if source == "MODEL" && step_type == "PLANNER_RESPONSE" {
            if let Some(m) = obj.get("model").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                model = Some(m.to_owned());
            }
            if let Some(thinking) = obj
                .get("thinking")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                messages.push(RawMessage {
                    role: "assistant".into(),
                    text: thinking.to_owned(),
                    is_thinking: true,
                    created_at: ts.unwrap_or(mtime),
                });
            }
            if let Some(content) = obj
                .get("content")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                messages.push(RawMessage {
                    role: "assistant".into(),
                    text: content.to_owned(),
                    is_thinking: false,
                    created_at: ts.unwrap_or(mtime),
                });
            }
        }
    }

    if !has_user {
        return TranscriptOutcome::Empty;
    }
    if is_t3code && !include_t3code_sessions {
        return TranscriptOutcome::SkippedT3Code;
    }

    let created = created_at.unwrap_or(mtime);
    let updated = updated_at
        .or_else(|| summary.and_then(|s| s.last_modified))
        .unwrap_or(mtime)
        .max(created);
    let settled = summary.is_some_and(|s| s.settled);
    let cwd = summary.and_then(|s| s.workspace_paths.first().cloned());
    let title = summary.and_then(|s| s.title.clone()).unwrap_or_default();

    TranscriptOutcome::Session(DiscoveredSession {
        external_id: conv_id.to_owned(),
        title,
        cwd,
        git_remote_slug: None,
        created_at: created,
        updated_at: updated,
        settled,
        settled_at: updated,
        pinned: false,
        pinned_at: updated,
        provider: Some(CloudProvider::Google),
        model,
        messages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{TurnNumber, random_hex};
    use crate::import::ThreadScope;
    use crate::session::Record;
    use rusqlite::Connection;

    #[test]
    fn antigravity_importer_reads_summaries_and_transcripts_and_skips_subagents_and_native() {
        let root = std::env::temp_dir().join(format!("tasuke-agy-import-{}", random_hex(6)));
        let repo = root.join("my project");
        std::fs::create_dir_all(repo.join(".git")).unwrap();

        let agy_dir = root.join("antigravity-cli");
        std::fs::create_dir_all(&agy_dir).unwrap();

        let db = Connection::open(agy_dir.join("conversation_summaries.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                title TEXT NOT NULL DEFAULT '',
                workspace_uris TEXT NOT NULL DEFAULT '',
                last_modified_time TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT '',
                parent_conversation_id TEXT NOT NULL DEFAULT '',
                nesting_depth INTEGER NOT NULL DEFAULT 0,
                killed INTEGER NOT NULL DEFAULT 0
             );",
        )
        .unwrap();

        let uri = format!("[\"file://{}\"]", repo.display().to_string().replace(' ', "%20"));
        db.execute(
            "INSERT INTO conversation_summaries VALUES ('agy-1', 'Unified Importer', ?1, '2026-12-18T12:00:00Z', 'idle', '', 0, 0)",
            [&uri],
        )
        .unwrap();
        db.execute(
            "INSERT INTO conversation_summaries VALUES ('agy-child', 'Subagent', ?1, '2026-12-18T12:01:00Z', 'idle', 'agy-1', 1, 0)",
            [&uri],
        )
        .unwrap();
        db.execute(
            "INSERT INTO conversation_summaries VALUES ('agy-native', 'Owned by Tasuke', ?1, '2026-12-18T12:02:00Z', 'idle', '', 0, 0)",
            [&uri],
        )
        .unwrap();
        drop(db);

        for (cid, prompt, reply) in [
            ("agy-1", "<USER_REQUEST>\n<user_request>\nBuild the importer\n</user_request>\n</USER_REQUEST>", "Importer ready."),
            ("agy-child", "Child task", "Child done."),
            ("agy-native", "Already native", "Native reply."),
        ] {
            let logs = agy_dir.join("brain").join(cid).join(".system_generated/logs");
            std::fs::create_dir_all(&logs).unwrap();
            let lines = [
                serde_json::json!({
                    "step_index": 0,
                    "source": "USER_EXPLICIT",
                    "type": "USER_INPUT",
                    "created_at": "2026-12-18T12:00:00Z",
                    "content": prompt,
                })
                .to_string(),
                serde_json::json!({
                    "step_index": 1,
                    "source": "MODEL",
                    "type": "PLANNER_RESPONSE",
                    "created_at": "2026-12-18T12:00:05Z",
                    "model": "gemini-4-neon-high",
                    "thinking": "Planning module layout",
                    "content": reply,
                })
                .to_string(),
            ]
            .join("\n");
            std::fs::write(logs.join("transcript_full.jsonl"), lines).unwrap();
        }

        let data_dir = DataDir::new(root.join("data"));
        // Register agy-native as an existing Tasuke ACP session so it is excluded.
        Session::create_imported(
            &data_dir,
            Timestamp(100),
            Timestamp(100),
            &[Record::AcpSession {
                session_id: "agy-native".into(),
                synced_turn: Some(TurnNumber(1)),
                at: Timestamp(100),
            }],
        )
        .unwrap();

        let preview = inspect(&agy_dir, &data_dir, false).unwrap();
        assert_eq!(preview.projects.len(), 1);
        assert_eq!(preview.projects[0].slug, "my-project");
        assert_eq!(preview.projects[0].active_threads, 1);
        assert_eq!(preview.skipped_native_tasuke, 1);

        let report = import(
            &agy_dir,
            &data_dir,
            &ImportOptions {
                project_ids: Vec::new(),
                include_scratch_threads: false,
                threads: ThreadScope::ActiveOnly,
                include_t3code_sessions: false,
                dry_run: false,
            },
        )
        .unwrap();
        assert_eq!(report.projects_created, 1);
        assert_eq!(report.sessions_imported, 1);

        let sessions = Session::list(&data_dir).unwrap();
        let imported = sessions.iter().find(|s| s.title() == "Unified Importer").unwrap();
        assert_eq!(imported.project(), Some("my-project"));
        let handoff = imported
            .handoff_transcript_between(TurnNumber(0), TurnNumber(3), crate::session::HANDOFF_MAX_CHARS)
            .unwrap();
        assert!(handoff.contains("Build the importer"), "{handoff}");
        assert!(handoff.contains("Importer ready."), "{handoff}");
        assert!(!handoff.contains("<USER_REQUEST>"), "harness wrapper must be unwrapped");

        let _ = std::fs::remove_dir_all(&root);
    }
}

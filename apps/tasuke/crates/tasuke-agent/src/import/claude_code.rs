//! Read-only importer for standalone Claude Code CLI sessions
//! (`~/.claude/projects/<encoded-cwd>/<session-uuid>.jsonl`).
//!
//! Automatically filters out:
//! - ephemeral temp directories (e.g. `-tmp-t3code-claude-title-*`)
//! - subagent/sidechain records (`isSidechain: true`, `<uuid>/subagents/`)
//! - tool-result-only `user` messages and synthetic local-command echoes
//! - sessions already owned natively by Tasuke (`Record::ClaudeSession`)
//! - optionally, sessions containing T3 Code harness wrappers (skipped by default)

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;
use tasuke_models::CloudProvider;

use super::{
    DiscoveredSession, ImportOptions, ImportPreview, ImportReport, ImportSource, RawMessage, ScanResult,
    build_preview_from_scan, dir_has_jsonl, file_mtime_timestamp, parse_iso8601_utc, run_import_from_scan,
    text_has_t3code_marker,
};
use crate::ids::Timestamp;
use crate::options::{DataDir, home_dir};
use crate::session::Session;

pub const SOURCE_NAME: &str = "claude-code";

/// Default path to Claude Code's projects directory (`$TASUKE_CLAUDE_PROJECTS_DIR`,
/// else `~/.claude/projects`).
pub fn default_projects_dir() -> PathBuf {
    if let Some(v) = std::env::var_os("TASUKE_CLAUDE_PROJECTS_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(v);
    }
    home_dir().join(".claude/projects")
}

fn is_ephemeral_claude_project_dir(dir_name: &str) -> bool {
    dir_name == "-tmp"
        || dir_name.starts_with("-tmp-t3code-")
        || dir_name.starts_with("-var-tmp-t3code-")
        || (dir_name.starts_with("-var-folders-") && dir_name.contains("t3code"))
}

/// True when Claude Code has at least one non-ephemeral session file on disk.
pub fn is_available() -> bool {
    let dir = default_projects_dir();
    dir.is_dir() && dir_has_jsonl(&dir, 1, true)
}

/// Inspect Claude Code sessions and group them into Tasuke project buckets.
pub fn inspect(
    projects_dir: &Path,
    data_dir: &DataDir,
    include_t3code_sessions: bool,
) -> Result<ImportPreview, String> {
    let scan = scan_projects_dir(projects_dir, data_dir, include_t3code_sessions)?;
    Ok(build_preview_from_scan(
        ImportSource::ClaudeCode,
        projects_dir.to_path_buf(),
        data_dir,
        scan,
    ))
}

/// Import selected projects and Claude Code sessions into Tasuke.
pub fn import(
    projects_dir: &Path,
    data_dir: &DataDir,
    opts: &ImportOptions,
) -> Result<ImportReport, String> {
    let scan = scan_projects_dir(projects_dir, data_dir, opts.include_t3code_sessions)?;
    run_import_from_scan(
        ImportSource::ClaudeCode,
        "(Imported Claude Code conversation)",
        data_dir,
        opts,
        scan,
    )
}

fn scan_projects_dir(
    projects_dir: &Path,
    data_dir: &DataDir,
    include_t3code_sessions: bool,
) -> Result<ScanResult, String> {
    if !projects_dir.is_dir() {
        return Err(format!("Claude Code projects directory not found at {}", projects_dir.display()));
    }
    let (native_claude_ids, _) = Session::native_provider_session_ids(data_dir);
    let mut scan = ScanResult::default();

    let entries = std::fs::read_dir(projects_dir)
        .map_err(|e| format!("reading Claude Code projects dir {}: {e}", projects_dir.display()))?;
    for entry in entries.filter_map(Result::ok) {
        let proj_dir = entry.path();
        if !proj_dir.is_dir() {
            continue;
        }
        let dir_name = entry.file_name();
        let dir_str = dir_name.to_string_lossy();
        // Skip ephemeral temp-dir sessions (e.g. T3 Code title generators).
        if is_ephemeral_claude_project_dir(&dir_str) {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&proj_dir) else {
            continue;
        };
        for fentry in files.filter_map(Result::ok) {
            let path = fentry.path();
            if !path.is_file() || path.extension().and_then(|x| x.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()) else {
                continue;
            };
            // Skip agent-* files if any ever land at top level.
            if stem.starts_with("agent-") {
                continue;
            }
            if native_claude_ids.contains(stem) {
                scan.skipped_native_tasuke += 1;
                continue;
            }
            match parse_claude_session(&path, stem, &native_claude_ids, include_t3code_sessions) {
                ParseOutcome::Session(sess) => scan.sessions.push(sess),
                ParseOutcome::SkippedT3Code => scan.skipped_t3code_overlap += 1,
                ParseOutcome::SkippedNative => scan.skipped_native_tasuke += 1,
                ParseOutcome::Empty => {}
            }
        }
    }

    scan.sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(scan)
}

enum ParseOutcome {
    Session(DiscoveredSession),
    SkippedT3Code,
    SkippedNative,
    Empty,
}

fn read_sidecar_custom_title(jsonl_path: &Path, stem: &str) -> Option<String> {
    let sidecar = jsonl_path.parent()?.join(stem).join("custom-title.json");
    let raw = std::fs::read_to_string(sidecar).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    val.get("customTitle")
        .or_else(|| val.get("title"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn is_synthetic_claude_user_text(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return true;
    }
    t.starts_with("<local-command-caveat>")
        || t.starts_with("<local-command-stdout>")
        || t.starts_with("<command-name>")
        || (t.starts_with("<system-reminder>") && t.ends_with("</system-reminder>"))
}

fn extract_claude_user_text(content: &Value) -> Option<String> {
    match content {
        Value::String(s) => {
            let trimmed = s.trim();
            if is_synthetic_claude_user_text(trimmed) {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
        Value::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
                if kind == "text"
                    && let Some(text) = item.get("text").and_then(Value::as_str)
                {
                    let trimmed = text.trim();
                    if !is_synthetic_claude_user_text(trimmed) {
                        parts.push(trimmed.to_owned());
                    }
                }
            }
            if parts.is_empty() { None } else { Some(parts.join("\n\n")) }
        }
        _ => None,
    }
}

fn parse_claude_session(
    path: &Path,
    stem: &str,
    native_claude_ids: &HashSet<String>,
    include_t3code_sessions: bool,
) -> ParseOutcome {
    let Ok(file) = File::open(path) else {
        return ParseOutcome::Empty;
    };
    let mtime = file_mtime_timestamp(path);

    let mut external_id = stem.to_owned();
    let mut cwd: Option<PathBuf> = None;
    let mut custom_title = read_sidecar_custom_title(path, stem);
    let mut summary_title: Option<String> = None;
    let mut model: Option<String> = None;
    let mut created_at: Option<Timestamp> = None;
    let mut updated_at: Option<Timestamp> = None;
    let mut messages: Vec<RawMessage> = Vec::new();
    let mut has_user_turn = false;
    let mut is_t3code = false;

    for line in BufReader::new(file).lines().flatten() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(sid) = obj.get("sessionId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            if native_claude_ids.contains(sid) {
                return ParseOutcome::SkippedNative;
            }
            external_id = sid.to_owned();
        }
        let ts = obj.get("timestamp").and_then(Value::as_str).and_then(parse_iso8601_utc);
        if let Some(t) = ts {
            created_at = Some(created_at.map_or(t, |cur| cur.min(t)));
            updated_at = Some(updated_at.map_or(t, |cur| cur.max(t)));
        }
        if cwd.is_none()
            && let Some(raw_cwd) = obj.get("cwd").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
        {
            cwd = Some(PathBuf::from(raw_cwd));
        }

        let rec_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
        match rec_type {
            "custom-title" => {
                if custom_title.is_none()
                    && let Some(t) = obj
                        .get("customTitle")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    custom_title = Some(t.to_owned());
                }
            }
            "summary" => {
                if let Some(t) = obj
                    .get("summary")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    summary_title = Some(t.to_owned());
                }
            }
            "user" => {
                if obj.get("isSidechain").and_then(Value::as_bool) == Some(true)
                    || obj.get("isMeta").and_then(Value::as_bool) == Some(true)
                {
                    continue;
                }
                let Some(content) = obj.pointer("/message/content") else {
                    continue;
                };
                let Some(text) = extract_claude_user_text(content) else {
                    continue;
                };
                if text_has_t3code_marker(&text) {
                    is_t3code = true;
                }
                has_user_turn = true;
                messages.push(RawMessage {
                    role: "user".into(),
                    text,
                    is_thinking: false,
                    created_at: ts.unwrap_or(mtime),
                });
            }
            "assistant" => {
                if obj.get("isSidechain").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                if let Some(m) = obj
                    .pointer("/message/model")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.starts_with('<'))
                {
                    model = Some(m.to_owned());
                }
                let Some(content) = obj.pointer("/message/content") else {
                    continue;
                };
                let msg_ts = ts.unwrap_or(mtime);
                match content {
                    Value::String(s) if !s.trim().is_empty() => {
                        messages.push(RawMessage {
                            role: "assistant".into(),
                            text: s.trim().to_owned(),
                            is_thinking: false,
                            created_at: msg_ts,
                        });
                    }
                    Value::Array(blocks) => {
                        for block in blocks {
                            match block.get("type").and_then(Value::as_str).unwrap_or("") {
                                "thinking" => {
                                    if let Some(t) = block
                                        .get("thinking")
                                        .and_then(Value::as_str)
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                    {
                                        messages.push(RawMessage {
                                            role: "assistant".into(),
                                            text: t.to_owned(),
                                            is_thinking: true,
                                            created_at: msg_ts,
                                        });
                                    }
                                }
                                "text" => {
                                    if let Some(t) = block
                                        .get("text")
                                        .and_then(Value::as_str)
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                    {
                                        messages.push(RawMessage {
                                            role: "assistant".into(),
                                            text: t.to_owned(),
                                            is_thinking: false,
                                            created_at: msg_ts,
                                        });
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    if !has_user_turn {
        return ParseOutcome::Empty;
    }
    if is_t3code && !include_t3code_sessions {
        return ParseOutcome::SkippedT3Code;
    }

    let created = created_at.unwrap_or(mtime);
    let updated = updated_at.unwrap_or(mtime).max(created);
    let title = custom_title.or(summary_title).unwrap_or_default();

    ParseOutcome::Session(DiscoveredSession {
        external_id,
        title,
        cwd,
        git_remote_slug: None,
        created_at: created,
        updated_at: updated,
        settled: false,
        settled_at: updated,
        pinned: false,
        pinned_at: updated,
        provider: Some(CloudProvider::Anthropic),
        model,
        messages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{TurnNumber, random_hex};
    use crate::import::ThreadScope;
    use crate::memory::Memory;
    use crate::session::Record;

    #[test]
    fn claude_code_importer_sorts_sessions_skips_noise_and_deduplicates_native() {
        let root = std::env::temp_dir().join(format!("tasuke-claude-import-{}", random_hex(6)));
        let repo = root.join("my-app");
        let subdir = repo.join("crates/core");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&subdir).unwrap();

        let claude_dir = root.join("claude-projects");
        let proj_bucket = claude_dir.join("-tmp-my-app");
        let tmp_noise = claude_dir.join("-tmp-t3code-claude-title-xyz");
        std::fs::create_dir_all(&proj_bucket).unwrap();
        std::fs::create_dir_all(&tmp_noise).unwrap();

        // 1. Real standalone Claude session (with sidecar custom-title, tool_result user line, thinking block, and sidechain to ignore)
        let sid_main = "11111111-1111-1111-1111-111111111111";
        std::fs::create_dir_all(proj_bucket.join(sid_main)).unwrap();
        std::fs::write(
            proj_bucket.join(sid_main).join("custom-title.json"),
            r#"{"customTitle":"Refactor Parser"}"#,
        )
        .unwrap();
        let main_jsonl = [
            format!(r#"{{"type":"user","isSidechain":false,"sessionId":"{sid_main}","cwd":"{}","timestamp":"2026-12-12T10:00:00Z","message":{{"role":"user","content":"Clean up the parser module"}}}}"#, subdir.display()),
            format!(r#"{{"type":"assistant","isSidechain":false,"sessionId":"{sid_main}","timestamp":"2026-12-12T10:00:05Z","message":{{"model":"claude-opus-5-5","role":"assistant","content":[{{"type":"thinking","thinking":"Inspecting parser.rs"}},{{"type":"tool_use","id":"t1","name":"Bash","input":{{"command":"ls"}}}}]}}}}"#),
            format!(r#"{{"type":"user","isSidechain":false,"sessionId":"{sid_main}","timestamp":"2026-12-12T10:00:06Z","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"t1","content":"parser.rs"}}]}}}}"#),
            format!(r#"{{"type":"user","isSidechain":true,"sessionId":"{sid_main}","timestamp":"2026-12-12T10:00:07Z","message":{{"role":"user","content":"Subagent sidechain prompt"}}}}"#),
            format!(r#"{{"type":"assistant","isSidechain":false,"sessionId":"{sid_main}","timestamp":"2026-12-12T10:00:10Z","message":{{"model":"claude-opus-5-5","role":"assistant","content":[{{"type":"text","text":"Split parser into lexer and ast."}}]}}}}"#),
        ]
        .join("\n");
        std::fs::write(proj_bucket.join(format!("{sid_main}.jsonl")), main_jsonl).unwrap();

        // 2. Native Tasuke session (must be skipped!)
        let sid_native = "22222222-2222-2222-2222-222222222222";
        std::fs::write(
            proj_bucket.join(format!("{sid_native}.jsonl")),
            format!(r#"{{"type":"user","sessionId":"{sid_native}","cwd":"{}","timestamp":"2026-12-12T11:00:00Z","message":{{"role":"user","content":"Native tasuke turn"}}}}"#, repo.display()),
        )
        .unwrap();

        // 3. T3 Code wrapped session (must be counted as overlap and skipped by default)
        let sid_t3 = "33333333-3333-3333-3333-333333333333";
        std::fs::write(
            proj_bucket.join(format!("{sid_t3}.jsonl")),
            format!(r#"{{"type":"user","sessionId":"{sid_t3}","cwd":"{}","timestamp":"2026-12-12T12:00:00Z","message":{{"role":"user","content":"<t3_code_instructions>...</t3_code_instructions>\nDo X"}}}}"#, repo.display()),
        )
        .unwrap();

        // 4. Ephemeral title noise in -tmp-* dir (must be skipped!)
        std::fs::write(
            tmp_noise.join("44444444-4444-4444-4444-444444444444.jsonl"),
            r#"{"type":"user","cwd":"/tmp/t3code-claude-title-xyz","timestamp":"2026-12-12T12:00:00Z","message":{"role":"user","content":"Generate title"}}"#,
        )
        .unwrap();

        let data_dir = DataDir::new(root.join("data"));
        let mut mem = Memory::load(&data_dir).unwrap();
        mem.upsert_project("my-app", "My App", std::slice::from_ref(&repo), "").unwrap();
        // Record native Tasuke session so sid_native is skipped.
        Session::create_imported(
            &data_dir,
            Timestamp(100),
            Timestamp(100),
            &[Record::ClaudeSession {
                session_id: sid_native.into(),
                synced_turn: Some(TurnNumber(1)),
                at: Timestamp(100),
            }],
        )
        .unwrap();

        let preview = inspect(&claude_dir, &data_dir, false).unwrap();
        assert_eq!(preview.projects.len(), 1);
        assert_eq!(preview.projects[0].slug, "my-app");
        assert!(preview.projects[0].already_in_tasuke);
        assert_eq!(preview.projects[0].active_threads, 1);
        assert_eq!(preview.skipped_native_tasuke, 1);
        assert_eq!(preview.skipped_t3code_overlap, 1);

        let report = import(
            &claude_dir,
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
        assert_eq!(report.sessions_imported, 1);
        assert_eq!(report.projects_existing, 1);

        let sessions = Session::list(&data_dir).unwrap();
        let imported = sessions.iter().find(|s| s.title() == "Refactor Parser").expect("imported session");
        assert_eq!(imported.project(), Some("my-app"));
        let handoff = imported
            .handoff_transcript_between(TurnNumber(0), TurnNumber(3), crate::session::HANDOFF_MAX_CHARS)
            .unwrap();
        assert!(handoff.contains("Clean up the parser module"), "{handoff}");
        assert!(handoff.contains("Split parser into lexer and ast."), "{handoff}");
        assert!(!handoff.contains("Subagent sidechain prompt"), "sidechain must be skipped");
        assert!(!handoff.contains("parser.rs"), "tool_result must not become a user turn");

        // Idempotent re-run skips existing.
        let r2 = import(
            &claude_dir,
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
        assert_eq!(r2.sessions_imported, 0);
        assert_eq!(r2.sessions_skipped_existing, 1);

        let _ = std::fs::remove_dir_all(&root);
    }
}

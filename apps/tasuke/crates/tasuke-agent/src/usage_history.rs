//! Incremental SQLite index over Tasuke's saved session JSONL files
//! (`sessions/*.jsonl` and `sessions/delegated/*.jsonl`) for fast 24h / 7d /
//! 30d / 90d / All token and API-equivalent cost rollups.
//!
//! Each `.jsonl` file is fingerprinted by `(mtime_secs, size_bytes)` so repeat
//! queries only re-scan files that changed since the last refresh.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use rusqlite::{Connection, params};
use tasuke_models::{
    CloudProvider, ModelUsageRow, UsageBucket, UsageRange, UsageReport, UsageTotals, estimate_cost_usd,
    format_bucket_label,
};

use crate::event::Event;
use crate::options::DataDir;
use crate::session::Record;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS indexed_files (
    path TEXT PRIMARY KEY,
    mtime_secs INTEGER NOT NULL,
    size_bytes INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS turn_usage (
    source_path TEXT NOT NULL,
    session_id TEXT NOT NULL,
    turn INTEGER NOT NULL,
    at_secs INTEGER NOT NULL,
    provider TEXT,
    model TEXT NOT NULL,
    prompt_tokens INTEGER NOT NULL,
    cached_tokens INTEGER NOT NULL,
    cache_write_tokens INTEGER NOT NULL,
    completion_tokens INTEGER NOT NULL,
    max_prompt_tokens INTEGER NOT NULL,
    requests INTEGER NOT NULL,
    tool_calls INTEGER NOT NULL,
    llm_seconds REAL NOT NULL,
    PRIMARY KEY (source_path, turn)
);
CREATE INDEX IF NOT EXISTS idx_turn_usage_at ON turn_usage (at_secs);
";

/// Incremental historical usage index stored at `<data_dir>/usage.sqlite3`.
pub struct UsageIndex;

impl UsageIndex {
    pub fn db_path(data_dir: &DataDir) -> PathBuf {
        data_dir.path().join("usage.sqlite3")
    }

    /// Incrementally refresh the usage index for `data_dir` and aggregate a [`UsageReport`].
    pub fn query(data_dir: &DataDir, range: UsageRange, now_secs: u64) -> Result<UsageReport, String> {
        fs::create_dir_all(data_dir.path()).map_err(|e| format!("creating data dir: {e}"))?;
        let db_path = Self::db_path(data_dir);
        let mut conn = Connection::open(&db_path).map_err(|e| format!("opening {}: {e}", db_path.display()))?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
        conn.execute_batch(SCHEMA).map_err(|e| format!("initializing usage schema: {e}"))?;

        refresh_index(&mut conn, data_dir)?;
        aggregate(&conn, range, now_secs)
    }
}

fn collect_session_files(data_dir: &DataDir) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for dir in [data_dir.sessions(), data_dir.sessions().join("delegated")] {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("jsonl") && path.is_file() {
                files.push(path);
            }
        }
    }
    files
}

fn file_stamp(path: &Path) -> Option<(i64, i64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Some((mtime, meta.len() as i64))
}

fn refresh_index(conn: &mut Connection, data_dir: &DataDir) -> Result<(), String> {
    let mut known: HashMap<String, (i64, i64)> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT path, mtime_secs, size_bytes FROM indexed_files")
            .map_err(|e| format!("reading indexed_files: {e}"))?;
        let rows = stmt
            .query_map([], |row| Ok((row.get::<_, String>(0)?, (row.get::<_, i64>(1)?, row.get::<_, i64>(2)?))))
            .map_err(|e| format!("querying indexed_files: {e}"))?;
        for r in rows.flatten() {
            known.insert(r.0, r.1);
        }
    }

    let files = collect_session_files(data_dir);
    let mut seen_paths: HashSet<String> = HashSet::with_capacity(files.len());
    let mut to_index: Vec<(PathBuf, String, i64, i64)> = Vec::new();
    for path in files {
        let key = path.to_string_lossy().into_owned();
        seen_paths.insert(key.clone());
        let Some((mtime, size)) = file_stamp(&path) else { continue };
        if known.get(&key) != Some(&(mtime, size)) {
            to_index.push((path, key, mtime, size));
        }
    }
    let removed: Vec<String> = known.keys().filter(|k| !seen_paths.contains(*k)).cloned().collect();
    if to_index.is_empty() && removed.is_empty() {
        return Ok(());
    }

    let tx = conn.transaction().map_err(|e| format!("starting usage tx: {e}"))?;
    for stale in &removed {
        let _ = tx.execute("DELETE FROM turn_usage WHERE source_path = ?1", params![stale]);
        let _ = tx.execute("DELETE FROM indexed_files WHERE path = ?1", params![stale]);
    }
    for (path, key, mtime, size) in to_index {
        let rows = parse_session_usage(&path, mtime.max(0) as u64);
        let _ = tx.execute("DELETE FROM turn_usage WHERE source_path = ?1", params![key]);
        {
            let mut ins = tx
                .prepare_cached(
                    "INSERT OR REPLACE INTO turn_usage \
                     (source_path, session_id, turn, at_secs, provider, model, prompt_tokens, cached_tokens, \
                      cache_write_tokens, completion_tokens, max_prompt_tokens, requests, tool_calls, llm_seconds) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                )
                .map_err(|e| format!("preparing turn_usage insert: {e}"))?;
            for row in rows {
                ins.execute(params![
                    key,
                    row.session_id,
                    row.turn as i64,
                    row.at_secs as i64,
                    row.provider.map(CloudProvider::as_str),
                    row.model,
                    row.prompt_tokens as i64,
                    row.cached_tokens as i64,
                    row.cache_write_tokens as i64,
                    row.completion_tokens as i64,
                    row.max_prompt_tokens as i64,
                    row.requests as i64,
                    row.tool_calls as i64,
                    f64::from(row.llm_seconds),
                ])
                .map_err(|e| format!("inserting turn_usage: {e}"))?;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO indexed_files (path, mtime_secs, size_bytes) VALUES (?1, ?2, ?3)",
            params![key, mtime, size],
        )
        .map_err(|e| format!("updating indexed_files: {e}"))?;
    }
    tx.commit().map_err(|e| format!("committing usage tx: {e}"))
}

struct ParsedTurnUsage {
    session_id: String,
    turn: u32,
    at_secs: u64,
    provider: Option<CloudProvider>,
    model: String,
    prompt_tokens: u64,
    cached_tokens: u64,
    cache_write_tokens: u64,
    completion_tokens: u64,
    max_prompt_tokens: u64,
    requests: u32,
    tool_calls: u32,
    llm_seconds: f32,
}

fn parse_session_usage(path: &Path, fallback_at: u64) -> Vec<ParsedTurnUsage> {
    let Ok(file) = File::open(path) else { return Vec::new() };
    let fallback_sid = path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_owned();
    let mut session_id = fallback_sid;
    let mut created_at = fallback_at;
    let mut turn_at: HashMap<u32, u64> = HashMap::new();
    let mut turn_route: HashMap<u32, (Option<CloudProvider>, Option<String>)> = HashMap::new();
    let mut out = Vec::new();

    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Record>(trimmed) else { continue };
        match record {
            Record::Meta { id, created, .. } => {
                session_id = id.as_str().to_owned();
                if created.0 > 0 {
                    created_at = created.0;
                }
            }
            Record::User { turn, at, .. } => {
                if at.0 > 0 {
                    turn_at.insert(turn.0, at.0);
                }
            }
            Record::Event { turn, event } => match event {
                Event::TurnStarted { provider, model, .. } => {
                    turn_route.insert(turn.0, (provider, model));
                }
                Event::TurnFinished { usage, resolved_model, .. } => {
                    if usage.prompt_tokens.0 == 0
                        && usage.completion_tokens.0 == 0
                        && usage.max_prompt_tokens.0 == 0
                        && usage.cached_tokens.0 == 0
                    {
                        continue;
                    }
                    let (provider, started_model) = turn_route.get(&turn.0).cloned().unwrap_or((None, None));
                    let model = resolved_model
                        .filter(|s| !s.trim().is_empty())
                        .or(started_model.filter(|s| !s.trim().is_empty()))
                        .unwrap_or_else(|| match provider {
                            Some(p) => p.family().to_owned(),
                            None => "local".to_owned(),
                        });
                    let at_secs = turn_at.get(&turn.0).copied().unwrap_or(created_at);
                    out.push(ParsedTurnUsage {
                        session_id: session_id.clone(),
                        turn: turn.0,
                        at_secs,
                        provider,
                        model,
                        prompt_tokens: usage.prompt_tokens.0,
                        cached_tokens: usage.cached_tokens.0,
                        cache_write_tokens: usage.cache_write_tokens.0,
                        completion_tokens: usage.completion_tokens.0,
                        max_prompt_tokens: usage.max_prompt_tokens.0,
                        requests: usage.requests,
                        tool_calls: usage.tool_calls,
                        llm_seconds: usage.llm_seconds,
                    });
                }
                _ => {}
            },
            _ => {}
        }
    }
    out
}

fn aggregate(conn: &Connection, range: UsageRange, now_secs: u64) -> Result<UsageReport, String> {
    let cutoff = range.cutoff_secs(now_secs);
    let bucket_secs = range.bucket_secs();
    let hourly = range == UsageRange::Hours24;

    let mut buckets_map: BTreeMap<u64, UsageBucket> = BTreeMap::new();
    if let Some(count) = range.bucket_count() {
        let end_bucket = (now_secs / bucket_secs) * bucket_secs;
        let first_bucket = end_bucket.saturating_sub((count.saturating_sub(1)) as u64 * bucket_secs);
        for i in 0..count {
            let start = first_bucket + i as u64 * bucket_secs;
            buckets_map.insert(
                start,
                UsageBucket {
                    start_secs: start,
                    label: format_bucket_label(start, hourly),
                    ..UsageBucket::default()
                },
            );
        }
    }

    let mut totals = UsageTotals::default();
    let mut cloud_turns = 0u64;
    let mut local_turns = 0u64;
    let mut by_model_map: HashMap<(Option<CloudProvider>, String), (UsageTotals, bool)> = HashMap::new();

    let mut stmt = conn
        .prepare(
            "SELECT at_secs, provider, model, prompt_tokens, cached_tokens, cache_write_tokens, \
                    completion_tokens, requests, tool_calls \
             FROM turn_usage WHERE at_secs >= ?1 ORDER BY at_secs ASC",
        )
        .map_err(|e| format!("preparing usage query: {e}"))?;
    let rows = stmt
        .query_map(params![cutoff as i64], |row| {
            Ok((
                row.get::<_, i64>(0)?.max(0) as u64,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?.max(0) as u64,
                row.get::<_, i64>(4)?.max(0) as u64,
                row.get::<_, i64>(5)?.max(0) as u64,
                row.get::<_, i64>(6)?.max(0) as u64,
                row.get::<_, i64>(7)?.max(0) as u64,
                row.get::<_, i64>(8)?.max(0) as u64,
            ))
        })
        .map_err(|e| format!("running usage query: {e}"))?;

    for r in rows.flatten() {
        let (at_secs, provider_s, model, prompt, cached, cache_write, completion, requests, tool_calls) = r;
        let provider = provider_s.as_deref().and_then(CloudProvider::parse);
        let (cost, savings, pricing_known) = match estimate_cost_usd(provider, &model, prompt, cached, cache_write, completion) {
            Some((c, s)) => (c, s, true),
            None => (0.0, 0.0, false),
        };
        let delta = UsageTotals {
            prompt_tokens: prompt,
            cached_tokens: cached,
            cache_write_tokens: cache_write,
            completion_tokens: completion,
            turns: 1,
            requests,
            tool_calls,
            estimated_cost_usd: cost,
            cache_savings_usd: savings,
        };
        totals.add_assign(&delta);
        if provider.is_some() {
            cloud_turns += 1;
        } else {
            local_turns += 1;
        }
        let entry = by_model_map.entry((provider, model)).or_insert_with(|| (UsageTotals::default(), pricing_known));
        entry.0.add_assign(&delta);
        entry.1 |= pricing_known;

        let bucket_start = (at_secs / bucket_secs) * bucket_secs;
        let bucket = buckets_map.entry(bucket_start).or_insert_with(|| UsageBucket {
            start_secs: bucket_start,
            label: format_bucket_label(bucket_start, hourly),
            ..UsageBucket::default()
        });
        bucket.prompt_tokens = bucket.prompt_tokens.saturating_add(prompt);
        bucket.cached_tokens = bucket.cached_tokens.saturating_add(cached);
        bucket.completion_tokens = bucket.completion_tokens.saturating_add(completion);
        bucket.turns = bucket.turns.saturating_add(1);
        bucket.estimated_cost_usd += cost;
    }

    let mut by_model: Vec<ModelUsageRow> = by_model_map
        .into_iter()
        .map(|((provider, model), (totals, pricing_known))| ModelUsageRow {
            provider,
            model,
            totals,
            pricing_known,
        })
        .collect();
    by_model.sort_by(|a, b| {
        b.totals
            .total_tokens()
            .cmp(&a.totals.total_tokens())
            .then_with(|| a.model.cmp(&b.model))
    });

    Ok(UsageReport {
        range,
        generated_at: now_secs,
        totals,
        cloud_turns,
        local_turns,
        by_model,
        buckets: buckets_map.into_values().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{FinishReason, Usage};
    use crate::ids::{Timestamp, Tokens, TurnNumber};
    use crate::session::{Session, Writer};

    #[test]
    fn indexes_sessions_and_delegated_turns_incrementally_across_ranges() {
        let root = std::env::temp_dir().join(format!("tasuke-usage-idx-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = DataDir::new(root.clone());
        let now = 1_800_000_000u64;

        // Session 1: recent Claude turn (2 hours ago) + old local turn (10 days ago).
        let s1 = Session::create(&dir).unwrap();
        {
            let mut w = Writer::open(&s1).unwrap();
            w.append(&Record::User {
                turn: TurnNumber(1),
                text: "old local question".into(),
                attachments: vec![],
                at: Timestamp(now - 10 * 86_400),
            })
            .unwrap();
            w.append(&Record::Event {
                turn: TurnNumber(1),
                event: Event::TurnStarted { turn: TurnNumber(1), provider: None, model: Some("gemma-4-31b".into()) },
            })
            .unwrap();
            w.append(&Record::Event {
                turn: TurnNumber(1),
                event: Event::TurnFinished {
                    reason: FinishReason::Answered,
                    usage: Usage {
                        prompt_tokens: Tokens(20_000),
                        cached_tokens: Tokens(12_000),
                        cache_write_tokens: Tokens(0),
                        completion_tokens: Tokens(800),
                        max_prompt_tokens: Tokens(10_000),
                        context_window: Some(Tokens(32_768)),
                        requests: 2,
                        tool_calls: 1,
                        llm_seconds: 5.0,
                    },
                    decode_tps: Some(68.0),
                    resolved_model: None,
                },
            })
            .unwrap();

            w.append(&Record::User {
                turn: TurnNumber(2),
                text: "recent claude question".into(),
                attachments: vec![],
                at: Timestamp(now - 7_200),
            })
            .unwrap();
            w.append(&Record::Event {
                turn: TurnNumber(2),
                event: Event::TurnStarted {
                    turn: TurnNumber(2),
                    provider: Some(CloudProvider::Anthropic),
                    model: Some("claude-sonnet-5-5".into()),
                },
            })
            .unwrap();
            w.append(&Record::Event {
                turn: TurnNumber(2),
                event: Event::TurnFinished {
                    reason: FinishReason::Answered,
                    usage: Usage {
                        prompt_tokens: Tokens(100_000),
                        cached_tokens: Tokens(80_000),
                        cache_write_tokens: Tokens(5_000),
                        completion_tokens: Tokens(2_000),
                        max_prompt_tokens: Tokens(50_000),
                        context_window: Some(Tokens(1_000_000)),
                        requests: 2,
                        tool_calls: 2,
                        llm_seconds: 8.5,
                    },
                    decode_tps: None,
                    resolved_model: Some("claude-sonnet-5-5".into()),
                },
            })
            .unwrap();
        }

        // Delegated child session (1 hour ago, OpenAI).
        let s2 = Session::create_delegated(&dir, None).unwrap();
        {
            let mut w = Writer::open(&s2).unwrap();
            w.append(&Record::User {
                turn: TurnNumber(1),
                text: "subtask".into(),
                attachments: vec![],
                at: Timestamp(now - 3_600),
            })
            .unwrap();
            w.append(&Record::Event {
                turn: TurnNumber(1),
                event: Event::TurnStarted {
                    turn: TurnNumber(1),
                    provider: Some(CloudProvider::OpenAi),
                    model: Some("gpt-5.4-mini".into()),
                },
            })
            .unwrap();
            w.append(&Record::Event {
                turn: TurnNumber(1),
                event: Event::TurnFinished {
                    reason: FinishReason::Answered,
                    usage: Usage {
                        prompt_tokens: Tokens(15_000),
                        cached_tokens: Tokens(5_000),
                        cache_write_tokens: Tokens(0),
                        completion_tokens: Tokens(1_000),
                        max_prompt_tokens: Tokens(15_000),
                        context_window: Some(Tokens(272_000)),
                        requests: 1,
                        tool_calls: 0,
                        llm_seconds: 2.1,
                    },
                    decode_tps: None,
                    resolved_model: None,
                },
            })
            .unwrap();
        }

        let r24 = UsageIndex::query(&dir, UsageRange::Hours24, now).unwrap();
        assert_eq!(r24.totals.turns, 2);
        assert_eq!(r24.cloud_turns, 2);
        assert_eq!(r24.local_turns, 0);
        assert_eq!(r24.totals.prompt_tokens, 115_000);
        assert_eq!(r24.totals.cached_tokens, 85_000);
        assert_eq!(r24.totals.completion_tokens, 3_000);
        assert_eq!(r24.buckets.len(), 24);
        assert!(r24.totals.estimated_cost_usd > 0.0);
        assert!(r24.totals.cache_savings_usd > 0.0);

        let r30 = UsageIndex::query(&dir, UsageRange::Days30, now).unwrap();
        assert_eq!(r30.totals.turns, 3);
        assert_eq!(r30.cloud_turns, 2);
        assert_eq!(r30.local_turns, 1);
        assert_eq!(r30.by_model.len(), 3);
        assert_eq!(r30.by_model[0].model, "claude-sonnet-5-5");
        assert!(r30.by_model.iter().any(|m| m.is_local() && m.model == "gemma-4-31b" && m.totals.estimated_cost_usd == 0.0));

        // Repeat query reuses the cached SQLite index cleanly.
        let r30_again = UsageIndex::query(&dir, UsageRange::Days30, now).unwrap();
        assert_eq!(r30_again.totals, r30.totals);

        let _ = fs::remove_dir_all(&root);
    }
}

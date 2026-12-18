//! Incremental SQLite index over Tasuke's saved session JSONL files
//! (`sessions/*.jsonl` and `sessions/delegated/*.jsonl`) for fast 24h / 7d /
//! 30d / 90d / All token and API-equivalent cost rollups.
//!
//! Each `.jsonl` file is fingerprinted by `(mtime_secs, size_bytes)` so repeat
//! queries only re-scan files that changed since the last refresh.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use rusqlite::{Connection, params};
use tasuke_models::{
    BucketModelSlice, CloudProvider, ModelUsageRow, SessionUsageRow, UsageBucket, UsageRange, UsageReport, UsageTotals,
    estimate_cost_usd, format_bucket_label,
};

use crate::event::{Event, FinishReason};
use crate::options::DataDir;
use crate::session::Record;

/// Increment whenever `turn_usage` or `session_meta` changes shape; `usage.sqlite3`
/// is a derived cache over `sessions/*.jsonl` and rebuilds automatically.
const SCHEMA_VERSION: i64 = 2;
const TOP_SESSIONS_LIMIT: usize = 25;
const TITLE_PREVIEW_CHARS: usize = 72;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS indexed_files (
    path TEXT PRIMARY KEY,
    mtime_secs INTEGER NOT NULL,
    size_bytes INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS session_meta (
    source_path TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    title TEXT NOT NULL,
    project TEXT,
    delegated INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS turn_usage (
    source_path TEXT NOT NULL,
    session_id TEXT NOT NULL,
    turn INTEGER NOT NULL,
    at_secs INTEGER NOT NULL,
    provider TEXT,
    model TEXT NOT NULL,
    host TEXT,
    prompt_tokens INTEGER NOT NULL,
    cached_tokens INTEGER NOT NULL,
    cache_write_tokens INTEGER NOT NULL,
    completion_tokens INTEGER NOT NULL,
    max_prompt_tokens INTEGER NOT NULL,
    requests INTEGER NOT NULL,
    tool_calls INTEGER NOT NULL,
    llm_seconds REAL NOT NULL,
    decode_tps REAL,
    delegated INTEGER NOT NULL,
    unmetered INTEGER NOT NULL,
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

        let current_ver: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap_or(0);
        if current_ver != SCHEMA_VERSION {
            conn.execute_batch(
                "DROP TABLE IF EXISTS turn_usage;
                 DROP TABLE IF EXISTS session_meta;
                 DROP TABLE IF EXISTS indexed_files;",
            )
            .map_err(|e| format!("migrating usage schema: {e}"))?;
            conn.execute_batch(SCHEMA).map_err(|e| format!("initializing usage schema: {e}"))?;
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)
                .map_err(|e| format!("recording usage schema version: {e}"))?;
        } else {
            conn.execute_batch(SCHEMA).map_err(|e| format!("initializing usage schema: {e}"))?;
        }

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
        let _ = tx.execute("DELETE FROM session_meta WHERE source_path = ?1", params![stale]);
        let _ = tx.execute("DELETE FROM indexed_files WHERE path = ?1", params![stale]);
    }
    for (path, key, mtime, size) in to_index {
        let parsed = parse_session_usage(&path, mtime.max(0) as u64);
        let _ = tx.execute("DELETE FROM turn_usage WHERE source_path = ?1", params![key]);
        let _ = tx.execute("DELETE FROM session_meta WHERE source_path = ?1", params![key]);
        tx.execute(
            "INSERT OR REPLACE INTO session_meta (source_path, session_id, title, project, delegated) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                key,
                parsed.session_id,
                parsed.title,
                parsed.project,
                i64::from(parsed.delegated),
            ],
        )
        .map_err(|e| format!("inserting session_meta: {e}"))?;
        {
            let mut ins = tx
                .prepare_cached(
                    "INSERT OR REPLACE INTO turn_usage \
                     (source_path, session_id, turn, at_secs, provider, model, host, prompt_tokens, cached_tokens, \
                      cache_write_tokens, completion_tokens, max_prompt_tokens, requests, tool_calls, llm_seconds, \
                      decode_tps, delegated, unmetered) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
                )
                .map_err(|e| format!("preparing turn_usage insert: {e}"))?;
            for row in parsed.turns {
                ins.execute(params![
                    key,
                    row.session_id,
                    row.turn as i64,
                    row.at_secs as i64,
                    row.provider.map(CloudProvider::as_str),
                    row.model,
                    row.host,
                    row.prompt_tokens as i64,
                    row.cached_tokens as i64,
                    row.cache_write_tokens as i64,
                    row.completion_tokens as i64,
                    row.max_prompt_tokens as i64,
                    row.requests as i64,
                    row.tool_calls as i64,
                    f64::from(row.llm_seconds),
                    row.decode_tps.map(f64::from),
                    i64::from(row.delegated),
                    i64::from(row.unmetered),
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

struct ParsedSession {
    session_id: String,
    title: String,
    project: Option<String>,
    delegated: bool,
    turns: Vec<ParsedTurnUsage>,
}

struct ParsedTurnUsage {
    session_id: String,
    turn: u32,
    at_secs: u64,
    provider: Option<CloudProvider>,
    model: String,
    host: Option<String>,
    prompt_tokens: u64,
    cached_tokens: u64,
    cache_write_tokens: u64,
    completion_tokens: u64,
    max_prompt_tokens: u64,
    requests: u32,
    tool_calls: u32,
    llm_seconds: f32,
    decode_tps: Option<f32>,
    delegated: bool,
    unmetered: bool,
}

fn title_preview(raw: &str) -> String {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut chars = trimmed.chars();
    let preview: String = chars.by_ref().take(TITLE_PREVIEW_CHARS).collect();
    if chars.next().is_some() { format!("{preview}…") } else { preview }
}

fn parse_session_usage(path: &Path, fallback_at: u64) -> ParsedSession {
    let fallback_sid = path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_owned();
    let delegated = path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some("delegated");
    let Ok(file) = File::open(path) else {
        return ParsedSession {
            session_id: fallback_sid,
            title: "Untitled conversation".to_owned(),
            project: None,
            delegated,
            turns: Vec::new(),
        };
    };
    let mut session_id = fallback_sid;
    let mut created_at = fallback_at;
    let mut explicit_title: Option<String> = None;
    let mut first_user_preview: Option<String> = None;
    let mut project: Option<String> = None;
    let mut turn_at: HashMap<u32, u64> = HashMap::new();
    let mut turn_route: HashMap<u32, (Option<CloudProvider>, Option<String>, Option<String>)> = HashMap::new();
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
            Record::Title { title, .. } => {
                let t = title.trim();
                if !t.is_empty() {
                    explicit_title = Some(t.to_owned());
                }
            }
            Record::Project { project: p, .. } => {
                project = p.and_then(|s| {
                    let t = s.trim();
                    (!t.is_empty()).then(|| t.to_owned())
                });
            }
            Record::User { turn, text, at, .. } => {
                if at.0 > 0 {
                    turn_at.insert(turn.0, at.0);
                }
                if first_user_preview.is_none() {
                    let p = title_preview(&text);
                    if !p.is_empty() {
                        first_user_preview = Some(p);
                    }
                }
            }
            Record::Event { turn, event } => match event {
                Event::TurnStarted { provider, model, host, .. } => {
                    let clean_host = host.and_then(|h| {
                        let t = h.trim();
                        (!t.is_empty()).then(|| t.to_owned())
                    });
                    turn_route.insert(turn.0, (provider, model, clean_host));
                }
                Event::TurnFinished { reason, usage, decode_tps, resolved_model } => {
                    let has_tokens = usage.prompt_tokens.0 > 0
                        || usage.completion_tokens.0 > 0
                        || usage.max_prompt_tokens.0 > 0
                        || usage.cached_tokens.0 > 0;
                    let (provider, started_model, host) = turn_route.get(&turn.0).cloned().unwrap_or((None, None, None));
                    let explicit_model = resolved_model
                        .filter(|s| !s.trim().is_empty())
                        .or(started_model.filter(|s| !s.trim().is_empty()));
                    if !has_tokens {
                        // Record completed turns whose harness omitted token counts (e.g. legacy
                        // pre-telemetry ACP sessions) only when we know what model ran, so they
                        // surface honestly without skewing token totals or showing cancelled turns.
                        if reason != FinishReason::Answered || (provider.is_none() && explicit_model.is_none()) {
                            continue;
                        }
                    }
                    let model = explicit_model.unwrap_or_else(|| match provider {
                        Some(p) => p.family().to_owned(),
                        None => "local".to_owned(),
                    });
                    let at_secs = turn_at.get(&turn.0).copied().unwrap_or(created_at);
                    let valid_tps = decode_tps.filter(|v| v.is_finite() && *v > 0.0);
                    out.push(ParsedTurnUsage {
                        session_id: session_id.clone(),
                        turn: turn.0,
                        at_secs,
                        provider,
                        model,
                        host,
                        prompt_tokens: usage.prompt_tokens.0,
                        cached_tokens: usage.cached_tokens.0,
                        cache_write_tokens: usage.cache_write_tokens.0,
                        completion_tokens: usage.completion_tokens.0,
                        max_prompt_tokens: usage.max_prompt_tokens.0,
                        requests: usage.requests,
                        tool_calls: usage.tool_calls,
                        llm_seconds: usage.llm_seconds.max(0.0),
                        decode_tps: valid_tps,
                        delegated,
                        unmetered: !has_tokens,
                    });
                }
                _ => {}
            },
            _ => {}
        }
    }

    let title = explicit_title
        .or(first_user_preview)
        .unwrap_or_else(|| if delegated { "Delegated subtask".to_owned() } else { "Untitled conversation".to_owned() });

    ParsedSession { session_id, title, project, delegated, turns: out }
}

#[derive(Default)]
struct ModelAcc {
    totals: UsageTotals,
    pricing_known: bool,
    hosts: BTreeSet<String>,
    sessions: HashSet<String>,
    tps_sum: f64,
    tps_count: u64,
    last_used_at: u64,
    unmetered_turns: u64,
}

#[derive(Default)]
struct SessionAcc {
    session_id: String,
    title: String,
    project: Option<String>,
    delegated: bool,
    last_at_secs: u64,
    totals: UsageTotals,
    by_model_tokens: HashMap<(Option<CloudProvider>, String), u64>,
}

fn aggregate(conn: &Connection, range: UsageRange, now_secs: u64) -> Result<UsageReport, String> {
    let cutoff = range.cutoff_secs(now_secs);
    let bucket_secs = range.bucket_secs();
    let hourly = range == UsageRange::Hours24;

    let mut buckets_map: BTreeMap<u64, UsageBucket> = BTreeMap::new();
    let mut bucket_models: BTreeMap<u64, HashMap<(Option<CloudProvider>, String), BucketModelSlice>> = BTreeMap::new();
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
    let mut unmetered_turns = 0u64;
    let mut metered_sessions: HashSet<String> = HashSet::new();
    let mut by_model_map: HashMap<(Option<CloudProvider>, String), ModelAcc> = HashMap::new();
    let mut by_session_map: HashMap<String, SessionAcc> = HashMap::new();

    let mut stmt = conn
        .prepare(
            "SELECT t.source_path, t.session_id, t.at_secs, t.provider, t.model, t.host, \
                    t.prompt_tokens, t.cached_tokens, t.cache_write_tokens, t.completion_tokens, \
                    t.max_prompt_tokens, t.requests, t.tool_calls, t.llm_seconds, t.decode_tps, \
                    t.delegated, t.unmetered, \
                    COALESCE(m.title, t.session_id), m.project \
             FROM turn_usage t \
             LEFT JOIN session_meta m ON m.source_path = t.source_path \
             WHERE t.at_secs >= ?1 \
             ORDER BY t.at_secs ASC",
        )
        .map_err(|e| format!("preparing usage query: {e}"))?;

    struct QueryRow {
        source_path: String,
        session_id: String,
        at_secs: u64,
        provider: Option<String>,
        model: String,
        host: Option<String>,
        prompt: u64,
        cached: u64,
        cache_write: u64,
        completion: u64,
        max_prompt: u64,
        requests: u64,
        tool_calls: u64,
        llm_seconds: f64,
        decode_tps: Option<f64>,
        delegated: bool,
        unmetered: bool,
        title: String,
        project: Option<String>,
    }

    let rows = stmt
        .query_map(params![cutoff as i64], |row| {
            Ok(QueryRow {
                source_path: row.get::<_, String>(0)?,
                session_id: row.get::<_, String>(1)?,
                at_secs: row.get::<_, i64>(2)?.max(0) as u64,
                provider: row.get::<_, Option<String>>(3)?,
                model: row.get::<_, String>(4)?,
                host: row.get::<_, Option<String>>(5)?,
                prompt: row.get::<_, i64>(6)?.max(0) as u64,
                cached: row.get::<_, i64>(7)?.max(0) as u64,
                cache_write: row.get::<_, i64>(8)?.max(0) as u64,
                completion: row.get::<_, i64>(9)?.max(0) as u64,
                max_prompt: row.get::<_, i64>(10)?.max(0) as u64,
                requests: row.get::<_, i64>(11)?.max(0) as u64,
                tool_calls: row.get::<_, i64>(12)?.max(0) as u64,
                llm_seconds: row.get::<_, f64>(13)?.max(0.0),
                decode_tps: row.get::<_, Option<f64>>(14)?,
                delegated: row.get::<_, i64>(15)? != 0,
                unmetered: row.get::<_, i64>(16)? != 0,
                title: row.get::<_, String>(17)?,
                project: row.get::<_, Option<String>>(18)?,
            })
        })
        .map_err(|e| format!("running usage query: {e}"))?;

    for r in rows.flatten() {
        let provider = r.provider.as_deref().and_then(CloudProvider::parse);
        let model_key = (provider, r.model.clone());

        if r.unmetered {
            unmetered_turns = unmetered_turns.saturating_add(1);
            let acc = by_model_map.entry(model_key).or_default();
            acc.unmetered_turns = acc.unmetered_turns.saturating_add(1);
            acc.last_used_at = acc.last_used_at.max(r.at_secs);
            acc.sessions.insert(r.source_path);
            if let Some(h) = r.host {
                acc.hosts.insert(h);
            }
            continue;
        }

        let (cost, savings, pricing_known) =
            match estimate_cost_usd(provider, &r.model, r.prompt, r.cached, r.cache_write, r.completion) {
                Some((c, s)) => (c, s, true),
                None => (0.0, 0.0, false),
            };
        let delta = UsageTotals {
            prompt_tokens: r.prompt,
            cached_tokens: r.cached,
            cache_write_tokens: r.cache_write,
            completion_tokens: r.completion,
            max_prompt_tokens: r.max_prompt,
            turns: 1,
            requests: r.requests,
            tool_calls: r.tool_calls,
            llm_seconds: r.llm_seconds,
            delegated_turns: u64::from(r.delegated),
            estimated_cost_usd: cost,
            cache_savings_usd: savings,
        };
        totals.add_assign(&delta);
        if provider.is_some() {
            cloud_turns += 1;
        } else {
            local_turns += 1;
        }
        metered_sessions.insert(r.source_path.clone());

        let m_acc = by_model_map.entry(model_key.clone()).or_default();
        m_acc.totals.add_assign(&delta);
        m_acc.pricing_known |= pricing_known;
        m_acc.sessions.insert(r.source_path.clone());
        m_acc.last_used_at = m_acc.last_used_at.max(r.at_secs);
        if let Some(h) = r.host {
            m_acc.hosts.insert(h);
        }
        if let Some(tps) = r.decode_tps.filter(|v| v.is_finite() && *v > 0.0) {
            m_acc.tps_sum += tps;
            m_acc.tps_count += 1;
        }

        let bucket_start = (r.at_secs / bucket_secs) * bucket_secs;
        let bucket = buckets_map.entry(bucket_start).or_insert_with(|| UsageBucket {
            start_secs: bucket_start,
            label: format_bucket_label(bucket_start, hourly),
            ..UsageBucket::default()
        });
        bucket.prompt_tokens = bucket.prompt_tokens.saturating_add(r.prompt);
        bucket.cached_tokens = bucket.cached_tokens.saturating_add(r.cached);
        bucket.completion_tokens = bucket.completion_tokens.saturating_add(r.completion);
        bucket.turns = bucket.turns.saturating_add(1);
        bucket.estimated_cost_usd += cost;

        let slice = bucket_models
            .entry(bucket_start)
            .or_default()
            .entry(model_key.clone())
            .or_insert_with(|| BucketModelSlice {
                provider,
                model: r.model.clone(),
                ..BucketModelSlice::default()
            });
        slice.prompt_tokens = slice.prompt_tokens.saturating_add(r.prompt);
        slice.cached_tokens = slice.cached_tokens.saturating_add(r.cached);
        slice.completion_tokens = slice.completion_tokens.saturating_add(r.completion);
        slice.turns = slice.turns.saturating_add(1);
        slice.estimated_cost_usd += cost;

        let s_acc = by_session_map.entry(r.source_path).or_insert_with(|| SessionAcc {
            session_id: r.session_id.clone(),
            title: r.title.clone(),
            project: r.project.clone(),
            delegated: r.delegated,
            ..SessionAcc::default()
        });
        s_acc.last_at_secs = s_acc.last_at_secs.max(r.at_secs);
        s_acc.totals.add_assign(&delta);
        let tok_for_model = s_acc.by_model_tokens.entry(model_key).or_insert(0);
        *tok_for_model = tok_for_model.saturating_add(delta.total_tokens());
    }

    let mut by_model: Vec<ModelUsageRow> = by_model_map
        .into_iter()
        .map(|((provider, model), acc)| ModelUsageRow {
            provider,
            model,
            totals: acc.totals,
            pricing_known: acc.pricing_known,
            hosts: acc.hosts.into_iter().collect(),
            sessions: acc.sessions.len() as u64,
            avg_decode_tps: if acc.tps_count > 0 { Some((acc.tps_sum / acc.tps_count as f64) as f32) } else { None },
            last_used_at: acc.last_used_at,
            unmetered_turns: acc.unmetered_turns,
        })
        .collect();
    by_model.sort_by(|a, b| {
        let a_metered = a.totals.turns > 0;
        let b_metered = b.totals.turns > 0;
        b_metered
            .cmp(&a_metered)
            .then_with(|| b.totals.total_tokens().cmp(&a.totals.total_tokens()))
            .then_with(|| b.unmetered_turns.cmp(&a.unmetered_turns))
            .then_with(|| a.model.cmp(&b.model))
    });

    let buckets: Vec<UsageBucket> = buckets_map
        .into_iter()
        .map(|(start, mut bucket)| {
            if let Some(slices_map) = bucket_models.remove(&start) {
                let mut slices: Vec<BucketModelSlice> = slices_map.into_values().collect();
                slices.sort_by(|a, b| {
                    b.total_tokens()
                        .cmp(&a.total_tokens())
                        .then_with(|| a.model.cmp(&b.model))
                });
                bucket.by_model = slices;
            }
            bucket
        })
        .collect();

    let mut top_sessions: Vec<SessionUsageRow> = by_session_map
        .into_values()
        .map(|s| {
            let mut ranked: Vec<((Option<CloudProvider>, String), u64)> = s.by_model_tokens.into_iter().collect();
            ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.1.cmp(&b.0.1)));
            let (primary_provider, primary_model) = ranked
                .first()
                .map(|((p, m), _)| (*p, m.clone()))
                .unwrap_or((None, "local".to_owned()));
            let models: Vec<String> = ranked.into_iter().map(|((_, m), _)| m).collect();
            SessionUsageRow {
                session_id: s.session_id,
                title: s.title,
                project: s.project,
                delegated: s.delegated,
                last_at_secs: s.last_at_secs,
                primary_provider,
                primary_model,
                models,
                totals: s.totals,
            }
        })
        .collect();
    top_sessions.sort_by(|a, b| {
        b.totals
            .total_tokens()
            .cmp(&a.totals.total_tokens())
            .then_with(|| b.last_at_secs.cmp(&a.last_at_secs))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    top_sessions.truncate(TOP_SESSIONS_LIMIT);

    Ok(UsageReport {
        range,
        generated_at: now_secs,
        totals,
        cloud_turns,
        local_turns,
        total_sessions: metered_sessions.len() as u64,
        unmetered_turns,
        by_model,
        buckets,
        top_sessions,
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

        // Session 1: recent Claude turn (2 hours ago) + old local turn (10 days ago, via peer host).
        let s1 = Session::create(&dir).unwrap();
        {
            let mut w = Writer::open(&s1).unwrap();
            w.append(&Record::Title { title: "Refactor usage dashboard".into(), auto: false }).unwrap();
            w.append(&Record::Project { project: Some("sekka".into()), at: Timestamp(now - 10 * 86_400) }).unwrap();
            w.append(&Record::User {
                turn: TurnNumber(1),
                text: "old local question".into(),
                attachments: vec![],
                at: Timestamp(now - 10 * 86_400),
            })
            .unwrap();
            w.append(&Record::Event {
                turn: TurnNumber(1),
                event: Event::TurnStarted {
                    turn: TurnNumber(1),
                    provider: None,
                    model: Some("gemma-4-31b".into()),
                    host: Some("sekka-5090".into()),
                },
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
                    host: None,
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

            // Completed turn whose harness reported zero tokens (unmetered legacy ACP turn).
            w.append(&Record::User {
                turn: TurnNumber(3),
                text: "legacy acp question".into(),
                attachments: vec![],
                at: Timestamp(now - 5_400),
            })
            .unwrap();
            w.append(&Record::Event {
                turn: TurnNumber(3),
                event: Event::TurnStarted {
                    turn: TurnNumber(3),
                    provider: Some(CloudProvider::Google),
                    model: Some("gemini-4-neon-high".into()),
                    host: None,
                },
            })
            .unwrap();
            w.append(&Record::Event {
                turn: TurnNumber(3),
                event: Event::TurnFinished {
                    reason: FinishReason::Answered,
                    usage: Usage::default(),
                    decode_tps: None,
                    resolved_model: Some("gemini-4-neon-high".into()),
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
                    host: None,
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
        assert_eq!(r24.totals.delegated_turns, 1);
        assert_eq!(r24.totals.max_prompt_tokens, 50_000);
        assert_eq!(r24.cloud_turns, 2);
        assert_eq!(r24.local_turns, 0);
        assert_eq!(r24.total_sessions, 2);
        assert_eq!(r24.unmetered_turns, 1);
        assert_eq!(r24.totals.prompt_tokens, 115_000);
        assert_eq!(r24.totals.cached_tokens, 85_000);
        assert_eq!(r24.totals.completion_tokens, 3_000);
        assert_eq!(r24.buckets.len(), 24);
        assert!(r24.totals.estimated_cost_usd > 0.0);
        assert!(r24.totals.cache_savings_usd > 0.0);
        // Unmetered model surfaces after metered models.
        let gemini = r24.by_model.iter().find(|m| m.model == "gemini-4-neon-high").expect("unmetered gemini");
        assert_eq!(gemini.totals.turns, 0);
        assert_eq!(gemini.unmetered_turns, 1);
        // Bucket carries per-model slices.
        assert!(r24.buckets.iter().any(|b| b.by_model.iter().any(|s| s.model == "claude-sonnet-5-5")));
        // Top sessions capture title, project, delegated flag, and model list.
        assert_eq!(r24.top_sessions.len(), 2);
        assert_eq!(r24.top_sessions[0].title, "Refactor usage dashboard");
        assert_eq!(r24.top_sessions[0].project.as_deref(), Some("sekka"));
        assert!(!r24.top_sessions[0].delegated);
        assert!(r24.top_sessions[1].delegated);
        assert_eq!(r24.top_sessions[1].title, "subtask");

        let r30 = UsageIndex::query(&dir, UsageRange::Days30, now).unwrap();
        assert_eq!(r30.totals.turns, 3);
        assert_eq!(r30.cloud_turns, 2);
        assert_eq!(r30.local_turns, 1);
        assert_eq!(r30.by_model.len(), 4);
        assert_eq!(r30.by_model[0].model, "claude-sonnet-5-5");
        let gemma = r30.by_model.iter().find(|m| m.model == "gemma-4-31b").expect("gemma");
        assert!(gemma.is_local());
        assert_eq!(gemma.totals.estimated_cost_usd, 0.0);
        assert_eq!(gemma.hosts, vec!["sekka-5090".to_owned()]);
        assert_eq!(gemma.avg_decode_tps, Some(68.0));
        assert_eq!(gemma.sessions, 1);

        // Repeat query reuses the cached SQLite index cleanly.
        let r30_again = UsageIndex::query(&dir, UsageRange::Days30, now).unwrap();
        assert_eq!(r30_again.totals, r30.totals);

        let _ = fs::remove_dir_all(&root);
    }
}

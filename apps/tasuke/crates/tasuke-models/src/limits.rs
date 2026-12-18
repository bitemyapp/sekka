//! Cloud provider rate limits and subscription quota windows.
//!
//! Populated strictly from official channels:
//! - Passive in-band telemetry:
//!   - Anthropic Messages API HTTP response headers (`anthropic-ratelimit-*`)
//!   - OpenAI Responses API HTTP response headers (`x-ratelimit-*`, `retry-after`)
//!   - Unmodified Claude Code CLI `rate_limit_event` stdout frames
//! - Cached on-demand official CLI probes (see [`crate::limits_probe`]):
//!   - Official Antigravity CLI `agy usage --json`
//!   - Official Codex CLI `codex app-server` JSON-RPC `account/rateLimits/read`
//!
//! Never reads vendor credential files or calls private undocumented endpoints.
//! Snapshots are keyed by `(provider, auth_kind, account_key)` so API keys and
//! subscription accounts never mix, and persisted atomically (mode `0600`) in
//! `~/.local/share/tasuke/limits.json`.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cloud::CloudProvider;

/// Authentication channel that produced a rate-limit snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitAuthKind {
    ApiKey,
    Subscription,
    ClaudeCli,
    Acp,
}

impl LimitAuthKind {
    pub fn label(self) -> &'static str {
        match self {
            LimitAuthKind::ApiKey => "API key",
            LimitAuthKind::Subscription => "Subscription",
            LimitAuthKind::ClaudeCli => "Claude subscription",
            LimitAuthKind::Acp => "Antigravity",
        }
    }
}

/// Current gating state of a rate-limit window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitStatus {
    #[default]
    Allowed,
    Warning,
    Rejected,
}

/// One normalized rate-limit or subscription quota window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RateLimitWindow {
    /// Stable identifier used to merge partial updates (`five_hour`, `seven_day`, `requests`, `tokens`, …).
    pub id: String,
    /// Short human-readable label (`5-hour`, `Weekly`, `Requests/min`, `Tokens/min`).
    pub label: String,
    /// Fraction consumed in `0.0..=1.0`.
    pub utilization: f32,
    /// Remaining units in the current window when reported by HTTP headers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining: Option<u64>,
    /// Total window capacity when reported by HTTP headers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    /// Unix epoch seconds when this window resets, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
    #[serde(default)]
    pub status: LimitStatus,
    /// True when the provider reported dipping into Extra Usage / overage credits.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_using_overage: bool,
    /// Optional provider-supplied context (e.g. shared model group or refresh note).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl RateLimitWindow {
    /// Whether this window's reset timestamp has already passed.
    pub fn is_expired(&self, now_secs: u64) -> bool {
        self.resets_at.is_some_and(|r| r <= now_secs)
    }

    /// True if this window is close to exhaustion, using overage, or rejected.
    pub fn is_tight(&self, now_secs: u64) -> bool {
        if self.is_expired(now_secs) {
            return false;
        }
        self.status != LimitStatus::Allowed || self.is_using_overage || self.utilization >= 0.80
    }

    /// Effective utilization at `now_secs` (drops to `0.0` once the reset time passes).
    pub fn effective_utilization(&self, now_secs: u64) -> f32 {
        if self.is_expired(now_secs) { 0.0 } else { self.utilization.clamp(0.0, 1.0) }
    }

    /// Effective status at `now_secs` (clears back to `Allowed` once the reset time passes).
    pub fn effective_status(&self, now_secs: u64) -> LimitStatus {
        if self.is_expired(now_secs) { LimitStatus::Allowed } else { self.status }
    }
}

/// Latest observed rate-limit snapshot for a single `(provider, auth_kind, account_key)`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RateLimitSnapshot {
    pub provider: CloudProvider,
    pub auth_kind: LimitAuthKind,
    /// Stable account discriminator (e.g. key hint, email, `"claude-cli"`, `"default"`).
    #[serde(default)]
    pub account_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    /// Short telemetry origin label (`"API headers"`, `"Claude Code"`, `"Antigravity CLI"`, `"Codex CLI"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Subscription plan tier when reported (e.g. `"Pro Lite"`, `"Plus"`, `"Pro"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// Optional account-level footnote (e.g. credit balance or reset credits).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default)]
    pub windows: Vec<RateLimitWindow>,
    /// Unix epoch seconds when last updated.
    pub observed_at: u64,
}

impl RateLimitSnapshot {
    pub fn same_account(&self, other: &RateLimitSnapshot) -> bool {
        self.provider == other.provider && self.auth_kind == other.auth_kind && self.account_key == other.account_key
    }

    /// Merge another snapshot for the same account, preserving sibling windows
    /// (for example when Claude emits `five_hour` and `seven_day` in separate frames).
    pub fn merge_from(&mut self, incoming: RateLimitSnapshot) {
        if incoming.account_label.is_some() {
            self.account_label = incoming.account_label;
        }
        if incoming.source.is_some() {
            self.source = incoming.source;
        }
        if incoming.plan.is_some() {
            self.plan = incoming.plan;
        }
        if incoming.note.is_some() {
            self.note = incoming.note;
        }
        self.observed_at = self.observed_at.max(incoming.observed_at);
        for w in incoming.windows {
            if let Some(existing) = self.windows.iter_mut().find(|e| e.id == w.id) {
                *existing = w;
            } else {
                self.windows.push(w);
            }
        }
        self.windows.sort_by_key(|w| (window_sort_rank(&w.id), w.id.clone()));
    }

    /// Tightest non-expired window (rejected first, then highest utilization).
    pub fn tightest_window(&self, now_secs: u64) -> Option<&RateLimitWindow> {
        self.windows.iter().filter(|w| !w.is_expired(now_secs)).max_by(|a, b| {
            let a_rej = a.status == LimitStatus::Rejected;
            let b_rej = b.status == LimitStatus::Rejected;
            a_rej
                .cmp(&b_rej)
                .then_with(|| a.is_using_overage.cmp(&b.is_using_overage))
                .then_with(|| a.utilization.total_cmp(&b.utilization))
        })
    }

    pub fn is_tight(&self, now_secs: u64) -> bool {
        self.windows.iter().any(|w| w.is_tight(now_secs))
    }
}

fn window_sort_rank(id: &str) -> u8 {
    match id {
        "five_hour" | "gemini-5h" | "codex:5h" => 0,
        "seven_day" | "gemini-weekly" | "codex:7d" => 1,
        "3p-5h" => 2,
        "3p-weekly" => 3,
        s if s.ends_with("-5h") || s.ends_with(":5h") => 4,
        s if s.starts_with("seven_day_") || s.ends_with("-weekly") || s.ends_with(":7d") => 5,
        "overage" => 6,
        "requests" => 7,
        "tokens" => 8,
        "input_tokens" => 9,
        "output_tokens" => 10,
        "retry_after" => 11,
        _ => 12,
    }
}

/// On-disk store of passively observed rate-limit snapshots (`limits.json`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RateLimitStore {
    #[serde(default)]
    pub snapshots: Vec<RateLimitSnapshot>,
}

impl RateLimitStore {
    /// Load from disk; returns an empty store when missing or unreadable.
    pub fn load(path: &Path) -> RateLimitStore {
        let Ok(raw) = fs::read_to_string(path) else {
            return RateLimitStore::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    /// Merge `incoming` into this in-memory store and return the merged snapshot.
    pub fn upsert(&mut self, incoming: RateLimitSnapshot) -> RateLimitSnapshot {
        if let Some(existing) = self.snapshots.iter_mut().find(|s| s.same_account(&incoming)) {
            existing.merge_from(incoming);
            return existing.clone();
        }
        let mut snap = incoming;
        snap.windows.sort_by_key(|w| (window_sort_rank(&w.id), w.id.clone()));
        self.snapshots.push(snap.clone());
        snap
    }

    /// Atomically merge `incoming` into `path` (mode `0600`) and return the merged snapshot.
    pub fn record(path: &Path, incoming: RateLimitSnapshot) -> io::Result<RateLimitSnapshot> {
        let mut store = Self::load(path);
        let merged = store.upsert(incoming);
        store.save(path)?;
        Ok(merged)
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        let body = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        let mut f = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(body.as_bytes())?;
        f.write_all(b"\n")?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    }

    /// Look up the latest snapshot for `provider`, optionally filtering by `auth_kind`.
    pub fn for_provider(&self, provider: CloudProvider, auth_kind: Option<LimitAuthKind>) -> Option<&RateLimitSnapshot> {
        self.snapshots
            .iter()
            .filter(|s| s.provider == provider && auth_kind.is_none_or(|k| s.auth_kind == k))
            .max_by_key(|s| s.observed_at)
    }

    /// Tightest active window across all stored snapshots (for sidebar warning badges).
    pub fn worst_active(&self, now_secs: u64) -> Option<(&RateLimitSnapshot, &RateLimitWindow)> {
        self.snapshots
            .iter()
            .filter_map(|s| s.tightest_window(now_secs).map(|w| (s, w)))
            .max_by(|(_, a), (_, b)| {
                let a_rej = a.status == LimitStatus::Rejected;
                let b_rej = b.status == LimitStatus::Rejected;
                a_rej
                    .cmp(&b_rej)
                    .then_with(|| a.is_using_overage.cmp(&b.is_using_overage))
                    .then_with(|| a.utilization.total_cmp(&b.utilization))
            })
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Returns true for HTTP response header names that carry rate-limit metadata.
pub fn is_rate_limit_header(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.starts_with("anthropic-ratelimit-") || low.starts_with("x-ratelimit-") || low == "retry-after"
}

fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find_map(|(k, v)| k.eq_ignore_ascii_case(name).then_some(v.trim())).filter(|v| !v.is_empty())
}

fn header_u64(headers: &[(String, String)], name: &str) -> Option<u64> {
    find_header(headers, name)?.parse::<u64>().ok()
}

fn header_f32(headers: &[(String, String)], name: &str) -> Option<f32> {
    find_header(headers, name)?.parse::<f32>().ok()
}

fn status_from_ratio(utilization: f32, http_status: u16, remaining: Option<u64>) -> LimitStatus {
    if http_status == 429 || remaining == Some(0) || utilization >= 1.0 {
        LimitStatus::Rejected
    } else if utilization >= 0.80 {
        LimitStatus::Warning
    } else {
        LimitStatus::Allowed
    }
}

/// Parse Anthropic Messages API HTTP response headers (`anthropic-ratelimit-*` and `retry-after`).
pub fn parse_anthropic_headers(
    headers: &[(String, String)],
    http_status: u16,
    now_secs: u64,
) -> Vec<RateLimitWindow> {
    let mut windows = Vec::new();

    // Standard per-minute API rate-limit buckets.
    for (id, label, prefix) in [
        ("requests", "Requests/min", "anthropic-ratelimit-requests"),
        ("tokens", "Tokens/min", "anthropic-ratelimit-tokens"),
        ("input_tokens", "Input tokens/min", "anthropic-ratelimit-input-tokens"),
        ("output_tokens", "Output tokens/min", "anthropic-ratelimit-output-tokens"),
    ] {
        let limit = header_u64(headers, &format!("{prefix}-limit"));
        let remaining = header_u64(headers, &format!("{prefix}-remaining"));
        let resets_at = find_header(headers, &format!("{prefix}-reset")).and_then(parse_rfc3339_unix);
        if let (Some(lim), Some(rem)) = (limit.filter(|&l| l > 0), remaining) {
            let used = lim.saturating_sub(rem);
            let util = (used as f64 / lim as f64).clamp(0.0, 1.0) as f32;
            windows.push(RateLimitWindow {
                id: id.into(),
                label: label.into(),
                utilization: util,
                remaining: Some(rem),
                limit: Some(lim),
                resets_at,
                status: status_from_ratio(util, http_status, Some(rem)),
                is_using_overage: false,
                detail: None,
            });
        }
    }

    // Unified subscription windows if present in HTTP headers.
    for (id, label, suffix) in [("five_hour", "5-hour", "5h"), ("seven_day", "Weekly", "7d")] {
        let util = header_f32(headers, &format!("anthropic-ratelimit-unified-{suffix}-utilization"));
        let resets_at = header_u64(headers, &format!("anthropic-ratelimit-unified-{suffix}-reset"))
            .or_else(|| find_header(headers, &format!("anthropic-ratelimit-unified-{suffix}-reset")).and_then(parse_rfc3339_unix));
        let st_str = find_header(headers, &format!("anthropic-ratelimit-unified-{suffix}-status"));
        if let Some(raw_util) = util {
            let u = normalize_utilization(raw_util);
            let status = st_str.map(parse_status_str).unwrap_or_else(|| status_from_ratio(u, http_status, None));
            windows.push(RateLimitWindow {
                id: id.into(),
                label: label.into(),
                utilization: u,
                remaining: None,
                limit: None,
                resets_at,
                status,
                is_using_overage: false,
                detail: None,
            });
        }
    }

    if http_status == 429
        && windows.iter().all(|w| w.status != LimitStatus::Rejected)
        && let Some(secs) = header_u64(headers, "retry-after")
    {
        windows.push(RateLimitWindow {
            id: "retry_after".into(),
            label: "Rate limit".into(),
            utilization: 1.0,
            remaining: Some(0),
            limit: None,
            resets_at: Some(now_secs.saturating_add(secs)),
            status: LimitStatus::Rejected,
            is_using_overage: false,
            detail: None,
        });
    }

    windows
}

/// Parse OpenAI Responses API HTTP response headers (`x-ratelimit-*` and `retry-after`).
pub fn parse_openai_headers(
    headers: &[(String, String)],
    http_status: u16,
    now_secs: u64,
) -> Vec<RateLimitWindow> {
    let mut windows = Vec::new();
    for (id, label, kind) in [
        ("requests", "Requests/min", "requests"),
        ("tokens", "Tokens/min", "tokens"),
    ] {
        let limit = header_u64(headers, &format!("x-ratelimit-limit-{kind}"));
        let remaining = header_u64(headers, &format!("x-ratelimit-remaining-{kind}"));
        let resets_at = find_header(headers, &format!("x-ratelimit-reset-{kind}"))
            .and_then(|s| parse_duration_secs(s).map(|d| now_secs.saturating_add(d)));
        if let (Some(lim), Some(rem)) = (limit.filter(|&l| l > 0), remaining) {
            let used = lim.saturating_sub(rem);
            let util = (used as f64 / lim as f64).clamp(0.0, 1.0) as f32;
            windows.push(RateLimitWindow {
                id: id.into(),
                label: label.into(),
                utilization: util,
                remaining: Some(rem),
                limit: Some(lim),
                resets_at,
                status: status_from_ratio(util, http_status, Some(rem)),
                is_using_overage: false,
                detail: None,
            });
        }
    }

    if http_status == 429
        && windows.iter().all(|w| w.status != LimitStatus::Rejected)
        && let Some(secs) = header_u64(headers, "retry-after")
    {
        windows.push(RateLimitWindow {
            id: "retry_after".into(),
            label: "Rate limit".into(),
            utilization: 1.0,
            remaining: Some(0),
            limit: None,
            resets_at: Some(now_secs.saturating_add(secs)),
            status: LimitStatus::Rejected,
            is_using_overage: false,
            detail: None,
        });
    }

    windows
}

/// Parse Claude Code CLI `rate_limit_event.rate_limit_info` JSON into normalized windows.
pub fn parse_claude_rate_limit_info(info: &Value) -> Vec<RateLimitWindow> {
    let mut out = Vec::new();
    let kind = info
        .get("rateLimitType")
        .or_else(|| info.get("rate_limit_type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let status_str = info.get("status").and_then(Value::as_str);
    let raw_util = info.get("utilization").and_then(Value::as_f64).map(|v| v as f32);
    let resets_at = info
        .get("resetsAt")
        .or_else(|| info.get("resets_at"))
        .and_then(parse_json_epoch_secs);
    let is_using_overage = info
        .get("isUsingOverage")
        .or_else(|| info.get("is_using_overage"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if kind.is_some() || raw_util.is_some() || status_str.is_some() {
        let id = kind.unwrap_or("five_hour").to_owned();
        let label = claude_window_label(&id);
        let status = status_str.map(parse_status_str).unwrap_or(LimitStatus::Allowed);
        let utilization = raw_util.map(normalize_utilization).unwrap_or(match status {
            LimitStatus::Rejected => 1.0,
            LimitStatus::Warning => 0.85,
            LimitStatus::Allowed => 0.0,
        });
        out.push(RateLimitWindow {
            id,
            label,
            utilization,
            remaining: None,
            limit: None,
            resets_at,
            status,
            is_using_overage,
            detail: None,
        });
    }

    let overage_status = info
        .get("overageStatus")
        .or_else(|| info.get("overage_status"))
        .and_then(Value::as_str)
        .map(parse_status_str);
    let overage_resets_at = info
        .get("overageResetsAt")
        .or_else(|| info.get("overage_resets_at"))
        .and_then(parse_json_epoch_secs);
    if is_using_overage || matches!(overage_status, Some(LimitStatus::Warning | LimitStatus::Rejected)) {
        let status = overage_status.unwrap_or(if is_using_overage { LimitStatus::Warning } else { LimitStatus::Allowed });
        let utilization = match status {
            LimitStatus::Rejected => 1.0,
            LimitStatus::Warning => 0.85,
            LimitStatus::Allowed => 0.5,
        };
        if !out.iter().any(|w| w.id == "overage") {
            out.push(RateLimitWindow {
                id: "overage".into(),
                label: "Extra Usage".into(),
                utilization,
                remaining: None,
                limit: None,
                resets_at: overage_resets_at,
                status,
                is_using_overage,
                detail: None,
            });
        }
    }

    out
}

fn claude_window_label(id: &str) -> String {
    match id {
        "five_hour" => "5-hour".into(),
        "seven_day" => "Weekly".into(),
        "seven_day_opus" => "Weekly (Opus)".into(),
        "seven_day_sonnet" => "Weekly (Sonnet)".into(),
        "seven_day_haiku" => "Weekly (Haiku)".into(),
        "overage" => "Extra Usage".into(),
        other => other.replace('_', " "),
    }
}

/// Parse official Antigravity CLI `agy usage --json` output into a normalized snapshot.
///
/// Expects `command.data.groups[].buckets[]` (or top-level `groups[]`) where each
/// bucket provides `remaining_fraction` (`0.0..=1.0`), `window` (`"5h"` / `"weekly"`),
/// and optional RFC 3339 `reset_time`.
pub fn parse_antigravity_usage_json(v: &Value, now_secs: u64) -> Option<RateLimitSnapshot> {
    if let Some(status) = v.get("status").and_then(Value::as_str)
        && !status.eq_ignore_ascii_case("SUCCESS")
    {
        return None;
    }
    let data = v.pointer("/command/data").unwrap_or(v);
    let groups = data.get("groups").and_then(Value::as_array)?;
    let mut windows = Vec::new();
    for group in groups {
        let group_name = group.get("name").and_then(Value::as_str).map(str::trim).unwrap_or("");
        let short_group = short_antigravity_group(group_name);
        let group_desc = group
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        for bucket in buckets {
            let Some(remaining) = bucket.get("remaining_fraction").and_then(Value::as_f64) else {
                continue;
            };
            let rem_clamped = if remaining.is_finite() { remaining.clamp(0.0, 1.0) } else { 1.0 };
            let utilization = (1.0 - rem_clamped).clamp(0.0, 1.0) as f32;
            let win_code = bucket.get("window").and_then(Value::as_str).map(str::trim).unwrap_or("");
            let id = bucket
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{}-{}", short_group.to_ascii_lowercase().replace(' ', "_"), win_code));
            let win_label = match win_code {
                "5h" | "five_hour" => "5-hour",
                "weekly" | "7d" | "seven_day" => "Weekly",
                other if !other.is_empty() => other,
                _ => bucket.get("name").and_then(Value::as_str).unwrap_or("Quota"),
            };
            let label = if short_group.is_empty() {
                win_label.to_owned()
            } else {
                format!("{short_group} · {win_label}")
            };
            let resets_at = bucket.get("reset_time").and_then(parse_json_epoch_secs);
            let status = if rem_clamped <= 0.0 {
                LimitStatus::Rejected
            } else if utilization >= 0.80 {
                LimitStatus::Warning
            } else {
                LimitStatus::Allowed
            };
            // Attach the group's model list on the primary (5h) bucket or when only one bucket exists.
            let detail = if win_code == "5h" || buckets.len() == 1 {
                group_desc.map(compact_antigravity_group_desc)
            } else {
                None
            };
            windows.push(RateLimitWindow {
                id,
                label,
                utilization,
                remaining: None,
                limit: None,
                resets_at,
                status,
                is_using_overage: false,
                detail,
            });
        }
    }
    if windows.is_empty() {
        return None;
    }
    windows.sort_by_key(|w| (window_sort_rank(&w.id), w.id.clone()));
    Some(RateLimitSnapshot {
        provider: CloudProvider::Google,
        auth_kind: LimitAuthKind::Acp,
        account_key: "antigravity".into(),
        account_label: Some("Antigravity".into()),
        source: Some("Antigravity CLI".into()),
        plan: None,
        note: Some("Shared 5-hour & weekly quota buckets per model group".into()),
        windows,
        observed_at: now_secs,
    })
}

fn short_antigravity_group(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.eq_ignore_ascii_case("Gemini Models") {
        "Gemini".into()
    } else if trimmed.eq_ignore_ascii_case("Claude and GPT models") {
        "Claude & GPT".into()
    } else {
        trimmed
            .strip_suffix(" Models")
            .or_else(|| trimmed.strip_suffix(" models"))
            .unwrap_or(trimmed)
            .to_owned()
    }
}

fn compact_antigravity_group_desc(desc: &str) -> String {
    desc.strip_prefix("Models within this group: ")
        .map(|rest| format!("Models: {rest}"))
        .unwrap_or_else(|| desc.to_owned())
}

/// Parse official Codex CLI `account/rateLimits/read` JSON-RPC result into a normalized snapshot.
///
/// Handles both `rateLimitsByLimitId` (multi-bucket) and the single-bucket `rateLimits`
/// fallback, plus `planType`, `ordinaryUsageAllowed`, `credits`, and `rateLimitResetCredits`.
pub fn parse_codex_rate_limits_json(result: &Value, now_secs: u64) -> Option<RateLimitSnapshot> {
    let ordinary_allowed = result.get("ordinaryUsageAllowed").and_then(Value::as_bool);
    let mut buckets: Vec<(String, &Value)> = Vec::new();
    if let Some(map) = result.get("rateLimitsByLimitId").and_then(Value::as_object) {
        let mut keys: Vec<&String> = map.keys().collect();
        keys.sort_by_key(|k| (if k.as_str() == "codex" { 0 } else { 1 }, k.as_str()));
        for k in keys {
            if let Some(obj) = map.get(k) {
                buckets.push((k.clone(), obj));
            }
        }
    }
    if buckets.is_empty()
        && let Some(single) = result.get("rateLimits").filter(|v| v.is_object())
    {
        let id = single
            .get("limitId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("codex")
            .to_owned();
        buckets.push((id, single));
    }
    if buckets.is_empty() {
        return None;
    }

    let mut windows = Vec::new();
    let mut plan: Option<String> = None;
    let mut note_parts: Vec<String> = Vec::new();
    let mut saw_credits = false;
    let multi_bucket = buckets.len() > 1;

    for (bucket_id, b) in &buckets {
        if plan.is_none() {
            plan = b
                .get("planType")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(format_codex_plan);
        }
        if !saw_credits && let Some(credits) = b.get("credits").filter(|v| v.is_object()) {
            let unlimited = credits.get("unlimited").and_then(Value::as_bool).unwrap_or(false);
            let has_credits = credits.get("hasCredits").and_then(Value::as_bool).unwrap_or(false);
            if unlimited {
                note_parts.push("Unlimited credits".into());
                saw_credits = true;
            } else if has_credits {
                if let Some(bal) = credits.get("balance").and_then(Value::as_str).and_then(format_credit_balance) {
                    note_parts.push(format!("{bal} credits"));
                } else {
                    note_parts.push("Extra credits available".into());
                }
                saw_credits = true;
            }
        }

        let bucket_reached = b.get("rateLimitReachedType").is_some_and(|v| !v.is_null())
            || b.get("spendControlReached").and_then(Value::as_bool) == Some(true)
            || ordinary_allowed == Some(false);
        let bucket_prefix = if multi_bucket {
            b.get("limitName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(bucket_id.as_str())
        } else {
            ""
        };

        for (slot, field) in [("primary", "primary"), ("secondary", "secondary")] {
            let Some(win) = b.get(field).filter(|v| v.is_object()) else {
                continue;
            };
            let Some(used_pct) = win.get("usedPercent").and_then(Value::as_f64) else {
                continue;
            };
            let utilization = normalize_utilization(used_pct as f32);
            let dur_mins = win.get("windowDurationMins").and_then(Value::as_u64);
            let resets_at = win.get("resetsAt").and_then(parse_json_epoch_secs);
            let (win_slug, win_label) = format_codex_window(dur_mins, slot);
            let id = format!("{bucket_id}:{win_slug}");
            let label = if bucket_prefix.is_empty() {
                win_label
            } else {
                format!("{bucket_prefix} · {win_label}")
            };
            let status = if bucket_reached || utilization >= 1.0 {
                LimitStatus::Rejected
            } else if utilization >= 0.80 {
                LimitStatus::Warning
            } else {
                LimitStatus::Allowed
            };
            windows.push(RateLimitWindow {
                id,
                label,
                utilization,
                remaining: None,
                limit: None,
                resets_at,
                status,
                is_using_overage: false,
                detail: None,
            });
        }
    }

    if windows.is_empty() {
        return None;
    }

    if let Some(avail) = result
        .pointer("/rateLimitResetCredits/availableCount")
        .and_then(Value::as_u64)
        .filter(|&n| n > 0)
    {
        let word = if avail == 1 { "reset credit" } else { "reset credits" };
        note_parts.push(format!("{avail} {word} available"));
    }

    windows.sort_by_key(|w| (window_sort_rank(&w.id), w.id.clone()));
    let account_label = match &plan {
        Some(p) => Some(format!("ChatGPT {p}")),
        None => Some("ChatGPT subscription".into()),
    };
    let note = (!note_parts.is_empty()).then(|| note_parts.join(" · "));

    Some(RateLimitSnapshot {
        provider: CloudProvider::OpenAi,
        auth_kind: LimitAuthKind::Subscription,
        account_key: "codex-cli".into(),
        account_label,
        source: Some("Codex CLI".into()),
        plan,
        note,
        windows,
        observed_at: now_secs,
    })
}

fn format_codex_window(dur_mins: Option<u64>, fallback_slot: &str) -> (String, String) {
    match dur_mins {
        Some(300) => ("5h".into(), "5-hour".into()),
        Some(10_080) => ("7d".into(), "Weekly".into()),
        Some(m) if m > 0 && m % 1_440 == 0 => {
            let d = m / 1_440;
            (format!("{d}d"), format!("{d}-day"))
        }
        Some(m) if m > 0 && m % 60 == 0 => {
            let h = m / 60;
            (format!("{h}h"), format!("{h}-hour"))
        }
        Some(m) if m > 0 => (format!("{m}m"), format!("{m}m")),
        _ => (fallback_slot.into(), if fallback_slot == "primary" { "Primary".into() } else { "Secondary".into() }),
    }
}

fn format_codex_plan(plan: &str) -> String {
    match plan.trim().to_ascii_lowercase().as_str() {
        "prolite" | "pro_lite" => "Pro Lite".into(),
        "pro" => "Pro".into(),
        "plus" => "Plus".into(),
        "team" => "Team".into(),
        "business" => "Business".into(),
        "enterprise" => "Enterprise".into(),
        "edu" => "Edu".into(),
        "free" => "Free".into(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        }
    }
}

fn format_credit_balance(raw: &str) -> Option<String> {
    let val: f64 = raw.trim().parse().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    let rounded = val.round() as u64;
    let digits = rounded.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    Some(out.chars().rev().collect())
}

fn normalize_utilization(raw: f32) -> f32 {
    if !raw.is_finite() || raw <= 0.0 {
        0.0
    } else if raw > 1.0 && raw <= 100.0 {
        (raw / 100.0).clamp(0.0, 1.0)
    } else {
        raw.clamp(0.0, 1.0)
    }
}

fn parse_status_str(s: &str) -> LimitStatus {
    match s.trim().to_ascii_lowercase().as_str() {
        "rejected" | "blocked" | "rate_limited" => LimitStatus::Rejected,
        "allowed_warning" | "warning" => LimitStatus::Warning,
        _ => LimitStatus::Allowed,
    }
}

fn parse_json_epoch_secs(v: &Value) -> Option<u64> {
    if let Some(n) = v.as_u64() {
        // Normalize millisecond epochs to seconds.
        return Some(if n > 10_000_000_000 { n / 1_000 } else { n });
    }
    if let Some(s) = v.as_str() {
        return s.parse::<u64>().ok().map(|n| if n > 10_000_000_000 { n / 1_000 } else { n }).or_else(|| parse_rfc3339_unix(s));
    }
    None
}

/// Parse an OpenAI relative reset duration like `"250ms"`, `"1s"`, `"6m0s"`, `"1h2m3s"`, `"1d2h"`.
pub fn parse_duration_secs(s: &str) -> Option<u64> {
    let mut rest = s.trim();
    if rest.is_empty() {
        return None;
    }
    if let Ok(plain) = rest.parse::<u64>() {
        return Some(plain);
    }
    let mut total_ms: f64 = 0.0;
    let mut parsed_any = false;
    while !rest.is_empty() {
        let num_end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        if num_end == 0 {
            return None;
        }
        let val: f64 = rest[..num_end].parse().ok()?;
        rest = &rest[num_end..];
        let unit_end = rest.find(|c: char| c.is_ascii_digit() || c == '.').unwrap_or(rest.len());
        let unit = &rest[..unit_end];
        rest = &rest[unit_end..];
        let mult = match unit {
            "ms" => 1.0,
            "s" => 1_000.0,
            "m" => 60_000.0,
            "h" => 3_600_000.0,
            "d" => 86_400_000.0,
            _ => return None,
        };
        total_ms += val * mult;
        parsed_any = true;
    }
    parsed_any.then(|| (total_ms / 1_000.0).ceil().max(1.0) as u64)
}

/// Parse an RFC 3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ` or with fractional seconds / `+00:00`)
/// into Unix epoch seconds without external date crates.
pub fn parse_rfc3339_unix(s: &str) -> Option<u64> {
    let s = s.trim();
    let (date, time_and_tz) = s.split_once('T').or_else(|| s.split_once('t'))?;
    let mut dparts = date.split('-');
    let year: i64 = dparts.next()?.parse().ok()?;
    let month: u32 = dparts.next()?.parse().ok()?;
    let day: u32 = dparts.next()?.parse().ok()?;
    if dparts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (time_part, tz_offset_secs): (&str, i64) = if let Some(t) = time_and_tz.strip_suffix('Z').or_else(|| time_and_tz.strip_suffix('z')) {
        (t, 0)
    } else if let Some(idx) = time_and_tz.rfind(['+', '-']) {
        let (t, tz) = time_and_tz.split_at(idx);
        let sign = if tz.starts_with('-') { -1 } else { 1 };
        let (th, tm) = tz[1..].split_once(':')?;
        let oh: i64 = th.parse().ok()?;
        let om: i64 = tm.parse().ok()?;
        (t, sign * (oh * 3600 + om * 60))
    } else {
        return None;
    };
    let time_whole = time_part.split('.').next()?;
    let mut tparts = time_whole.split(':');
    let hour: i64 = tparts.next()?.parse().ok()?;
    let min: i64 = tparts.next()?.parse().ok()?;
    let sec: i64 = tparts.next()?.parse().ok()?;
    if tparts.next().is_some() || !(0..24).contains(&hour) || !(0..60).contains(&min) || !(0..=60).contains(&sec) {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    let epoch = days * 86_400 + hour * 3600 + min * 60 + sec - tz_offset_secs;
    u64::try_from(epoch).ok()
}

/// Howard Hinnant's civil-from-epoch algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_rfc3339_and_openai_durations() {
        assert_eq!(parse_rfc3339_unix("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_unix("2026-12-18T18:05:00Z"), Some(1_797_617_100));
        assert_eq!(parse_rfc3339_unix("2026-12-18T18:05:00.250+00:00"), Some(1_797_617_100));
        assert_eq!(parse_duration_secs("250ms"), Some(1));
        assert_eq!(parse_duration_secs("1s"), Some(1));
        assert_eq!(parse_duration_secs("6m30s"), Some(390));
        assert_eq!(parse_duration_secs("1h2m3s"), Some(3_723));
        assert_eq!(parse_duration_secs("1d2h"), Some(93_600));
    }

    #[test]
    fn parses_anthropic_and_openai_headers() {
        let anth = vec![
            ("anthropic-ratelimit-requests-limit".into(), "50".into()),
            ("anthropic-ratelimit-requests-remaining".into(), "10".into()),
            ("anthropic-ratelimit-requests-reset".into(), "2026-12-18T18:05:00Z".into()),
            ("anthropic-ratelimit-tokens-limit".into(), "100000".into()),
            ("anthropic-ratelimit-tokens-remaining".into(), "85000".into()),
        ];
        let w = parse_anthropic_headers(&anth, 200, 1_797_617_000);
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].id, "requests");
        assert!((w[0].utilization - 0.80).abs() < 0.001);
        assert_eq!(w[0].status, LimitStatus::Warning);
        assert_eq!(w[0].resets_at, Some(1_797_617_100));
        assert_eq!(w[1].id, "tokens");
        assert_eq!(w[1].status, LimitStatus::Allowed);

        let oai = vec![
            ("x-ratelimit-limit-requests".into(), "500".into()),
            ("x-ratelimit-remaining-requests".into(), "0".into()),
            ("x-ratelimit-reset-requests".into(), "45s".into()),
        ];
        let w2 = parse_openai_headers(&oai, 429, 1_000);
        assert_eq!(w2.len(), 1);
        assert_eq!(w2[0].status, LimitStatus::Rejected);
        assert_eq!(w2[0].resets_at, Some(1_045));
    }

    #[test]
    fn parses_claude_rate_limit_event_and_merges_sibling_windows() {
        let w5 = parse_claude_rate_limit_info(&json!({
            "rateLimitType": "five_hour",
            "status": "allowed_warning",
            "utilization": 0.84,
            "resetsAt": 2_000_000,
            "isUsingOverage": false
        }));
        let w7 = parse_claude_rate_limit_info(&json!({
            "rateLimitType": "seven_day",
            "status": "allowed",
            "utilization": 0.31,
            "resetsAt": 2_500_000,
            "isUsingOverage": true,
            "overageStatus": "allowed_warning",
            "overageResetsAt": 2_600_000
        }));
        let mut store = RateLimitStore::default();
        store.upsert(RateLimitSnapshot {
            provider: CloudProvider::Anthropic,
            auth_kind: LimitAuthKind::ClaudeCli,
            account_key: "claude-cli".into(),
            account_label: Some("Claude Max".into()),
            source: Some("Claude Code".into()),
            plan: None,
            note: None,
            windows: w5,
            observed_at: 1_990_000,
        });
        let merged = store.upsert(RateLimitSnapshot {
            provider: CloudProvider::Anthropic,
            auth_kind: LimitAuthKind::ClaudeCli,
            account_key: "claude-cli".into(),
            account_label: None,
            source: Some("Claude Code".into()),
            plan: None,
            note: None,
            windows: w7,
            observed_at: 1_990_010,
        });
        assert_eq!(merged.windows.len(), 3);
        assert_eq!(merged.windows[0].id, "five_hour");
        assert_eq!(merged.windows[1].id, "seven_day");
        assert_eq!(merged.windows[2].id, "overage");
        assert_eq!(merged.account_label.as_deref(), Some("Claude Max"));

        // Separate API key account stays isolated from Claude subscription.
        store.upsert(RateLimitSnapshot {
            provider: CloudProvider::Anthropic,
            auth_kind: LimitAuthKind::ApiKey,
            account_key: "sk-ant-…9a01".into(),
            account_label: None,
            source: Some("API headers".into()),
            plan: None,
            note: None,
            windows: vec![],
            observed_at: 1_990_020,
        });
        assert_eq!(store.snapshots.len(), 2);
        assert_eq!(
            store.for_provider(CloudProvider::Anthropic, Some(LimitAuthKind::ClaudeCli)).unwrap().windows.len(),
            3
        );
    }

    #[test]
    fn parses_antigravity_usage_json() {
        let raw = json!({
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "description": "Models within this group: Gemini 4 Neon, Gemini 4 Carbon",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.92,
                                    "reset_time": "2026-12-24T20:52:17Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.15,
                                    "reset_time": "2026-12-18T20:15:53Z"
                                }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {
                                    "id": "3p-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.0
                                }
                            ]
                        }
                    ]
                }
            }
        });
        let snap = parse_antigravity_usage_json(&raw, 1_797_617_000).expect("parsed");
        assert_eq!(snap.provider, CloudProvider::Google);
        assert_eq!(snap.auth_kind, LimitAuthKind::Acp);
        assert_eq!(snap.source.as_deref(), Some("Antigravity CLI"));
        assert_eq!(snap.windows.len(), 3);
        assert_eq!(snap.windows[0].id, "gemini-5h");
        assert_eq!(snap.windows[0].label, "Gemini · 5-hour");
        assert!((snap.windows[0].utilization - 0.85).abs() < 0.01);
        assert_eq!(snap.windows[0].status, LimitStatus::Warning);
        assert_eq!(snap.windows[0].detail.as_deref(), Some("Models: Gemini 4 Neon, Gemini 4 Carbon"));
        assert_eq!(snap.windows[1].id, "gemini-weekly");
        assert_eq!(snap.windows[1].label, "Gemini · Weekly");
        assert_eq!(snap.windows[2].id, "3p-5h");
        assert_eq!(snap.windows[2].label, "Claude & GPT · 5-hour");
        assert_eq!(snap.windows[2].status, LimitStatus::Rejected);
    }

    #[test]
    fn parses_codex_rate_limits_json() {
        let raw = json!({
            "ordinaryUsageAllowed": true,
            "rateLimits": {
                "limitId": "codex",
                "primary": { "usedPercent": 90, "windowDurationMins": 10080, "resetsAt": 1797963157 },
                "secondary": { "usedPercent": 24, "windowDurationMins": 300, "resetsAt": 1797630000 },
                "credits": { "hasCredits": true, "unlimited": false, "balance": "55354.1865" },
                "planType": "prolite",
                "rateLimitReachedType": null
            },
            "rateLimitsByLimitId": {
                "codex": {
                    "limitId": "codex",
                    "primary": { "usedPercent": 90, "windowDurationMins": 10080, "resetsAt": 1797963157 },
                    "secondary": { "usedPercent": 24, "windowDurationMins": 300, "resetsAt": 1797630000 },
                    "credits": { "hasCredits": true, "unlimited": false, "balance": "55354.1865" },
                    "planType": "prolite",
                    "rateLimitReachedType": null
                }
            },
            "rateLimitResetCredits": { "availableCount": 1 }
        });
        let snap = parse_codex_rate_limits_json(&raw, 1_797_617_000).expect("parsed");
        assert_eq!(snap.provider, CloudProvider::OpenAi);
        assert_eq!(snap.auth_kind, LimitAuthKind::Subscription);
        assert_eq!(snap.account_key, "codex-cli");
        assert_eq!(snap.account_label.as_deref(), Some("ChatGPT Pro Lite"));
        assert_eq!(snap.source.as_deref(), Some("Codex CLI"));
        assert_eq!(snap.plan.as_deref(), Some("Pro Lite"));
        assert_eq!(snap.note.as_deref(), Some("55,354 credits · 1 reset credit available"));
        assert_eq!(snap.windows.len(), 2);
        // 5-hour sorted before Weekly
        assert_eq!(snap.windows[0].id, "codex:5h");
        assert_eq!(snap.windows[0].label, "5-hour");
        assert!((snap.windows[0].utilization - 0.24).abs() < 0.001);
        assert_eq!(snap.windows[0].status, LimitStatus::Allowed);
        assert_eq!(snap.windows[1].id, "codex:7d");
        assert_eq!(snap.windows[1].label, "Weekly");
        assert!((snap.windows[1].utilization - 0.90).abs() < 0.001);
        assert_eq!(snap.windows[1].status, LimitStatus::Warning);
    }

    #[test]
    fn store_persists_atomically_with_private_permissions() {
        let dir = std::env::temp_dir().join(format!("tasuke-limits-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("limits.json");
        let snap = RateLimitSnapshot {
            provider: CloudProvider::OpenAi,
            auth_kind: LimitAuthKind::ApiKey,
            account_key: "sk-…1234".into(),
            account_label: Some("sk-…1234".into()),
            source: Some("API headers".into()),
            plan: None,
            note: None,
            windows: vec![RateLimitWindow {
                id: "requests".into(),
                label: "Requests/min".into(),
                utilization: 0.25,
                remaining: Some(375),
                limit: Some(500),
                resets_at: Some(9_999_999_999),
                status: LimitStatus::Allowed,
                is_using_overage: false,
                detail: None,
            }],
            observed_at: 1_800_000_000,
        };
        RateLimitStore::record(&path, snap.clone()).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let loaded = RateLimitStore::load(&path);
        assert_eq!(loaded.snapshots, vec![snap]);
        let _ = fs::remove_dir_all(&dir);
    }
}

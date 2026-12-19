//! Cloud provider rate limits and subscription quota windows.
//!
//! Populated strictly from official channels:
//! - Passive in-band telemetry:
//!   - Anthropic Messages API HTTP response headers (`anthropic-ratelimit-*`)
//!   - OpenAI Responses API HTTP response headers (`x-ratelimit-*`, `retry-after`)
//!   - Unmodified Claude Code CLI `rate_limit_event` stdout frames
//! - Cached on-demand official CLI probes (see [`crate::limits_probe`]):
//!   - Official Claude Code CLI `claude -p ...` `get_usage` control request
//!   - Official Antigravity CLI `agy usage --json`
//!   - Official Codex CLI `codex app-server` JSON-RPC `account/rateLimits/read`
//!   - Official OpenCode CLI `opencode api` + `opencode stats` for OpenCode Go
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

/// Rate-limit / quota status for an external CLI subscription that is not one of
/// Tasuke's built-in [`CloudProvider`] backends (for example **OpenCode Go**).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExternalLimitSnapshot {
    /// Stable provider slug (`"opencode-go"`).
    pub id: String,
    /// Display name (`"OpenCode Go"`).
    pub name: String,
    /// Short telemetry origin label (`"OpenCode CLI"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Account / connection label (e.g. `"OAuth · Default"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    /// Plan / activation badge (e.g. `"Enabled"`, `"Go"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// Chat models available under this subscription.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// Rolling quota windows when reported by the CLI.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<RateLimitWindow>,
    /// Optional local CLI usage summary (e.g. `"Last 7d: 14 prompts · 420k tokens"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_summary: Option<String>,
    /// Honest account-level footnote (e.g. rolling quota rules / console note).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Official web console URL for live quota bars and plan management.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manage_url: Option<String>,
    /// Unix epoch seconds when last updated.
    pub observed_at: u64,
}

impl ExternalLimitSnapshot {
    pub fn merge_from(&mut self, incoming: ExternalLimitSnapshot) {
        self.name = incoming.name;
        if incoming.source.is_some() {
            self.source = incoming.source;
        }
        if incoming.account_label.is_some() {
            self.account_label = incoming.account_label;
        }
        if incoming.plan.is_some() {
            self.plan = incoming.plan;
        }
        if !incoming.models.is_empty() {
            self.models = incoming.models;
        }
        if incoming.local_summary.is_some() {
            self.local_summary = incoming.local_summary;
        }
        if incoming.note.is_some() {
            self.note = incoming.note;
        }
        if incoming.manage_url.is_some() {
            self.manage_url = incoming.manage_url;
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
}

/// On-disk store of passively observed and probed rate-limit snapshots (`limits.json`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RateLimitStore {
    #[serde(default)]
    pub snapshots: Vec<RateLimitSnapshot>,
    /// External CLI subscriptions / harnesses (e.g. OpenCode Go).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external: Vec<ExternalLimitSnapshot>,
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

    /// Merge an external CLI subscription snapshot into this in-memory store.
    pub fn upsert_external(&mut self, incoming: ExternalLimitSnapshot) -> ExternalLimitSnapshot {
        if let Some(existing) = self.external.iter_mut().find(|e| e.id == incoming.id) {
            existing.merge_from(incoming);
            return existing.clone();
        }
        let mut snap = incoming;
        snap.windows.sort_by_key(|w| (window_sort_rank(&w.id), w.id.clone()));
        self.external.push(snap.clone());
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

/// Parse the official Claude Code CLI `get_usage` control response (plus optional
/// `initialize` control response for account/model context) into a [`RateLimitSnapshot`].
///
/// Percentage fields in Claude Code's `get_usage` payload are reported on a `0..=100`
/// scale (`percent`, `percent_precise`, `utilization`, `utilization_precise`).
pub fn parse_claude_usage_json(resp: &Value, init: Option<&Value>, now_secs: u64) -> Option<RateLimitSnapshot> {
    let root = resp.pointer("/response/response").unwrap_or(resp);
    let rl = root.get("rate_limits")?;
    if root.get("rate_limits_available").and_then(Value::as_bool) == Some(false) {
        return None;
    }

    // Account metadata & primary model list from optional `initialize` payload.
    let init_root = init.map(|v| v.pointer("/response/response").unwrap_or(v));
    let sub_raw = root
        .get("subscription_type")
        .and_then(Value::as_str)
        .or_else(|| init_root.and_then(|r| r.pointer("/account/subscriptionType").and_then(Value::as_str)))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let email = init_root
        .and_then(|r| r.pointer("/account/email").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let plan = sub_raw.map(|s| {
        let low = s.to_ascii_lowercase();
        if let Some(rest) = low.strip_prefix("claude ") {
            capitalize_first(rest)
        } else {
            capitalize_first(&low)
        }
    });
    let account_label = match (plan.as_deref(), email) {
        (Some(p), Some(e)) => Some(format!("Claude {p} · {e}")),
        (Some(p), None) => Some(format!("Claude {p}")),
        (None, Some(e)) => Some(e.to_owned()),
        (None, None) => Some("Claude subscription".into()),
    };

    let init_models: Vec<String> = init_root
        .and_then(|r| r.get("models").and_then(Value::as_array))
        .map(|arr| {
            let mut names = Vec::new();
            for m in arr {
                if m.get("value").and_then(Value::as_str) == Some("default")
                    || m.get("overflow").and_then(Value::as_bool) == Some(true)
                {
                    continue;
                }
                if let Some(dn) = m.get("displayName").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                    let clean = dn.strip_suffix(" (recommended)").unwrap_or(dn).trim();
                    let label = if clean.to_ascii_lowercase().starts_with("claude") {
                        clean.to_owned()
                    } else {
                        format!("Claude {clean}")
                    };
                    if !names.contains(&label) {
                        names.push(label);
                    }
                }
            }
            names
        })
        .unwrap_or_default();
    let models_detail = (!init_models.is_empty()).then(|| format!("Models: {}", init_models.join(", ")));

    // 7-day surface breakdown (e.g. "Share: Claude Code 99% · Chats 1%").
    let weekly_breakdown = rl
        .pointer("/seven_day_breakdown/rows")
        .and_then(Value::as_array)
        .and_then(|rows| {
            let parts: Vec<String> = rows
                .iter()
                .filter_map(|r| {
                    let pct = r.get("percent").and_then(Value::as_u64)?;
                    if pct == 0 {
                        return None;
                    }
                    let name = r.get("display_name").and_then(Value::as_str)?.trim();
                    (!name.is_empty()).then(|| format!("{name} {pct}%"))
                })
                .collect();
            (!parts.is_empty()).then(|| format!("Usage share: {}", parts.join(" · ")))
        });

    let scoped_shares: Vec<(usize, u64, u64)> = rl
        .get("weekly_scoped_shares")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    Some((
                        s.get("limit_index").and_then(Value::as_u64)? as usize,
                        s.get("used_percent_of_weekly").and_then(Value::as_u64)?,
                        s.get("allowance_percent_of_weekly").and_then(Value::as_u64)?,
                    ))
                })
                .collect()
        })
        .unwrap_or_default();

    let mut windows: Vec<RateLimitWindow> = Vec::new();

    if let Some(limits_arr) = rl.get("limits").and_then(Value::as_array) {
        for (idx, item) in limits_arr.iter().enumerate() {
            let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
            let pct_raw = item
                .get("percent_precise")
                .or_else(|| item.get("percent"))
                .and_then(Value::as_f64);
            let Some(pct_raw) = pct_raw else { continue };
            let utilization = ((pct_raw / 100.0) as f32).clamp(0.0, 1.0);
            let resets_at = item.get("resets_at").and_then(parse_json_epoch_secs);
            let status = parse_claude_severity(item.get("severity").and_then(Value::as_str), utilization);

            let (id, label, detail) = match kind {
                "session" => ("five_hour".to_owned(), "5-hour".to_owned(), models_detail.clone()),
                "weekly_all" => ("seven_day".to_owned(), "Weekly".to_owned(), weekly_breakdown.clone()),
                "weekly_scoped" => {
                    let scope_name = item
                        .pointer("/scope/model/display_name")
                        .or_else(|| item.pointer("/scope/surface/display_name"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Scoped");
                    let scope_key = item
                        .get("scope_key")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_else(|| scope_name.to_ascii_lowercase());
                    let detail = scoped_shares
                        .iter()
                        .find(|(li, _, _)| *li == idx)
                        .map(|(_, used_w, allow_w)| format!("Model pool · {used_w}% of {allow_w}% weekly allowance"));
                    (format!("seven_day_{scope_key}"), format!("{scope_name} · Weekly"), detail)
                }
                _ => continue,
            };

            if let Some(existing) = windows.iter_mut().find(|w| w.id == id) {
                *existing = RateLimitWindow {
                    id,
                    label,
                    utilization,
                    remaining: None,
                    limit: None,
                    resets_at,
                    status,
                    is_using_overage: false,
                    detail,
                };
            } else {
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
    }

    // Fallback when `limits` array is absent: read legacy `five_hour`, `seven_day`, and `model_scoped`.
    if windows.is_empty() {
        for (field, id, label, detail) in [
            ("five_hour", "five_hour", "5-hour", models_detail.clone()),
            ("seven_day", "seven_day", "Weekly", weekly_breakdown.clone()),
            ("seven_day_opus", "seven_day_opus", "Opus · Weekly", None),
            ("seven_day_sonnet", "seven_day_sonnet", "Sonnet · Weekly", None),
        ] {
            if let Some(obj) = rl.get(field).and_then(Value::as_object)
                && let Some(pct_raw) = obj
                    .get("utilization_precise")
                    .or_else(|| obj.get("utilization"))
                    .and_then(Value::as_f64)
            {
                let utilization = ((pct_raw / 100.0) as f32).clamp(0.0, 1.0);
                let resets_at = obj.get("resets_at").and_then(parse_json_epoch_secs);
                let status = parse_claude_severity(None, utilization);
                windows.push(RateLimitWindow {
                    id: id.to_owned(),
                    label: label.to_owned(),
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
        if let Some(ms) = rl.get("model_scoped").and_then(Value::as_array) {
            for item in ms {
                let Some(name) = item.get("display_name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let Some(pct_raw) = item
                    .get("utilization_precise")
                    .or_else(|| item.get("utilization"))
                    .and_then(Value::as_f64)
                else {
                    continue;
                };
                let utilization = ((pct_raw / 100.0) as f32).clamp(0.0, 1.0);
                let resets_at = item.get("resets_at").and_then(parse_json_epoch_secs);
                let id = format!("seven_day_{}", name.to_ascii_lowercase());
                if !windows.iter().any(|w| w.id == id) {
                    windows.push(RateLimitWindow {
                        id,
                        label: format!("{name} · Weekly"),
                        utilization,
                        remaining: None,
                        limit: None,
                        resets_at,
                        status: parse_claude_severity(None, utilization),
                        is_using_overage: false,
                        detail: None,
                    });
                }
            }
        }
    }

    if windows.is_empty() {
        return None;
    }

    let mut note_parts: Vec<String> = Vec::new();
    if let Some(extra) = rl.get("extra_usage").and_then(Value::as_object) {
        let enabled = extra.get("is_enabled").and_then(Value::as_bool).unwrap_or(false);
        if enabled {
            if let Some(pct) = extra.get("utilization").and_then(Value::as_f64) {
                let util = ((pct / 100.0) as f32).clamp(0.0, 1.0);
                windows.push(RateLimitWindow {
                    id: "overage".into(),
                    label: "Extra Usage".into(),
                    utilization: util,
                    remaining: None,
                    limit: None,
                    resets_at: None,
                    status: parse_claude_severity(None, util),
                    is_using_overage: util > 0.0,
                    detail: None,
                });
            } else {
                note_parts.push("Extra Usage enabled".into());
            }
        } else {
            note_parts.push("Extra Usage off".into());
        }
    }

    windows.sort_by_key(|w| (window_sort_rank(&w.id), w.id.clone()));
    Some(RateLimitSnapshot {
        provider: CloudProvider::Anthropic,
        auth_kind: LimitAuthKind::ClaudeCli,
        account_key: "claude-cli".into(),
        account_label,
        source: Some("Claude Code".into()),
        plan,
        note: (!note_parts.is_empty()).then(|| note_parts.join(" · ")),
        windows,
        observed_at: now_secs,
    })
}

fn parse_claude_severity(severity: Option<&str>, utilization: f32) -> LimitStatus {
    match severity.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("critical" | "rejected" | "blocked") => LimitStatus::Rejected,
        Some("warning" | "allowed_warning") => LimitStatus::Warning,
        _ if utilization >= 1.0 => LimitStatus::Rejected,
        _ if utilization >= 0.75 => LimitStatus::Warning,
        _ => LimitStatus::Allowed,
    }
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.trim().chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// Official OpenCode Console URL for viewing live OpenCode Go rolling usage meters.
pub const OPENCODE_CONSOLE_URL: &str = "https://opencode.ai/console";

/// Parse official `opencode api` (`GET /api/provider/opencode-go`,
/// `GET /api/integration/opencode`, `GET /api/model`) and optional
/// `opencode stats --days 7 --models --json` payloads into an [`ExternalLimitSnapshot`].
pub fn parse_opencode_go_probe(
    provider_json: &Value,
    integration_json: Option<&Value>,
    models_json: Option<&Value>,
    stats_json: Option<&Value>,
    now_secs: u64,
) -> Option<ExternalLimitSnapshot> {
    let pdata = provider_json.get("data").unwrap_or(provider_json);
    let pid = pdata.get("id").and_then(Value::as_str).unwrap_or("");
    let activation = pdata.get("activation").and_then(Value::as_str).unwrap_or("");
    if pid != "opencode-go" || activation.eq_ignore_ascii_case("disabled") {
        return None;
    }

    let name = pdata
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("OpenCode Go")
        .to_owned();

    let idata = integration_json.map(|v| v.get("data").unwrap_or(v));
    let conn = idata.and_then(|d| d.get("connections").and_then(Value::as_array)).and_then(|arr| arr.first());
    let conn_label = conn
        .and_then(|c| c.get("label").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let conn_method = conn
        .and_then(|c| c.get("method").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let account_label = match (conn_method, conn_label) {
        (Some(m), Some(l)) => Some(format!("{} · {l}", if m.eq_ignore_ascii_case("oauth") { "OAuth" } else { m })),
        (None, Some(l)) => Some(l.to_owned()),
        (Some(m), None) => Some(m.to_owned()),
        (None, None) => None,
    };

    let manage_url = idata
        .and_then(|d| d.get("methods").and_then(Value::as_array))
        .and_then(|methods| {
            methods.iter().find_map(|m| {
                m.get("form").and_then(Value::as_array)?.iter().find_map(|f| {
                    (f.get("key").and_then(Value::as_str) == Some("server"))
                        .then(|| f.get("default").and_then(Value::as_str))
                        .flatten()
                })
            })
        })
        .map(str::trim)
        .filter(|s| s.starts_with("https://"))
        .unwrap_or(OPENCODE_CONSOLE_URL)
        .to_owned();

    let mut models: Vec<String> = models_json
        .and_then(|v| v.get("data").and_then(Value::as_array))
        .map(|arr| {
            let mut out = Vec::new();
            for m in arr {
                if m.get("providerID").and_then(Value::as_str) != Some("opencode-go") {
                    continue;
                }
                if m.get("type").and_then(Value::as_str).is_some_and(|t| t != "chat") {
                    continue;
                }
                let display = m
                    .get("name")
                    .or_else(|| m.get("modelID"))
                    .or_else(|| m.get("id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(d) = display
                    && !out.iter().any(|e| e == d)
                {
                    out.push(d.to_owned());
                }
            }
            out
        })
        .unwrap_or_default();
    models.sort();

    let local_summary = stats_json.and_then(|st| {
        let prompts = st.get("prompts").and_then(Value::as_u64).unwrap_or(0);
        let sessions = st.get("sessions").and_then(Value::as_u64).unwrap_or(0);
        let tok_in = st.pointer("/tokens/input").and_then(Value::as_u64).unwrap_or(0);
        let tok_out = st.pointer("/tokens/output").and_then(Value::as_u64).unwrap_or(0);
        let total_tok = tok_in.saturating_add(tok_out);
        if prompts == 0 && sessions == 0 && total_tok == 0 {
            return None;
        }
        let mut parts = Vec::new();
        if sessions > 0 {
            parts.push(if sessions == 1 { "1 session".into() } else { format!("{sessions} sessions") });
        }
        if prompts > 0 {
            parts.push(if prompts == 1 { "1 prompt".into() } else { format!("{prompts} prompts") });
        }
        if total_tok > 0 {
            parts.push(format!("{} tokens", format_compact_count(total_tok)));
        }
        Some(format!("Local OpenCode (7d): {}", parts.join(" · ")))
    });

    let plan = if activation.eq_ignore_ascii_case("enabled") {
        Some("Go".into())
    } else {
        None
    };

    Some(ExternalLimitSnapshot {
        id: "opencode-go".into(),
        name,
        source: Some("OpenCode CLI".into()),
        account_label,
        plan,
        models,
        windows: Vec::new(),
        local_summary,
        note: Some(
            "OpenCode CLI does not yet expose live rolling 5-hour / weekly Go quota meters; check the OpenCode Console for live bars."
                .into(),
        ),
        manage_url: Some(manage_url),
        observed_at: now_secs,
    })
}

fn format_compact_count(n: u64) -> String {
    if n < 1_000 {
        n.to_string()
    } else if n < 1_000_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    }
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

    #[test]
    fn parses_claude_get_usage_with_model_scoped_limits_and_breakdown() {
        let init = json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": "init-1",
                "response": {
                    "models": [
                        {"value": "default", "displayName": "Default (recommended)"},
                        {"value": "opus", "displayName": "Opus 5.5"},
                        {"value": "fable", "displayName": "Fable 5.2"},
                        {"value": "sonnet", "displayName": "Sonnet 5.5"},
                        {"value": "haiku", "displayName": "Haiku 5.5"},
                        {"value": "claude-opus-4-6", "displayName": "Opus 4.6", "overflow": true}
                    ],
                    "account": {
                        "email": "scott@example.com",
                        "subscriptionType": "Claude Max"
                    }
                }
            }
        });
        let usage = json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": "usage-1",
                "response": {
                    "subscription_type": "max",
                    "rate_limits_available": true,
                    "rate_limits": {
                        "limits": [
                            {"kind": "session", "group": "session", "percent": 0, "percent_precise": 0.5, "severity": "normal", "resets_at": null},
                            {"kind": "weekly_all", "group": "weekly", "percent": 75, "percent_precise": 74.3, "severity": "warning", "resets_at": "2026-12-20T05:00:00+00:00"},
                            {"kind": "weekly_scoped", "group": "weekly", "percent": 100, "percent_precise": 100, "severity": "critical", "resets_at": "2026-12-20T05:00:00+00:00", "scope": {"model": {"display_name": "Fable"}}, "scope_key": "fable"}
                        ],
                        "weekly_scoped_shares": [
                            {"limit_index": 2, "used_percent_of_weekly": 50, "allowance_percent_of_weekly": 50}
                        ],
                        "seven_day_breakdown": {
                            "rows": [
                                {"key": "claude_code", "display_name": "Claude Code", "percent": 99},
                                {"key": "chat", "display_name": "Chats", "percent": 1},
                                {"key": "other", "display_name": "Other", "percent": 0}
                            ]
                        },
                        "extra_usage": {"is_enabled": false}
                    }
                }
            }
        });

        let snap = parse_claude_usage_json(&usage, Some(&init), 1_797_643_800).expect("parsed");
        assert_eq!(snap.provider, CloudProvider::Anthropic);
        assert_eq!(snap.auth_kind, LimitAuthKind::ClaudeCli);
        assert_eq!(snap.account_label.as_deref(), Some("Claude Max · scott@example.com"));
        assert_eq!(snap.source.as_deref(), Some("Claude Code"));
        assert_eq!(snap.note.as_deref(), Some("Extra Usage off"));
        assert_eq!(snap.windows.len(), 3);

        // 0.5% stays 0.005 (not mistakenly treated as 50%) and lists primary Claude models.
        assert_eq!(snap.windows[0].id, "five_hour");
        assert!((snap.windows[0].utilization - 0.005).abs() < 1e-4);
        assert_eq!(
            snap.windows[0].detail.as_deref(),
            Some("Models: Claude Opus 5.5, Claude Fable 5.2, Claude Sonnet 5.5, Claude Haiku 5.5")
        );

        assert_eq!(snap.windows[1].id, "seven_day");
        assert!((snap.windows[1].utilization - 0.743).abs() < 1e-3);
        assert_eq!(snap.windows[1].status, LimitStatus::Warning);
        assert_eq!(snap.windows[1].detail.as_deref(), Some("Usage share: Claude Code 99% · Chats 1%"));

        assert_eq!(snap.windows[2].id, "seven_day_fable");
        assert_eq!(snap.windows[2].label, "Fable · Weekly");
        assert_eq!(snap.windows[2].status, LimitStatus::Rejected);
        assert_eq!(snap.windows[2].detail.as_deref(), Some("Model pool · 50% of 50% weekly allowance"));
    }

    #[test]
    fn parses_opencode_go_probe_payload() {
        let provider = json!({
            "data": {
                "id": "opencode-go",
                "name": "OpenCode Go",
                "activation": "enabled"
            }
        });
        let integration = json!({
            "data": {
                "id": "opencode",
                "methods": [
                    {"id": "device", "type": "oauth", "form": [{"key": "server", "default": "https://opencode.ai/console"}]}
                ],
                "connections": [
                    {"type": "credential", "label": "Default", "method": "oauth"}
                ]
            }
        });
        let models = json!({
            "data": [
                {"id": "qwen4-max", "providerID": "opencode-go", "type": "chat", "name": "Qwen4 Max"},
                {"id": "claude-haiku-5-5", "providerID": "opencode-go", "type": "chat", "name": "Claude Haiku 5.5"},
                {"id": "qwen3-embedding-8b", "providerID": "opencode-go", "type": "embedding", "name": "Qwen3 Embedding 8B"},
                {"id": "big-pickle", "providerID": "opencode", "type": "chat", "name": "Big Pickle"}
            ]
        });
        let stats = json!({
            "sessions": 3,
            "prompts": 14,
            "tokens": {"input": 120_000, "output": 5_000}
        });

        let ext = parse_opencode_go_probe(&provider, Some(&integration), Some(&models), Some(&stats), 1_797_643_800)
            .expect("parsed");
        assert_eq!(ext.id, "opencode-go");
        assert_eq!(ext.name, "OpenCode Go");
        assert_eq!(ext.source.as_deref(), Some("OpenCode CLI"));
        assert_eq!(ext.account_label.as_deref(), Some("OAuth · Default"));
        assert_eq!(ext.plan.as_deref(), Some("Go"));
        assert_eq!(ext.models, vec!["Claude Haiku 5.5", "Qwen4 Max"]);
        assert_eq!(ext.local_summary.as_deref(), Some("Local OpenCode (7d): 3 sessions · 14 prompts · 125.0k tokens"));
        assert_eq!(ext.manage_url.as_deref(), Some("https://opencode.ai/console"));
    }
}

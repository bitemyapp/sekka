//! Aggregated token usage and API-equivalent cost report types shared by
//! `tasuke-agent`, `tasuke-cli`, and `aizome-tasuke`.
//!
//! Cost numbers are **API-equivalent estimates** computed from public list
//! rates per million tokens; subscription plans (Claude, ChatGPT, Antigravity)
//! are billed separately, and local models always report `$0.00`.

use serde::{Deserialize, Serialize};

use crate::cloud::CloudProvider;

/// Timeframe for historical usage aggregation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageRange {
    Hours24,
    #[default]
    Days7,
    Days30,
    Days90,
    All,
}

impl UsageRange {
    pub const DASHBOARD: [UsageRange; 4] = [
        UsageRange::Hours24,
        UsageRange::Days7,
        UsageRange::Days30,
        UsageRange::Days90,
    ];

    pub fn label(self) -> &'static str {
        match self {
            UsageRange::Hours24 => "24h",
            UsageRange::Days7 => "7d",
            UsageRange::Days30 => "30d",
            UsageRange::Days90 => "90d",
            UsageRange::All => "All",
        }
    }

    pub fn parse(s: &str) -> Option<UsageRange> {
        match s.trim().to_ascii_lowercase().as_str() {
            "24h" | "1d" | "day" => Some(UsageRange::Hours24),
            "7d" | "week" => Some(UsageRange::Days7),
            "30d" | "month" => Some(UsageRange::Days30),
            "90d" | "quarter" => Some(UsageRange::Days90),
            "all" | "ever" => Some(UsageRange::All),
            _ => None,
        }
    }

    /// Lower-bound Unix timestamp (`>= cutoff`) relative to `now_secs`, or `0` for `All`.
    pub fn cutoff_secs(self, now_secs: u64) -> u64 {
        let span = match self {
            UsageRange::Hours24 => 86_400,
            UsageRange::Days7 => 7 * 86_400,
            UsageRange::Days30 => 30 * 86_400,
            UsageRange::Days90 => 90 * 86_400,
            UsageRange::All => return 0,
        };
        now_secs.saturating_sub(span)
    }

    /// Bucket width in seconds for chart aggregation (`1h` for 24h, `1d` for multi-day ranges).
    pub fn bucket_secs(self) -> u64 {
        match self {
            UsageRange::Hours24 => 3_600,
            UsageRange::Days7 | UsageRange::Days30 | UsageRange::Days90 | UsageRange::All => 86_400,
        }
    }

    /// Fixed number of chart buckets for bounded ranges (`None` for `All`).
    pub fn bucket_count(self) -> Option<usize> {
        match self {
            UsageRange::Hours24 => Some(24),
            UsageRange::Days7 => Some(7),
            UsageRange::Days30 => Some(30),
            UsageRange::Days90 => Some(90),
            UsageRange::All => None,
        }
    }
}

/// Token, turn, and API-equivalent cost totals.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageTotals {
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub cache_write_tokens: u64,
    pub completion_tokens: u64,
    /// Peak single-request prompt / context size observed across turns.
    #[serde(default)]
    pub max_prompt_tokens: u64,
    pub turns: u64,
    pub requests: u64,
    pub tool_calls: u64,
    /// Total wall-clock seconds spent waiting on model inference.
    #[serde(default)]
    pub llm_seconds: f64,
    /// Turns originating from delegated subagents (`sessions/delegated/`).
    #[serde(default)]
    pub delegated_turns: u64,
    /// Estimated API-equivalent cost in USD (cloud models only; local models are 0.0).
    pub estimated_cost_usd: f64,
    /// Estimated USD saved from prompt-cache hits compared to uncached input pricing.
    pub cache_savings_usd: f64,
}

impl UsageTotals {
    pub fn total_tokens(&self) -> u64 {
        self.prompt_tokens.saturating_add(self.completion_tokens)
    }

    pub fn fresh_prompt_tokens(&self) -> u64 {
        self.prompt_tokens.saturating_sub(self.cached_tokens)
    }

    /// Share of prompt tokens served from cache in `0.0..=1.0`.
    pub fn cache_hit_ratio(&self) -> f64 {
        if self.prompt_tokens == 0 {
            0.0
        } else {
            (self.cached_tokens as f64 / self.prompt_tokens as f64).clamp(0.0, 1.0)
        }
    }

    /// Average total tokens per metered turn.
    pub fn avg_tokens_per_turn(&self) -> u64 {
        if self.turns == 0 { 0 } else { self.total_tokens() / self.turns }
    }

    /// Average output tokens per metered turn.
    pub fn avg_output_per_turn(&self) -> u64 {
        if self.turns == 0 { 0 } else { self.completion_tokens / self.turns }
    }

    pub fn add_assign(&mut self, other: &UsageTotals) {
        self.prompt_tokens = self.prompt_tokens.saturating_add(other.prompt_tokens);
        self.cached_tokens = self.cached_tokens.saturating_add(other.cached_tokens);
        self.cache_write_tokens = self.cache_write_tokens.saturating_add(other.cache_write_tokens);
        self.completion_tokens = self.completion_tokens.saturating_add(other.completion_tokens);
        self.max_prompt_tokens = self.max_prompt_tokens.max(other.max_prompt_tokens);
        self.turns = self.turns.saturating_add(other.turns);
        self.requests = self.requests.saturating_add(other.requests);
        self.tool_calls = self.tool_calls.saturating_add(other.tool_calls);
        self.llm_seconds += other.llm_seconds;
        self.delegated_turns = self.delegated_turns.saturating_add(other.delegated_turns);
        self.estimated_cost_usd += other.estimated_cost_usd;
        self.cache_savings_usd += other.cache_savings_usd;
    }
}

/// Aggregated usage for one `(provider, model)` pair.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelUsageRow {
    pub provider: Option<CloudProvider>,
    pub model: String,
    pub totals: UsageTotals,
    pub pricing_known: bool,
    /// Peer machine hostnames that served this local model over the tailnet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    /// Number of distinct conversations that used this model in the timeframe.
    #[serde(default)]
    pub sessions: u64,
    /// Mean server-reported decode speed (tokens/sec), when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_decode_tps: Option<f32>,
    /// Unix timestamp of the most recent turn with this model in the timeframe.
    #[serde(default)]
    pub last_used_at: u64,
    /// Completed turns recorded for this model whose harness reported zero tokens.
    #[serde(default)]
    pub unmetered_turns: u64,
}

impl ModelUsageRow {
    pub fn is_local(&self) -> bool {
        self.provider.is_none()
    }

    /// True when turns came from legacy local logs recorded before per-turn model IDs were persisted.
    pub fn is_legacy_unnamed_local(&self) -> bool {
        self.provider.is_none() && self.model == "local"
    }

    /// Human-readable model label for tables and charts.
    pub fn display_name(&self) -> &str {
        if self.is_legacy_unnamed_local() {
            "Local model (unrecorded)"
        } else {
            &self.model
        }
    }
}

/// Per-model token and cost slice inside a single [`UsageBucket`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BucketModelSlice {
    pub provider: Option<CloudProvider>,
    pub model: String,
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub completion_tokens: u64,
    pub turns: u64,
    pub estimated_cost_usd: f64,
}

impl BucketModelSlice {
    pub fn total_tokens(&self) -> u64 {
        self.prompt_tokens.saturating_add(self.completion_tokens)
    }

    pub fn fresh_prompt_tokens(&self) -> u64 {
        self.prompt_tokens.saturating_sub(self.cached_tokens)
    }

    pub fn display_name(&self) -> &str {
        if self.provider.is_none() && self.model == "local" {
            "Local model (unrecorded)"
        } else {
            &self.model
        }
    }
}

/// One hourly or daily time bucket for chart rendering.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageBucket {
    pub start_secs: u64,
    pub label: String,
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub completion_tokens: u64,
    pub turns: u64,
    pub estimated_cost_usd: f64,
    /// Per-model breakdown inside this bucket, sorted descending by total tokens.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_model: Vec<BucketModelSlice>,
}

impl UsageBucket {
    pub fn total_tokens(&self) -> u64 {
        self.prompt_tokens.saturating_add(self.completion_tokens)
    }

    pub fn fresh_prompt_tokens(&self) -> u64 {
        self.prompt_tokens.saturating_sub(self.cached_tokens)
    }
}

/// Aggregated token and cost usage for one conversation in the timeframe.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionUsageRow {
    pub session_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default)]
    pub delegated: bool,
    #[serde(default)]
    pub last_at_secs: u64,
    pub primary_provider: Option<CloudProvider>,
    pub primary_model: String,
    /// Distinct model IDs used in this conversation during the timeframe (primary first).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    pub totals: UsageTotals,
}

impl SessionUsageRow {
    pub fn primary_display_model(&self) -> &str {
        if self.primary_provider.is_none() && self.primary_model == "local" {
            "Local model (unrecorded)"
        } else {
            &self.primary_model
        }
    }
}

/// Complete usage report returned by `UsageIndex::query` and rendered on `Page::Usage`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageReport {
    pub range: UsageRange,
    pub generated_at: u64,
    pub totals: UsageTotals,
    pub cloud_turns: u64,
    pub local_turns: u64,
    /// Total distinct conversations with metered usage in the timeframe.
    #[serde(default)]
    pub total_sessions: u64,
    /// Completed turns in the timeframe whose harness did not report token counts.
    #[serde(default)]
    pub unmetered_turns: u64,
    pub by_model: Vec<ModelUsageRow>,
    pub buckets: Vec<UsageBucket>,
    /// Top conversations in the timeframe ordered by total tokens.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top_sessions: Vec<SessionUsageRow>,
}

/// Componentized API-equivalent cost breakdown in USD.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CostBreakdown {
    pub fresh_input_usd: f64,
    pub cached_input_usd: f64,
    pub cache_write_usd: f64,
    pub output_usd: f64,
    pub total_usd: f64,
    pub cache_savings_usd: f64,
}

/// Public API-equivalent list rates in USD per 1,000,000 tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelRates {
    pub input_per_m: f64,
    pub cache_read_per_m: f64,
    pub cache_write_per_m: f64,
    pub output_per_m: f64,
}

/// Resolve API-equivalent reference pricing for a cloud model ID (`None` for local models or unknown cloud models).
pub fn reference_rates(provider: Option<CloudProvider>, model: &str) -> Option<ModelRates> {
    let provider = provider?;
    let m = model.trim().to_ascii_lowercase();
    match provider {
        CloudProvider::Anthropic => {
            if m.contains("opus") {
                Some(ModelRates { input_per_m: 15.0, cache_read_per_m: 1.5, cache_write_per_m: 18.75, output_per_m: 75.0 })
            } else if m.contains("haiku") {
                Some(ModelRates { input_per_m: 1.0, cache_read_per_m: 0.1, cache_write_per_m: 1.25, output_per_m: 5.0 })
            } else {
                // Sonnet / default Claude tier
                Some(ModelRates { input_per_m: 3.0, cache_read_per_m: 0.3, cache_write_per_m: 3.75, output_per_m: 15.0 })
            }
        }
        CloudProvider::OpenAi => {
            if m.contains("nano") {
                Some(ModelRates { input_per_m: 0.15, cache_read_per_m: 0.015, cache_write_per_m: 0.15, output_per_m: 0.60 })
            } else if m.contains("mini") {
                Some(ModelRates { input_per_m: 0.40, cache_read_per_m: 0.10, cache_write_per_m: 0.40, output_per_m: 1.60 })
            } else if m.contains("pro") {
                Some(ModelRates { input_per_m: 15.0, cache_read_per_m: 3.75, cache_write_per_m: 15.0, output_per_m: 60.0 })
            } else {
                // Flagship GPT-5 / GPT-6 / o-series tier
                Some(ModelRates { input_per_m: 2.5, cache_read_per_m: 0.25, cache_write_per_m: 2.5, output_per_m: 10.0 })
            }
        }
        CloudProvider::Google => {
            if m.contains("flash-lite") || m.contains("lite") {
                Some(ModelRates { input_per_m: 0.10, cache_read_per_m: 0.025, cache_write_per_m: 0.10, output_per_m: 0.40 })
            } else if m.contains("flash") {
                Some(ModelRates { input_per_m: 0.30, cache_read_per_m: 0.075, cache_write_per_m: 0.30, output_per_m: 2.50 })
            } else {
                // Gemini Pro / Neon / Carbon flagship tier
                Some(ModelRates { input_per_m: 1.25, cache_read_per_m: 0.3125, cache_write_per_m: 1.25, output_per_m: 10.0 })
            }
        }
    }
}

/// Estimate a componentized API-equivalent cost breakdown in USD (`None` for local / unknown models).
///
/// `prompt_tokens` is total input (fresh + cached read + cache write), matching `tasuke_agent::Usage`.
pub fn estimate_cost_breakdown_usd(
    provider: Option<CloudProvider>,
    model: &str,
    prompt_tokens: u64,
    cached_tokens: u64,
    cache_write_tokens: u64,
    completion_tokens: u64,
) -> Option<CostBreakdown> {
    let rates = reference_rates(provider, model)?;
    let cached = cached_tokens.min(prompt_tokens);
    let write = cache_write_tokens.min(prompt_tokens.saturating_sub(cached));
    let fresh = prompt_tokens.saturating_sub(cached).saturating_sub(write);
    let per_m = 1_000_000.0;
    let fresh_input_usd = (fresh as f64 * rates.input_per_m) / per_m;
    let cached_input_usd = (cached as f64 * rates.cache_read_per_m) / per_m;
    let cache_write_usd = (write as f64 * rates.cache_write_per_m) / per_m;
    let output_usd = (completion_tokens as f64 * rates.output_per_m) / per_m;
    let total_usd = fresh_input_usd + cached_input_usd + cache_write_usd + output_usd;
    let cache_savings_usd = (cached as f64 * (rates.input_per_m - rates.cache_read_per_m).max(0.0)) / per_m;
    Some(CostBreakdown {
        fresh_input_usd,
        cached_input_usd,
        cache_write_usd,
        output_usd,
        total_usd,
        cache_savings_usd,
    })
}

/// Estimate `(cost_usd, cache_savings_usd)` for one turn or aggregate.
///
/// `prompt_tokens` is total input (fresh + cached read + cache write), matching `tasuke_agent::Usage`.
pub fn estimate_cost_usd(
    provider: Option<CloudProvider>,
    model: &str,
    prompt_tokens: u64,
    cached_tokens: u64,
    cache_write_tokens: u64,
    completion_tokens: u64,
) -> Option<(f64, f64)> {
    let b = estimate_cost_breakdown_usd(
        provider,
        model,
        prompt_tokens,
        cached_tokens,
        cache_write_tokens,
        completion_tokens,
    )?;
    Some((b.total_usd, b.cache_savings_usd))
}

/// Format a UTC Unix timestamp as a short bucket label (`"14:00"` for hourly, `"Dec 18"` for daily).
pub fn format_bucket_label(unix_secs: u64, hourly: bool) -> String {
    if hourly {
        let hour = (unix_secs % 86_400) / 3_600;
        return format!("{hour:02}h");
    }
    let days = (unix_secs / 86_400) as i64;
    let (_, month, day) = civil_from_days(days);
    let mon = match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        _ => "Dec",
    };
    format!("{mon} {day}")
}

/// Howard Hinnant's civil-from-days algorithm (inverse of `days_from_civil`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_cloud_cost_and_cache_savings_and_zero_for_local() {
        assert_eq!(estimate_cost_usd(None, "gemma-4-31b", 100_000, 80_000, 0, 5_000), None);
        // Sonnet: $3/M input, $0.30/M cache read, $3.75/M cache write, $15/M output
        let (cost, saved) =
            estimate_cost_usd(Some(CloudProvider::Anthropic), "claude-sonnet-5-5", 1_000_000, 800_000, 100_000, 100_000)
                .unwrap();
        // fresh=100k ($0.30) + cached=800k ($0.24) + write=100k ($0.375) + out=100k ($1.50) = $2.415
        assert!((cost - 2.415).abs() < 1e-6, "cost={cost}");
        // savings = 800k * ($3 - $0.30) / 1M = $2.16
        assert!((saved - 2.16).abs() < 1e-6, "saved={saved}");
    }

    #[test]
    fn bucket_labels_format_hours_and_dates() {
        assert_eq!(format_bucket_label(1_797_617_100, true), "18h");
        assert_eq!(format_bucket_label(1_797_617_100, false), "Dec 18");
    }

    #[test]
    fn parses_range_flags() {
        assert_eq!(UsageRange::parse("24h"), Some(UsageRange::Hours24));
        assert_eq!(UsageRange::parse("7d"), Some(UsageRange::Days7));
        assert_eq!(UsageRange::parse("30d"), Some(UsageRange::Days30));
        assert_eq!(UsageRange::parse("90d"), Some(UsageRange::Days90));
        assert_eq!(UsageRange::parse("all"), Some(UsageRange::All));
        assert_eq!(UsageRange::parse("nope"), None);
    }
}

//! Tasuke's models: what the machine has, which catalog models fit it and
//! which to recommend, downloading them, and serving them with llama.cpp.
//!
//! Everything here is blocking and thread-based (no async runtime): a window
//! calls it from a worker thread, and long work (a download) runs on its own
//! thread and reports over a channel. See apps/tasuke/DESIGN.md ("Models").
//!
//! ```no_run
//! use tasuke_models::{Catalog, Hardware, Role, recommend, Preferences};
//! let hw = Hardware::detect();
//! let catalog = Catalog::load_default();
//! for r in recommend(&hw, &catalog, Role::Assistant, &Preferences::default()) {
//!     println!("{}: {}", r.id, r.why);
//! }
//! ```

pub mod acp;
pub mod catalog;
pub mod chatgpt;
pub mod claude_cli;
pub mod cloud;
pub mod config;
pub mod download;
pub mod fit;
pub mod hardware;
pub mod limits;
pub mod limits_probe;
pub mod prompt;
pub mod recommend;
pub mod secrets;
pub mod server;
pub mod speeds;
pub mod store;
pub mod telemetry;
pub mod tools_config;
pub mod units;
pub mod usage_report;

pub use acp::AcpStatus;
pub use catalog::{Architecture, Catalog, Coords, Entry, ExpertLayer, FileKind, ModelFile, Role, Scores, Tally};
pub use chatgpt::{ChatGptAccount, ChatGptStatus, SignInError, SignInOptions, SignInResult, SignOutOutcome};
pub use claude_cli::ClaudeCliStatus;
pub use cloud::{ApiKey, CheckError, CloudAuth, CloudModelInfo, CloudModelRef, CloudProvider};
pub use config::{Config, Paths, PermissionMode, SharedModelInfo, ThinkingEffort};
pub use download::{Download, DownloadError, DownloadEvent, DownloadHandle, DownloadOptions, Progress};
pub use fit::{Fit, FitOptions, KvCacheType, MemoryBasis, ModelFit};
pub use hardware::{Cpu, Gpu, GpuIndex, GpuMemory, GpuVendor, Hardware, Probe, Ram};
pub use limits::{
    ExternalLimitSnapshot, LimitAuthKind, LimitStatus, OPENCODE_CONSOLE_URL, RateLimitSnapshot, RateLimitStore,
    RateLimitWindow,
};
pub use limits_probe::{
    DEFAULT_PROBE_TIMEOUT, PROBE_CACHE_TTL_SECS, ProbeOptions, ProbeResult, ProbeState, ProviderProbeOutcome,
    find_codex_binary, find_opencode_binary, probe_antigravity_usage, probe_claude_usage, probe_codex_rate_limits,
    probe_opencode_go, refresh_limits,
};
pub use recommend::{Preferences, Recommendation, comfortable, recommend};
pub use server::{Client, Health, ModelStatus, Presets, ServedModel, Server, ServerError, ServerStatus, UnitState};
pub use speeds::{Measured, Speeds};
pub use store::{InstallState, Installed, Store};
pub use telemetry::{
    BatteryHealth, CpuTelemetry, DiskSpace, DriveHealth, DriveKind, GpuTelemetry, HealthStatus, MachineTelemetry,
    MemoryTelemetry, format_power_on_hours, format_ram_bytes, format_storage_bytes, format_uptime,
};
pub use tools_config::{
    ANTHROPIC_TOOL_SPECS, AnthropicToolsConfig, GENERIC_TOOL_SPECS, GenericToolsConfig, McpServerConfig,
    OPENAI_TOOL_SPECS, OpenAiToolsConfig, ToolSpec, ToolsConfig, parse_csv_list,
};
pub use units::{Bytes, BytesPerSecond, BytesPerToken, ContextTokens, ModelId, Port, TokensPerSecond};
pub use usage_report::{
    BucketModelSlice, CostBreakdown, ModelRates, ModelUsageRow, SessionUsageRow, UsageBucket, UsageRange, UsageReport,
    UsageTotals, estimate_cost_breakdown_usd, estimate_cost_usd, format_bucket_label, reference_rates,
};

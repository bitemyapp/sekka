//! `tasuke usage` and `tasuke limits`: terminal views of token/cost history
//! and cloud provider rate limits (passive headers, Claude Code events, and
//! cached official CLI probes for Antigravity & Codex), locally or on a fleet machine.

use std::path::PathBuf;

use tasuke_agent::{DataDir, UsageIndex};
use tasuke_daemon::Fleet;
use tasuke_models::{
    LimitStatus, Paths, ProbeOptions, ProbeState, ProviderProbeOutcome, RateLimitStore, UsageRange, refresh_limits,
};

use crate::table::Table;

const USAGE_HELP: &str = "\
usage: tasuke usage [--range 24h|7d|30d|90d|all] [--machine HOST] [--json] [--data-dir DIR]

  --range RANGE    timeframe to aggregate (default: 7d)
  --machine HOST   query a peer machine's daemon instead of this machine
  --json           output machine-readable JSON
  --data-dir DIR   override Tasuke's data directory
";

const LIMITS_HELP: &str = "\
usage: tasuke limits [--refresh] [--machine HOST] [--json] [--data-dir DIR]

  --refresh        probe official installed CLIs (Claude Code, Antigravity, Codex, OpenCode)
  --machine HOST   query a peer machine's daemon instead of this machine
  --json           output machine-readable JSON
  --data-dir DIR   override Tasuke's data directory
";

pub fn run_usage(args: &[String]) -> i32 {
    let mut range = UsageRange::Days7;
    let mut json = false;
    let mut data_dir: Option<PathBuf> = None;
    let mut machine: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{USAGE_HELP}");
                return 0;
            }
            "--json" => json = true,
            "--range" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("tasuke usage: --range takes a value (24h, 7d, 30d, 90d, all)");
                    return 2;
                };
                match UsageRange::parse(val) {
                    Some(r) => range = r,
                    None => {
                        eprintln!("tasuke usage: unknown range {val:?} (expected 24h, 7d, 30d, 90d, or all)");
                        return 2;
                    }
                }
                i += 1;
            }
            "--machine" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("tasuke usage: --machine takes a hostname");
                    return 2;
                };
                machine = Some(val.clone());
                i += 1;
            }
            "--data-dir" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("tasuke usage: --data-dir takes a path");
                    return 2;
                };
                data_dir = Some(PathBuf::from(val));
                i += 1;
            }
            other => {
                if let Some(r) = UsageRange::parse(other) {
                    range = r;
                } else {
                    eprintln!("tasuke usage: unknown argument {other:?}");
                    eprint!("{USAGE_HELP}");
                    return 2;
                }
            }
        }
        i += 1;
    }

    let report = if let Some(host) = &machine {
        let client = Fleet::from_paths(&Paths::from_env()).resolve(host);
        match client.get_usage(range) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("tasuke usage ({host}): {e}");
                return 1;
            }
        }
    } else {
        let dir = match data_dir {
            Some(p) => DataDir::new(p),
            None => DataDir::new(Paths::from_env().data_dir),
        };
        let now = tasuke_models::limits::now_unix();
        match UsageIndex::query(&dir, range, now) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("tasuke usage: {e}");
                return 1;
            }
        }
    };

    if json {
        match serde_json::to_string_pretty(&report) {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("tasuke usage: {e}");
                return 1;
            }
        }
        return 0;
    }

    let host_suffix = machine.as_deref().map(|h| format!(" on {h}")).unwrap_or_default();
    let t = &report.totals;
    if t.turns == 0 && report.unmetered_turns == 0 {
        println!("No recorded token usage in the last {}{host_suffix}.", range.label());
        return 0;
    }

    let hit = (t.cache_hit_ratio() * 100.0).round() as u64;
    let cost_part = if t.estimated_cost_usd > 0.0 {
        if t.cache_savings_usd > 0.005 {
            format!(
                " · ~{} API-equiv (saved ~{} via cache)",
                format_usd(t.estimated_cost_usd),
                format_usd(t.cache_savings_usd)
            )
        } else {
            format!(" · ~{} API-equiv", format_usd(t.estimated_cost_usd))
        }
    } else {
        " · $0 (local)".to_owned()
    };
    let peak_part = if t.max_prompt_tokens > 0 {
        format!(" · peak {} ctx", format_tokens(t.max_prompt_tokens))
    } else {
        String::new()
    };
    println!(
        "Usage ({}{host_suffix}) · {} turns · {} input ({hit}% cached) · {} output{peak_part}{cost_part}",
        range.label(),
        t.turns,
        format_tokens(t.prompt_tokens),
        format_tokens(t.completion_tokens),
    );
    println!();

    let total_all = t.total_tokens().max(1);
    let mut tbl = Table::default();
    tbl.row(["PROVIDER", "MODEL", "SHARE", "TURNS", "INPUT", "CACHED", "OUTPUT", "PEAK CTX", "EST. COST"]);
    for row in &report.by_model {
        let provider = if row.is_local() {
            if row.hosts.is_empty() {
                "Local".to_owned()
            } else {
                format!("Local ({})", row.hosts.join(","))
            }
        } else {
            row.provider.map_or("Local", |p| p.company()).to_owned()
        };
        if row.totals.turns == 0 && row.unmetered_turns > 0 {
            tbl.row([
                provider,
                row.display_name().to_owned(),
                "—".to_owned(),
                format!("{}*", row.unmetered_turns),
                "—".to_owned(),
                "—".to_owned(),
                "—".to_owned(),
                "—".to_owned(),
                "—".to_owned(),
            ]);
            continue;
        }
        let share = {
            let pct = (row.totals.total_tokens() as f64 / total_all as f64) * 100.0;
            if pct > 0.0 && pct < 1.0 {
                "<1%".to_owned()
            } else {
                format!("{}%", pct.round() as u64)
            }
        };
        let cached = if row.totals.prompt_tokens > 0 {
            format!("{} ({}%)", format_tokens(row.totals.cached_tokens), (row.totals.cache_hit_ratio() * 100.0).round() as u64)
        } else {
            "—".to_owned()
        };
        let peak = if row.totals.max_prompt_tokens > 0 {
            format_tokens(row.totals.max_prompt_tokens)
        } else {
            "—".to_owned()
        };
        let cost = if row.is_local() {
            "$0".to_owned()
        } else if row.pricing_known {
            format!("~{}", format_usd(row.totals.estimated_cost_usd))
        } else {
            "—".to_owned()
        };
        tbl.row([
            provider,
            row.display_name().to_owned(),
            share,
            row.totals.turns.to_string(),
            format_tokens(row.totals.prompt_tokens),
            cached,
            format_tokens(row.totals.completion_tokens),
            peak,
            cost,
        ]);
    }
    print!("{}", tbl.render(0));
    if report.unmetered_turns > 0 {
        println!("\n* {} completed turn(s) without reported token counts.", report.unmetered_turns);
    }

    if !report.top_sessions.is_empty() {
        println!("\nTop conversations:");
        let mut stbl = Table::default();
        stbl.row(["CONVERSATION", "MODEL", "TURNS", "TOKENS", "PEAK CTX", "EST. COST"]);
        for s in report.top_sessions.iter().take(8) {
            let model = if s.models.len() > 1 {
                format!("{} +{}", s.primary_display_model(), s.models.len() - 1)
            } else {
                s.primary_display_model().to_owned()
            };
            let peak = if s.totals.max_prompt_tokens > 0 {
                format_tokens(s.totals.max_prompt_tokens)
            } else {
                "—".to_owned()
            };
            let cost = if s.totals.estimated_cost_usd > 0.0 {
                format!("~{}", format_usd(s.totals.estimated_cost_usd))
            } else {
                "$0".to_owned()
            };
            stbl.row([
                s.title.clone(),
                model,
                s.totals.turns.to_string(),
                format_tokens(s.totals.total_tokens()),
                peak,
                cost,
            ]);
        }
        print!("{}", stbl.render(0));
    }
    0
}

pub fn run_limits(args: &[String]) -> i32 {
    let mut json = false;
    let mut refresh = false;
    let mut data_dir: Option<PathBuf> = None;
    let mut machine: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{LIMITS_HELP}");
                return 0;
            }
            "--json" => json = true,
            "--refresh" => refresh = true,
            "--machine" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("tasuke limits: --machine takes a hostname");
                    return 2;
                };
                machine = Some(val.clone());
                i += 1;
            }
            "--data-dir" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("tasuke limits: --data-dir takes a path");
                    return 2;
                };
                data_dir = Some(PathBuf::from(val));
                i += 1;
            }
            other => {
                eprintln!("tasuke limits: unknown argument {other:?}");
                eprint!("{LIMITS_HELP}");
                return 2;
            }
        }
        i += 1;
    }

    let (store, outcomes): (RateLimitStore, Vec<ProviderProbeOutcome>) = if let Some(host) = &machine {
        let client = Fleet::from_paths(&Paths::from_env()).resolve(host);
        match client.get_limits(refresh) {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("tasuke limits ({host}): {e}");
                return 1;
            }
        }
    } else {
        let path = match data_dir {
            Some(p) => p.join("limits.json"),
            None => Paths::from_env().limits_file(),
        };
        if refresh {
            let res = refresh_limits(&path, ProbeOptions { force: true, ..ProbeOptions::default() });
            (res.store, res.outcomes)
        } else {
            (RateLimitStore::load(&path), Vec::new())
        }
    };

    if json {
        let serialized = if outcomes.is_empty() {
            serde_json::to_string_pretty(&store)
        } else {
            serde_json::to_string_pretty(&serde_json::json!({
                "snapshots": store.snapshots,
                "external": store.external,
                "outcomes": outcomes,
            }))
        };
        match serialized {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("tasuke limits: {e}");
                return 1;
            }
        }
        return 0;
    }

    if store.snapshots.is_empty() && store.external.is_empty() {
        let host_suffix = machine.as_deref().map(|h| format!(" on {h}")).unwrap_or_default();
        println!("No provider rate limits recorded yet{host_suffix}.");
        println!(
            "Limits populate passively during cloud turns, or on demand with `tasuke limits --refresh` (Claude Code, Antigravity, Codex & OpenCode CLIs)."
        );
        print_probe_notes(&outcomes);
        return 0;
    }

    if let Some(host) = &machine {
        println!("Provider limits on {host}:");
        println!();
    }

    let now = tasuke_models::limits::now_unix();
    let mut tbl = Table::default();
    tbl.row(["PROVIDER", "ACCOUNT", "SOURCE", "WINDOW", "USED", "STATUS", "RESETS", "UPDATED"]);
    for snap in &store.snapshots {
        let acct = snap.account_label.as_deref().unwrap_or(snap.auth_kind.label());
        let src = snap.source.as_deref().unwrap_or(snap.auth_kind.label());
        let updated = format_age(snap.observed_at, now);
        for (idx, w) in snap.windows.iter().enumerate() {
            let pct = (w.effective_utilization(now) * 100.0).round() as u64;
            let used = match (w.remaining, w.limit) {
                (Some(rem), Some(lim)) if !w.is_expired(now) => {
                    format!("{pct}% ({}/{} left)", format_tokens(rem), format_tokens(lim))
                }
                _ => format!("{pct}%"),
            };
            let status = if w.is_expired(now) {
                "reset"
            } else if w.is_using_overage {
                "overage"
            } else {
                match w.status {
                    LimitStatus::Allowed => "ok",
                    LimitStatus::Warning => "warning",
                    LimitStatus::Rejected => "limit hit",
                }
            };
            let resets = w.resets_at.map(|r| format_countdown(r, now)).unwrap_or_else(|| "—".to_owned());
            tbl.row([
                snap.provider.company().to_owned(),
                acct.to_owned(),
                src.to_owned(),
                w.label.clone(),
                used,
                status.to_owned(),
                resets,
                updated.clone(),
            ]);
            if let Some(detail) = &w.detail {
                tbl.detail(detail.clone());
            }
            if idx + 1 == snap.windows.len()
                && let Some(note) = &snap.note
            {
                tbl.detail(note.clone());
            }
        }
    }
    for ext in &store.external {
        let acct = ext.account_label.as_deref().or(ext.plan.as_deref()).unwrap_or("Connected");
        let src = ext.source.as_deref().unwrap_or("External CLI");
        let updated = format_age(ext.observed_at, now);
        if ext.windows.is_empty() {
            let status = ext.plan.as_deref().unwrap_or("connected");
            tbl.row([
                ext.name.clone(),
                acct.to_owned(),
                src.to_owned(),
                "—".to_owned(),
                "—".to_owned(),
                status.to_owned(),
                "—".to_owned(),
                updated,
            ]);
            if !ext.models.is_empty() {
                let preview: Vec<&str> = ext.models.iter().take(8).map(String::as_str).collect();
                let extra = ext.models.len().saturating_sub(preview.len());
                let suffix = if extra > 0 { format!(" (+{extra} more)") } else { String::new() };
                tbl.detail(format!("Models ({}): {}{suffix}", ext.models.len(), preview.join(", ")));
            }
            if let Some(local) = &ext.local_summary {
                tbl.detail(local.clone());
            }
            if let Some(note) = &ext.note {
                tbl.detail(note.clone());
            }
        } else {
            for (idx, w) in ext.windows.iter().enumerate() {
                let pct = (w.effective_utilization(now) * 100.0).round() as u64;
                let resets = w.resets_at.map(|r| format_countdown(r, now)).unwrap_or_else(|| "—".to_owned());
                tbl.row([
                    ext.name.clone(),
                    acct.to_owned(),
                    src.to_owned(),
                    w.label.clone(),
                    format!("{pct}%"),
                    match w.effective_status(now) {
                        LimitStatus::Allowed => "ok",
                        LimitStatus::Warning => "warning",
                        LimitStatus::Rejected => "limit hit",
                    }
                    .to_owned(),
                    resets,
                    updated.clone(),
                ]);
                if idx + 1 == ext.windows.len()
                    && let Some(note) = &ext.note
                {
                    tbl.detail(note.clone());
                }
            }
        }
    }
    print!("{}", tbl.render(0));
    print_probe_notes(&outcomes);
    0
}

fn print_probe_notes(outcomes: &[ProviderProbeOutcome]) {
    let notes: Vec<String> = outcomes
        .iter()
        .filter_map(|o| match &o.state {
            ProbeState::Unavailable { reason } => Some(format!("{}: {reason}", o.source)),
            _ => None,
        })
        .collect();
    if !notes.is_empty() {
        eprintln!();
        for n in notes {
            eprintln!("note: {n}");
        }
    }
}

fn format_tokens(n: u64) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    if n < 99_950 {
        let tenths = (n + 50) / 100;
        let (whole, frac) = (tenths / 10, tenths % 10);
        return if frac == 0 { format!("{whole}k") } else { format!("{whole}.{frac}k") };
    }
    if n < 999_500 {
        return format!("{}k", (n + 500) / 1_000);
    }
    let tenths = (n + 50_000) / 100_000;
    let (whole, frac) = (tenths / 10, tenths % 10);
    if frac == 0 { format!("{whole}M") } else { format!("{whole}.{frac}M") }
}

fn format_usd(usd: f64) -> String {
    if usd < 0.01 && usd > 0.0 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}

fn format_countdown(resets_at: u64, now_secs: u64) -> String {
    if resets_at <= now_secs {
        return "reset".to_owned();
    }
    let rem = resets_at - now_secs;
    if rem < 60 {
        return format!("in {rem}s");
    }
    let mins = rem / 60;
    if mins < 60 {
        return format!("in {mins}m");
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    if hours < 24 {
        return if rem_mins == 0 { format!("in {hours}h") } else { format!("in {hours}h {rem_mins}m") };
    }
    let days = hours / 24;
    let rem_hours = hours % 24;
    if rem_hours == 0 { format!("in {days}d") } else { format!("in {days}d {rem_hours}h") }
}

fn format_age(observed_at: u64, now_secs: u64) -> String {
    if now_secs <= observed_at || now_secs - observed_at < 60 {
        return "just now".to_owned();
    }
    let mins = (now_secs - observed_at) / 60;
    if mins < 60 {
        return format!("{mins}m ago");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    format!("{}d ago", hours / 24)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tasuke_models::{CloudProvider, LimitAuthKind, RateLimitSnapshot, RateLimitWindow};

    #[test]
    fn cli_usage_and_limits_succeed_on_empty_and_populated_data_dir() {
        let root = std::env::temp_dir().join(format!("tasuke-cli-usage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let dir_arg = root.display().to_string();

        assert_eq!(run_usage(&["--data-dir".into(), dir_arg.clone(), "--range".into(), "7d".into()]), 0);
        assert_eq!(run_usage(&["--data-dir".into(), dir_arg.clone(), "--json".into()]), 0);
        assert_eq!(run_usage(&["--range".into(), "invalid".into()]), 2);

        assert_eq!(run_limits(&["--data-dir".into(), dir_arg.clone()]), 0);
        RateLimitStore::record(
            &root.join("limits.json"),
            RateLimitSnapshot {
                provider: CloudProvider::Anthropic,
                auth_kind: LimitAuthKind::ClaudeCli,
                account_key: "claude-cli".into(),
                account_label: Some("Claude Max".into()),
                source: Some("Claude Code".into()),
                plan: None,
                note: None,
                windows: vec![RateLimitWindow {
                    id: "five_hour".into(),
                    label: "5-hour".into(),
                    utilization: 0.42,
                    remaining: None,
                    limit: None,
                    resets_at: Some(tasuke_models::limits::now_unix() + 3600),
                    status: LimitStatus::Allowed,
                    is_using_overage: false,
                    detail: None,
                }],
                observed_at: tasuke_models::limits::now_unix(),
            },
        )
        .unwrap();
        assert_eq!(run_limits(&["--data-dir".into(), dir_arg.clone()]), 0);
        assert_eq!(run_limits(&["--data-dir".into(), dir_arg, "--json".into()]), 0);
        let _ = std::fs::remove_dir_all(&root);
    }
}

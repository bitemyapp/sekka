//! Read-only GitHub PR failing-CI log fetcher backed by the unmodified `gh` CLI.
//!
//! Shared between the native Git rail's "Fix failing CI" button (`aizome-tasuke`)
//! and Tasuke's read-only `pr_failed_logs` agent/MCP tool. Never reads or stores
//! GitHub tokens; relies strictly on the user's existing `gh` authentication.

use std::collections::HashSet;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_FAILED_RUNS: usize = 3;
pub const DEFAULT_UI_LOG_CHARS: usize = 6_000;
pub const DEFAULT_TOOL_LOG_CHARS: usize = 12_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedCheckLink {
    pub name: String,
    pub state: String,
    pub link: Option<String>,
    pub run_id: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedRunLog {
    pub run_id: u64,
    pub check_names: Vec<String>,
    pub tail: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedCiReport {
    pub pr_ref: Option<String>,
    pub failed_checks: Vec<FailedCheckLink>,
    pub run_logs: Vec<FailedRunLog>,
    pub notes: Vec<String>,
}

impl FailedCiReport {
    /// Render a concise, prompt-friendly report of failing checks and tail logs.
    pub fn format_for_prompt(&self) -> String {
        let mut out = String::new();
        if !self.failed_checks.is_empty() {
            out.push_str("Failing checks:\n");
            for c in &self.failed_checks {
                if let Some(link) = &c.link {
                    out.push_str(&format!("- {} ({}) — {}\n", c.name, c.state, link));
                } else {
                    out.push_str(&format!("- {} ({})\n", c.name, c.state));
                }
            }
        }
        for run in &self.run_logs {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!(
                "Failed log excerpt (run {}, {}):\n```text\n{}\n```\n",
                run.run_id,
                run.check_names.join(", "),
                run.tail.trim(),
            ));
        }
        for note in &self.notes {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("Note: {note}\n"));
        }
        out.trim().to_owned()
    }
}

/// Extract a GitHub Actions run ID from a check details URL such as
/// `https://github.com/owner/repo/actions/runs/123456789/job/987654321`.
pub fn extract_actions_run_id(url: &str) -> Option<u64> {
    let marker = "/actions/runs/";
    let idx = url.find(marker)?;
    let rest = &url[idx + marker.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u64>().ok()
}

/// Parse `gh pr checks --json name,state,bucket,link` into failing checks.
pub fn parse_failed_checks_json(raw: &[u8]) -> Result<Vec<FailedCheckLink>, String> {
    let val: Value = serde_json::from_slice(raw).map_err(|e| format!("parsing `gh pr checks` JSON: {e}"))?;
    let Some(items) = val.as_array() else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for item in items {
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("check")
            .trim()
            .to_owned();
        let bucket = item.get("bucket").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        let state = item.get("state").and_then(Value::as_str).unwrap_or("").to_ascii_uppercase();
        let is_fail = bucket == "fail"
            || bucket == "cancel"
            || matches!(
                state.as_str(),
                "FAILURE" | "FAIL" | "ERROR" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE"
            );
        if !is_fail {
            continue;
        }
        let link = item
            .get("link")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let run_id = link.as_deref().and_then(extract_actions_run_id);
        out.push(FailedCheckLink {
            name,
            state: if state.is_empty() { bucket } else { state },
            link,
            run_id,
        });
    }
    Ok(out)
}

/// Keep the tail of a log up to `max_chars` (at a clean line boundary where possible),
/// because CI failure traces are printed near the end of failing job output.
pub fn tail_log(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let total = trimmed.chars().count();
    let skip = total.saturating_sub(max_chars);
    let byte_start = trimmed.char_indices().nth(skip).map(|(b, _)| b).unwrap_or(0);
    let slice = &trimmed[byte_start..];
    // Advance to the next newline so we don't start mid-line.
    let clean = slice.find('\n').map(|nl| &slice[nl + 1..]).unwrap_or(slice);
    format!("… (truncated, showing tail)\n{}", clean.trim_start_matches('\n'))
}

/// Fetch failing checks and GitHub Actions `--log-failed` excerpts for a PR
/// (identified by number/URL in `pr_ref`, or the current branch in `cwd`).
pub fn fetch_failed_logs(cwd: &Path, pr_ref: Option<&str>, max_chars: usize) -> Result<FailedCiReport, String> {
    let gh_bin = std::env::var_os("TASUKE_GH_BIN")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("gh"));

    let mut cmd = Command::new(&gh_bin);
    cmd.current_dir(cwd).args(["pr", "checks"]);
    let clean_ref = pr_ref.map(str::trim).filter(|s| !s.is_empty());
    if let Some(r) = clean_ref {
        cmd.arg(r);
    }
    cmd.args(["--json", "name,state,bucket,link"])
        .stdin(Stdio::null());

    let out = cmd.output().map_err(|e| format!("running `gh pr checks`: {e}"))?;
    // `gh pr checks` may exit non-zero (e.g. 8) when checks are pending/failing even with valid JSON on stdout.
    let failed_checks = if !out.stdout.is_empty() {
        parse_failed_checks_json(&out.stdout)?
    } else if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if err.is_empty() {
            format!("`gh pr checks` failed with status {}", out.status)
        } else {
            format!("`gh pr checks` failed: {err}")
        });
    } else {
        Vec::new()
    };

    let mut report = FailedCiReport {
        pr_ref: clean_ref.map(str::to_owned),
        failed_checks,
        run_logs: Vec::new(),
        notes: Vec::new(),
    };

    if report.failed_checks.is_empty() {
        report.notes.push("No failing checks were reported for this PR.".into());
        return Ok(report);
    }

    // Group failing checks by unique GitHub Actions run ID.
    let mut seen_runs: HashSet<u64> = HashSet::new();
    let mut run_order: Vec<(u64, Vec<String>)> = Vec::new();
    for check in &report.failed_checks {
        if let Some(run_id) = check.run_id {
            if seen_runs.insert(run_id) {
                run_order.push((run_id, vec![check.name.clone()]));
            } else if let Some(entry) = run_order.iter_mut().find(|(id, _)| *id == run_id) {
                entry.1.push(check.name.clone());
            }
        }
    }

    if run_order.is_empty() {
        report
            .notes
            .push("Failing checks are external status checks (no GitHub Actions run ID found to fetch logs).".into());
        return Ok(report);
    }

    let capped_runs = run_order.len().min(MAX_FAILED_RUNS);
    let per_run_budget = (max_chars / capped_runs.max(1)).max(1_000);
    for (run_id, check_names) in run_order.into_iter().take(MAX_FAILED_RUNS) {
        let run_out = Command::new(&gh_bin)
            .current_dir(cwd)
            .args(["run", "view", &run_id.to_string(), "--log-failed"])
            .stdin(Stdio::null())
            .output();
        match run_out {
            Ok(o) if o.status.success() => {
                let text = String::from_utf8_lossy(&o.stdout);
                if text.trim().is_empty() {
                    report.notes.push(format!("Run {run_id} returned no failed-step log output."));
                } else {
                    report.run_logs.push(FailedRunLog {
                        run_id,
                        check_names,
                        tail: tail_log(&text, per_run_budget),
                    });
                }
            }
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr).trim().to_owned();
                report.notes.push(format!(
                    "Could not fetch log for run {run_id}: {}",
                    if err.is_empty() { format!("exit {}", o.status) } else { err }
                ));
            }
            Err(e) => {
                report.notes.push(format!("Could not run `gh run view {run_id}`: {e}"));
            }
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_actions_run_id_parses_job_and_run_urls() {
        assert_eq!(
            extract_actions_run_id("https://github.com/bitemyapp/sekka/actions/runs/20918471234/job/60123456789"),
            Some(20_918_471_234)
        );
        assert_eq!(
            extract_actions_run_id("https://github.com/bitemyapp/sekka/actions/runs/42"),
            Some(42)
        );
        assert_eq!(extract_actions_run_id("https://ci.example.com/builds/99"), None);
    }

    #[test]
    fn parse_failed_checks_filters_passing_and_extracts_run_ids() {
        let raw = br#"[
            {"name":"cargo-test","state":"SUCCESS","bucket":"pass","link":"https://github.com/o/r/actions/runs/100/job/1"},
            {"name":"iso-vm-smoke","state":"FAILURE","bucket":"fail","link":"https://github.com/o/r/actions/runs/200/job/2"},
            {"name":"external-lint","state":"ERROR","bucket":"fail","link":"https://lint.example.com/1"}
        ]"#;
        let failed = parse_failed_checks_json(raw).unwrap();
        assert_eq!(failed.len(), 2);
        assert_eq!(failed[0].name, "iso-vm-smoke");
        assert_eq!(failed[0].run_id, Some(200));
        assert_eq!(failed[1].name, "external-lint");
        assert_eq!(failed[1].run_id, None);
    }

    #[test]
    fn tail_log_keeps_recent_lines_under_budget() {
        let big = (1..=50).map(|i| format!("line-{i:02}: some compiler output")).collect::<Vec<_>>().join("\n");
        let t = tail_log(&big, 120);
        assert!(t.contains("line-50"), "{t}");
        assert!(!t.contains("line-01"), "{t}");
        assert!(t.starts_with("… (truncated"), "{t}");
    }
}

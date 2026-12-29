//! `tasuke import`: bring projects and conversations in from external apps and
//! CLIs (T3 Code, Claude Code, Codex, Antigravity), strictly read-only.

use std::path::PathBuf;

use tasuke_agent::DataDir;
use tasuke_agent::import::{self, ImportOptions, ImportSource, ThreadScope};

const USAGE: &str = "\
usage: tasuke import <source> [options]
       tasuke import sources [--json]

sources:
  t3code                      T3 Code (~/.t3/userdata/statev2.sqlite)
  claude                      Claude Code (~/.claude/projects)
  codex                       Codex (~/.codex)
  antigravity | agy           Antigravity / AGY (~/.gemini/antigravity*)

options:
  --list                      inspect projects and thread counts without importing
  --project SLUG|NAME|ID      import only the named project (repeatable; default: all)
  --projects-only             import projects only (skip conversation threads)
  --threads none|active|all   which conversations to import (default: active)
  --include-archived          alias for --threads all (settled/archived become Completed)
  --include-scratch           also import unassigned / 'No project' scratch threads
  --include-t3code            include Claude/Codex/AGY sessions launched by T3 Code
  --dry-run                   preview what would be imported without writing anything
  --path PATH                 override source file or directory path (alias: --db)
  --data-dir PATH             override Tasuke data directory
  --json                      machine-readable JSON output";

pub fn run(args: &[String]) -> i32 {
    let Some((first, rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        return 2;
    };
    match first.as_str() {
        "-h" | "--help" => {
            println!("{USAGE}");
            0
        }
        "sources" | "list" | "--list" => run_list_sources(rest),
        other => {
            let Some(source) = ImportSource::parse(other) else {
                eprintln!(
                    "tasuke import: unknown source {other:?} (supported: t3code, claude, codex, antigravity)\n{USAGE}"
                );
                return 2;
            };
            run_source(source, rest)
        }
    }
}

fn run_list_sources(args: &[String]) -> i32 {
    let json = args.iter().any(|a| a == "--json");
    let rows: Vec<_> = ImportSource::ALL
        .into_iter()
        .map(|s| {
            serde_json::json!({
                "source": s.cli_name(),
                "name": s.display_name(),
                "available": import::is_source_available(s),
                "path": import::default_source_path(s),
            })
        })
        .collect();
    if json {
        println!("{}", serde_json::to_string_pretty(&rows).unwrap_or_default());
    } else {
        println!("Import sources:");
        for s in ImportSource::ALL {
            let avail = if import::is_source_available(s) { "available" } else { "not found" };
            println!(
                "  {:12} {:12} [{}]  {}",
                s.cli_name(),
                s.display_name(),
                avail,
                import::default_source_path(s).display()
            );
        }
    }
    0
}

fn run_source(source: ImportSource, args: &[String]) -> i32 {
    let mut source_path: Option<PathBuf> = None;
    let mut data_dir = DataDir::user();
    let mut list_only = false;
    let mut json = false;
    let mut opts = ImportOptions::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            "--list" => {
                list_only = true;
                i += 1;
            }
            "--json" => {
                json = true;
                i += 1;
            }
            "--dry-run" => {
                opts.dry_run = true;
                i += 1;
            }
            "--projects-only" => {
                opts.threads = ThreadScope::None;
                i += 1;
            }
            "--include-archived" | "--include-settled" => {
                opts.threads = ThreadScope::All;
                i += 1;
            }
            "--include-scratch" => {
                opts.include_scratch_threads = true;
                i += 1;
            }
            "--include-t3code" => {
                opts.include_t3code_sessions = true;
                i += 1;
            }
            "--threads" => {
                let Some(raw) = args.get(i + 1) else {
                    eprintln!("tasuke import {}: --threads needs none, active, or all", source.cli_name());
                    return 2;
                };
                let Some(scope) = ThreadScope::parse(raw) else {
                    eprintln!(
                        "tasuke import {}: unknown --threads value {raw:?} (expected none, active, or all)",
                        source.cli_name()
                    );
                    return 2;
                };
                opts.threads = scope;
                i += 2;
            }
            "--project" => {
                let Some(p) = args.get(i + 1) else {
                    eprintln!("tasuke import {}: --project needs a slug, name, or id", source.cli_name());
                    return 2;
                };
                opts.project_ids.push(p.clone());
                i += 2;
            }
            "--path" | "--db" => {
                let Some(p) = args.get(i + 1) else {
                    eprintln!("tasuke import {}: {} needs a path", source.cli_name(), args[i]);
                    return 2;
                };
                source_path = Some(PathBuf::from(p));
                i += 2;
            }
            "--data-dir" => {
                let Some(p) = args.get(i + 1) else {
                    eprintln!("tasuke import {}: --data-dir needs a path", source.cli_name());
                    return 2;
                };
                data_dir = DataDir::new(PathBuf::from(p));
                i += 2;
            }
            other => {
                eprintln!("tasuke import {}: unknown option {other:?}\n{USAGE}", source.cli_name());
                return 2;
            }
        }
    }

    if list_only {
        match import::inspect_source(source, source_path.as_deref(), &data_dir, opts.include_t3code_sessions) {
            Ok(preview) => {
                if json {
                    println!("{}", serde_json::to_string_pretty(&preview).unwrap_or_default());
                } else {
                    println!("{} source: {}", source.display_name(), preview.source_path.display());
                    if preview.projects.is_empty() {
                        println!("No projects found.");
                    } else {
                        println!("Projects ({}):", preview.projects.len());
                        for p in &preview.projects {
                            let status = if p.already_in_tasuke { " [in Tasuke]" } else { "" };
                            let path = p
                                .paths
                                .first()
                                .map(|d| d.display().to_string())
                                .unwrap_or_else(|| "(no folder)".into());
                            println!(
                                "  @{} ({}){status} — {path}  ({} active, {} settled, {} already imported)",
                                p.slug, p.name, p.active_threads, p.settled_threads, p.already_imported_threads
                            );
                        }
                    }
                    if preview.scratch_active_threads > 0 || preview.scratch_settled_threads > 0 {
                        println!(
                            "Unassigned / scratch: {} active, {} settled, {} already imported",
                            preview.scratch_active_threads,
                            preview.scratch_settled_threads,
                            preview.scratch_already_imported
                        );
                    }
                    if preview.skipped_t3code_overlap > 0 {
                        println!(
                            "Skipped {} session(s) launched by T3 Code (pass --include-t3code to include).",
                            preview.skipped_t3code_overlap
                        );
                    }
                    if preview.skipped_native_tasuke > 0 {
                        println!(
                            "Skipped {} session(s) already owned natively by Tasuke.",
                            preview.skipped_native_tasuke
                        );
                    }
                }
                0
            }
            Err(e) => {
                eprintln!("tasuke import {}: {e}", source.cli_name());
                1
            }
        }
    } else {
        match import::import_source(source, source_path.as_deref(), &data_dir, &opts) {
            Ok(report) => {
                if json {
                    println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
                } else {
                    let prefix = if report.dry_run { "Dry run: would import" } else { "Imported" };
                    println!(
                        "{prefix} from {} ({}): {} projects created, {} updated, {} already present; {} conversations imported ({} already present, {} empty skipped).",
                        source.display_name(),
                        opts.threads.label(),
                        report.projects_created,
                        report.projects_updated,
                        report.projects_existing,
                        report.sessions_imported,
                        report.sessions_skipped_existing,
                        report.sessions_skipped_empty,
                    );
                }
                0
            }
            Err(e) => {
                eprintln!("tasuke import {}: {e}", source.cli_name());
                1
            }
        }
    }
}

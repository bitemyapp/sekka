//! `tasuke import`: bring projects and conversations in from external apps
//! (currently T3 Code's `~/.t3/userdata/statev2.sqlite`, read-only).

use std::path::PathBuf;

use tasuke_agent::DataDir;
use tasuke_agent::t3code_import::{self, ImportOptions, ThreadScope};

const USAGE: &str = "\
usage: tasuke import t3code [options]

  --list                      inspect T3 Code projects and thread counts without importing
  --project SLUG|NAME|ID      import only the named project (repeatable; default: all)
  --projects-only             import projects only (skip conversation threads)
  --threads none|active|all   which conversations to import (default: active)
  --include-archived          alias for --threads all (settled/archived become Completed)
  --include-scratch           also import T3 Code's 'No project' scratch threads
  --dry-run                   preview what would be imported without writing anything
  --db PATH                   override T3 Code database path (default: ~/.t3/userdata/statev2.sqlite)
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
        "t3code" | "t3-code" | "t3" => run_t3code(rest),
        other => {
            eprintln!("tasuke import: unknown source {other:?} (supported: t3code)\n{USAGE}");
            2
        }
    }
}

fn run_t3code(args: &[String]) -> i32 {
    let mut db_path = t3code_import::default_db_path();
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
            "--threads" => {
                let Some(raw) = args.get(i + 1) else {
                    eprintln!("tasuke import t3code: --threads needs none, active, or all");
                    return 2;
                };
                let Some(scope) = ThreadScope::parse(raw) else {
                    eprintln!("tasuke import t3code: unknown --threads value {raw:?} (expected none, active, or all)");
                    return 2;
                };
                opts.threads = scope;
                i += 2;
            }
            "--project" => {
                let Some(p) = args.get(i + 1) else {
                    eprintln!("tasuke import t3code: --project needs a slug, name, or id");
                    return 2;
                };
                opts.project_ids.push(p.clone());
                i += 2;
            }
            "--db" => {
                let Some(p) = args.get(i + 1) else {
                    eprintln!("tasuke import t3code: --db needs a path");
                    return 2;
                };
                db_path = PathBuf::from(p);
                i += 2;
            }
            "--data-dir" => {
                let Some(p) = args.get(i + 1) else {
                    eprintln!("tasuke import t3code: --data-dir needs a path");
                    return 2;
                };
                data_dir = DataDir::new(PathBuf::from(p));
                i += 2;
            }
            other => {
                eprintln!("tasuke import t3code: unknown option {other:?}\n{USAGE}");
                return 2;
            }
        }
    }

    if list_only {
        match t3code_import::inspect(&db_path, &data_dir) {
            Ok(preview) => {
                if json {
                    println!("{}", serde_json::to_string_pretty(&preview).unwrap_or_default());
                } else {
                    println!("T3 Code database: {}", preview.db_path.display());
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
                            "Scratch ('No project'): {} active, {} settled, {} already imported",
                            preview.scratch_active_threads,
                            preview.scratch_settled_threads,
                            preview.scratch_already_imported
                        );
                    }
                }
                0
            }
            Err(e) => {
                eprintln!("tasuke import t3code: {e}");
                1
            }
        }
    } else {
        match t3code_import::import(&db_path, &data_dir, &opts) {
            Ok(report) => {
                if json {
                    println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
                } else {
                    let prefix = if report.dry_run { "Dry run: would import" } else { "Imported" };
                    println!(
                        "{prefix} from T3 Code ({}): {} projects created, {} updated, {} already present; {} conversations imported ({} already present, {} empty skipped).",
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
                eprintln!("tasuke import t3code: {e}");
                1
            }
        }
    }
}

//! `tasuke project`: manage Antigravity-style Projects (named sets of code
//! directories/repositories) and attach/detach sessions to projects.

use std::path::PathBuf;
use std::time::Duration;

use tasuke_agent::projects::{expand_project_path, inspect_git_branch};
use tasuke_agent::{DataDir, Memory, Session, SessionId};
use tasuke_daemon::DaemonClient;

const USAGE: &str = "\
usage: tasuke project SUBCOMMAND [options]

  [list] [--json]                         list all projects and attached repository paths
  add NAME [PATH...] [--id SLUG] [--path PATH]... [--description TEXT]
                                          create or update a project
  add-path ID PATH                        add a repository/directory path to a project
  remove-path ID PATH                     remove a path from a project
  remove ID                               delete a project (orphaned notes promote to global)
  attach SESSION_ID PROJECT_ID            attach a conversation session to a project
  detach SESSION_ID                       detach a conversation session from its project";

pub fn run(args: &[String]) -> i32 {
    let mut data_dir = DataDir::user();
    let mut cleaned: Vec<String> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--data-dir" {
            let Some(p) = it.next() else {
                eprintln!("tasuke project: --data-dir needs a path");
                return 2;
            };
            data_dir = DataDir::new(PathBuf::from(p));
        } else {
            cleaned.push(a.clone());
        }
    }

    let (sub, rest): (&str, &[String]) = match cleaned.split_first() {
        None => ("list", &[]),
        Some((s, _)) if s == "--json" => ("list", &cleaned),
        Some((s, r)) => (s.as_str(), r),
    };

    let res = match sub {
        "-h" | "--help" => {
            println!("{USAGE}");
            Ok(())
        }
        "list" | "ls" => cmd_list(&data_dir, rest),
        "add" | "create" | "set" => cmd_add(&data_dir, rest),
        "add-path" => cmd_add_path(&data_dir, rest),
        "remove-path" | "rm-path" => cmd_remove_path(&data_dir, rest),
        "remove" | "rm" | "delete" => cmd_remove(&data_dir, rest),
        "attach" => cmd_attach(&data_dir, rest, true),
        "detach" => cmd_attach(&data_dir, rest, false),
        other => Err(format!("unknown subcommand {other:?}\n{USAGE}")),
    };
    match res {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("tasuke project: {e}");
            1
        }
    }
}

fn cmd_list(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let mut json = false;
    for a in args {
        match a.as_str() {
            "--json" => json = true,
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    let mem = Memory::load(dir).map_err(|e| e.to_string())?;
    let projects = mem.projects();
    if json {
        println!("{}", serde_json::to_string_pretty(projects).unwrap_or_default());
        return Ok(());
    }
    if projects.is_empty() {
        println!("No projects configured yet. Add one with `tasuke project add <name> <path>`.");
        return Ok(());
    }
    println!("Projects ({}):", projects.len());
    for p in projects {
        let desc = if p.description.is_empty() { String::new() } else { format!(" — {}", p.description) };
        println!("  @{} ({}){desc}", p.id, p.name);
        if p.paths.is_empty() {
            println!("    (no workspace paths)");
        } else {
            for path in &p.paths {
                let branch = inspect_git_branch(path).map(|b| format!(" [git: {b}]")).unwrap_or_default();
                let missing = if path.exists() { "" } else { " (missing)" };
                println!("    - {}{branch}{missing}", path.display());
            }
        }
    }
    Ok(())
}

fn cmd_add(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let mut id = String::new();
    let mut name = String::new();
    let mut description = String::new();
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut positional: Vec<String> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--id" => id = it.next().ok_or("--id needs a slug")?.clone(),
            "--name" | "-n" => name = it.next().ok_or("--name needs a value")?.clone(),
            "--path" | "-p" => paths.push(expand_project_path(it.next().ok_or("--path needs a directory")?)),
            "--description" | "-d" => description = it.next().ok_or("--description needs text")?.clone(),
            other if other.starts_with('-') => return Err(format!("unknown option {other:?}")),
            val => positional.push(val.to_owned()),
        }
    }
    if !positional.is_empty() {
        if name.is_empty() && id.is_empty() {
            name = positional.remove(0);
        } else if name.is_empty() {
            name = positional.remove(0);
        }
        for p in positional {
            paths.push(expand_project_path(&p));
        }
    }
    if id.is_empty() && name.is_empty() {
        return Err("add needs a project name or --id".into());
    }
    let mut mem = Memory::load(dir).map_err(|e| e.to_string())?;
    let proj = mem.upsert_project(&id, &name, &paths, &description).map_err(|e| e.to_string())?;
    println!("Saved project @{} ({}) with {} path(s).", proj.id, proj.name, proj.paths.len());
    Ok(())
}

fn cmd_add_path(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let [id, path] = args else {
        return Err("add-path needs: ID PATH".into());
    };
    let mut mem = Memory::load(dir).map_err(|e| e.to_string())?;
    let proj = mem.add_project_path(id, expand_project_path(path)).map_err(|e| e.to_string())?;
    println!("Project @{} now has {} path(s).", proj.id, proj.paths.len());
    Ok(())
}

fn cmd_remove_path(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let [id, path] = args else {
        return Err("remove-path needs: ID PATH".into());
    };
    let mut mem = Memory::load(dir).map_err(|e| e.to_string())?;
    let proj = mem.remove_project_path(id, &expand_project_path(path)).map_err(|e| e.to_string())?;
    println!("Project @{} now has {} path(s).", proj.id, proj.paths.len());
    Ok(())
}

fn cmd_remove(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let id = args.first().ok_or("remove needs a project id")?;
    let mut mem = Memory::load(dir).map_err(|e| e.to_string())?;
    if mem.remove_project(id).map_err(|e| e.to_string())? {
        println!("Removed project @{id}.");
        Ok(())
    } else {
        Err(format!("no project {id:?}"))
    }
}

fn cmd_attach(dir: &DataDir, args: &[String], attach: bool) -> Result<(), String> {
    let sid_raw = args.first().ok_or("needs a session ID")?;
    let sid = SessionId::parse(sid_raw).ok_or_else(|| format!("invalid session ID {sid_raw:?}"))?;
    let project_id = if attach {
        let raw = args.get(1).ok_or("attach needs: SESSION_ID PROJECT_ID")?;
        let mem = Memory::load(dir).map_err(|e| e.to_string())?;
        let proj = mem.project(raw).ok_or_else(|| format!("unknown project {raw:?}; run `tasuke project list`"))?;
        Some(proj.id.clone())
    } else {
        None
    };

    let mut session = Session::load(dir, &sid).map_err(|e| format!("loading session {sid}: {e}"))?;
    session.set_project(project_id.as_deref()).map_err(|e| format!("updating session: {e}"))?;
    // Notify live daemon if running on the default user data dir.
    if *dir == DataDir::user() {
        let _ = DaemonClient::default_user()
            .with_timeout(Duration::from_millis(600))
            .set_session_project(sid.clone(), project_id.clone());
    }
    match project_id {
        Some(pid) => println!("Attached session {sid} to project @{pid}."),
        None => println!("Detached session {sid} from its project."),
    }
    Ok(())
}

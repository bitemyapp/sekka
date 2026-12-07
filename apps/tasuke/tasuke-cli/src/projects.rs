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
  add NAME [PATH...] [--id SLUG] [--path PATH]... [--description TEXT] [--update]
                                          create a new project (fails if slug exists unless --update)
  set ID [--name NAME] [--description TEXT] [--path PATH]...
                                          update an existing project (omitted fields stay unchanged)
  add-path ID PATH                        add a repository/directory path to a project
  remove-path ID PATH                     remove a path from a project
  remove ID                               delete a project (orphaned notes promote to global)
  attach SESSION_ID PROJECT_ID            attach a conversation session to a project
  detach SESSION_ID                       detach a conversation session from its project";

enum CmdErr {
    Usage(String),
    Failed(String),
}

fn usage_err(msg: impl Into<String>) -> CmdErr {
    CmdErr::Usage(msg.into())
}

fn fail_err(msg: impl ToString) -> CmdErr {
    CmdErr::Failed(msg.to_string())
}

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
        "add" | "create" => cmd_add(&data_dir, rest),
        "set" | "update" => cmd_set(&data_dir, rest),
        "add-path" => cmd_add_path(&data_dir, rest),
        "remove-path" | "rm-path" => cmd_remove_path(&data_dir, rest),
        "remove" | "rm" | "delete" => cmd_remove(&data_dir, rest),
        "attach" => cmd_attach(&data_dir, rest, true),
        "detach" => cmd_attach(&data_dir, rest, false),
        other => Err(usage_err(format!("unknown subcommand {other:?}\n{USAGE}"))),
    };
    match res {
        Ok(()) => 0,
        Err(CmdErr::Usage(e)) => {
            eprintln!("tasuke project: {e}");
            2
        }
        Err(CmdErr::Failed(e)) => {
            eprintln!("tasuke project: {e}");
            1
        }
    }
}

fn cmd_list(dir: &DataDir, args: &[String]) -> Result<(), CmdErr> {
    let mut json = false;
    for a in args {
        match a.as_str() {
            "--json" => json = true,
            other => return Err(usage_err(format!("unknown option {other:?}"))),
        }
    }
    let mem = Memory::load(dir).map_err(fail_err)?;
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

fn cmd_add(dir: &DataDir, args: &[String]) -> Result<(), CmdErr> {
    let mut id = String::new();
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut paths_explicit = false;
    let mut allow_update = false;
    let mut positional: Vec<String> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--id" => id = it.next().ok_or_else(|| usage_err("--id needs a slug"))?.clone(),
            "--name" | "-n" => name = Some(it.next().ok_or_else(|| usage_err("--name needs a value"))?.clone()),
            "--path" | "-p" => {
                paths_explicit = true;
                paths.push(expand_project_path(it.next().ok_or_else(|| usage_err("--path needs a directory"))?));
            }
            "--description" | "-d" => {
                description = Some(it.next().ok_or_else(|| usage_err("--description needs text"))?.clone());
            }
            "--update" => allow_update = true,
            other if other.starts_with('-') => return Err(usage_err(format!("unknown option {other:?}"))),
            val => positional.push(val.to_owned()),
        }
    }
    if !positional.is_empty() {
        if name.is_none() {
            name = Some(positional.remove(0));
        }
        for p in positional {
            paths_explicit = true;
            paths.push(expand_project_path(&p));
        }
    }
    let name_str = name.as_deref().unwrap_or("");
    if id.is_empty() && name_str.is_empty() {
        return Err(usage_err("add needs a project name or --id"));
    }
    let mut mem = Memory::load(dir).map_err(fail_err)?;
    let slug = tasuke_agent::projects::normalize_project_id(if id.trim().is_empty() { name_str } else { &id });
    let proj = if allow_update && mem.project(&slug).is_some() {
        mem.update_project(
            &slug,
            name.as_deref().filter(|s| !s.trim().is_empty()),
            paths_explicit.then_some(paths.as_slice()),
            description.as_deref(),
        )
        .map_err(fail_err)?
    } else {
        mem.create_project(&id, name_str, &paths, description.as_deref().unwrap_or(""))
            .map_err(fail_err)?
    };
    println!("Saved project @{} ({}) with {} path(s).", proj.id, proj.name, proj.paths.len());
    Ok(())
}

fn cmd_set(dir: &DataDir, args: &[String]) -> Result<(), CmdErr> {
    let Some((id, rest)) = args.split_first() else {
        return Err(usage_err("set needs: ID [--name NAME] [--description TEXT] [--path PATH]..."));
    };
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut paths_explicit = false;
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--name" | "-n" => name = Some(it.next().ok_or_else(|| usage_err("--name needs a value"))?.clone()),
            "--description" | "-d" => {
                description = Some(it.next().ok_or_else(|| usage_err("--description needs text"))?.clone());
            }
            "--path" | "-p" => {
                paths_explicit = true;
                paths.push(expand_project_path(it.next().ok_or_else(|| usage_err("--path needs a directory"))?));
            }
            other => return Err(usage_err(format!("unknown option {other:?}"))),
        }
    }
    if name.is_none() && description.is_none() && !paths_explicit {
        return Err(usage_err("set needs at least one of --name, --description, or --path"));
    }
    let mut mem = Memory::load(dir).map_err(fail_err)?;
    let proj = mem
        .update_project(id, name.as_deref(), paths_explicit.then_some(paths.as_slice()), description.as_deref())
        .map_err(fail_err)?;
    println!("Updated project @{} ({}) with {} path(s).", proj.id, proj.name, proj.paths.len());
    Ok(())
}

fn cmd_add_path(dir: &DataDir, args: &[String]) -> Result<(), CmdErr> {
    let [id, path] = args else {
        return Err(usage_err("add-path needs: ID PATH"));
    };
    let mut mem = Memory::load(dir).map_err(fail_err)?;
    let proj = mem.add_project_path(id, expand_project_path(path)).map_err(fail_err)?;
    println!("Project @{} now has {} path(s).", proj.id, proj.paths.len());
    Ok(())
}

fn cmd_remove_path(dir: &DataDir, args: &[String]) -> Result<(), CmdErr> {
    let [id, path] = args else {
        return Err(usage_err("remove-path needs: ID PATH"));
    };
    let mut mem = Memory::load(dir).map_err(fail_err)?;
    let proj = mem.remove_project_path(id, &expand_project_path(path)).map_err(fail_err)?;
    println!("Project @{} now has {} path(s).", proj.id, proj.paths.len());
    Ok(())
}

fn cmd_remove(dir: &DataDir, args: &[String]) -> Result<(), CmdErr> {
    let id = args.first().ok_or_else(|| usage_err("remove needs a project id"))?;
    let mut mem = Memory::load(dir).map_err(fail_err)?;
    if mem.remove_project(id).map_err(fail_err)? {
        // Detach any persisted sessions referencing this project.
        if let Ok(sessions) = Session::list(dir) {
            for mut s in sessions {
                if s.project() == Some(id.as_str()) {
                    let _ = s.set_project(None);
                }
            }
        }
        println!("Removed project @{id}.");
        Ok(())
    } else {
        Err(fail_err(format!("no project {id:?}")))
    }
}

fn cmd_attach(dir: &DataDir, args: &[String], attach: bool) -> Result<(), CmdErr> {
    let sid_raw = args.first().ok_or_else(|| usage_err("needs a session ID"))?;
    let sid = SessionId::parse(sid_raw).ok_or_else(|| usage_err(format!("invalid session ID {sid_raw:?}")))?;
    let project_id = if attach {
        let raw = args.get(1).ok_or_else(|| usage_err("attach needs: SESSION_ID PROJECT_ID"))?;
        let mem = Memory::load(dir).map_err(fail_err)?;
        let proj =
            mem.project(raw).ok_or_else(|| fail_err(format!("unknown project {raw:?}; run `tasuke project list`")))?;
        Some(proj.id.clone())
    } else {
        None
    };

    let mut session = Session::load(dir, &sid).map_err(|e| fail_err(format!("loading session {sid}: {e}")))?;
    session.set_project(project_id.as_deref()).map_err(|e| fail_err(format!("updating session: {e}")))?;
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

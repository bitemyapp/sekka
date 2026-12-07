//! `tasuke memory`: inspect, search, add, forget, and manage persistent SQLite
//! notes and scoped working state.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use tasuke_agent::{DataDir, Memory, MemoryScope, NoteId, SnapshotTier, SqlClass};

const USAGE: &str = "\
usage: tasuke memory SUBCOMMAND [options]

  [list] [--json]                         list notes, working state, custom tables, and backup count
  search QUERY [--category CAT] [--scope all|global|project|session|relevant]
               [--project SLUG] [--session ID] [--limit N] [--json]
                                          full-text search notes across global/project/session scopes
  add TEXT [--category CAT] [--tag TAG] [--pin] [--project SLUG]...
           [--session ID]... [--global|--scoped]
                                          store a new note (global or project/session-scoped)
  tag ID [--add-project SLUG]... [--remove-project SLUG]...
         [--add-session ID]... [--remove-session ID]... [--global|--scoped]
                                          update project/session links or global scope on a note
  forget ID                               remove a note by id (archived in note history)
  state [SCOPE [KEY [VALUE]]] [--clear]  inspect, set or clear scoped working state
  tables [--json]                         list agent-created SQLite tables and views
  sql QUERY [--write] [--yes] [--json]    run sandboxed SQLite query (or write with --write)
  snapshots [--tier TIER] [--json]        list memory backup snapshots across all GFS tiers
  snapshot [LABEL]                        create a manual backup snapshot now
  restore FILENAME                        restore a snapshot (saves a pre-restore safety backup first)
  history [--notes|--state|--audit] [--limit N] [--json]
                                          inspect archived notes, state changes, and SQL audit log";

pub fn run(args: &[String]) -> i32 {
    let mut data_dir = DataDir::user();
    let mut cleaned: Vec<String> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--data-dir" {
            let Some(p) = it.next() else {
                eprintln!("tasuke memory: --data-dir needs a path");
                return 2;
            };
            data_dir = DataDir::new(PathBuf::from(p));
        } else {
            cleaned.push(a.clone());
        }
    }

    let (sub, rest): (&str, &[String]) = match cleaned.split_first() {
        None => ("list", &[]),
        Some((s, _)) if matches!(s.as_str(), "--json") => ("list", &cleaned),
        Some((s, r)) => (s.as_str(), r),
    };

    let res = match sub {
        "-h" | "--help" => {
            println!("{USAGE}");
            Ok(())
        }
        "list" => cmd_list(&data_dir, rest),
        "search" => cmd_search(&data_dir, rest),
        "add" => cmd_add(&data_dir, rest),
        "tag" => cmd_tag(&data_dir, rest),
        "forget" | "rm" | "remove" => cmd_forget(&data_dir, rest),
        "state" => cmd_state(&data_dir, rest),
        "tables" => cmd_tables(&data_dir, rest),
        "sql" => cmd_sql(&data_dir, rest),
        "snapshots" | "backups" => cmd_snapshots(&data_dir, rest),
        "snapshot" | "backup" => cmd_snapshot(&data_dir, rest),
        "restore" => cmd_restore(&data_dir, rest),
        "history" | "audit" => cmd_history(&data_dir, rest),
        other => {
            eprintln!("tasuke memory: unknown subcommand {other:?}\n{USAGE}");
            return 2;
        }
    };
    match res {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("tasuke memory: {e}");
            if e.starts_with("unknown option") || e.contains(" needs") || e.starts_with("usage:") {
                2
            } else {
                1
            }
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
    let tables = mem.custom_tables();
    let snaps = mem.list_snapshots();
    if json {
        let out = serde_json::json!({
            "path": mem.path(),
            "notes": mem.list(),
            "state": mem.states(),
            "tables": tables,
            "snapshots": snaps,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return Ok(());
    }
    if !mem.states().is_empty() {
        println!("Working state:");
        for s in mem.states() {
            println!("  {}:{} = {}", s.scope, s.key, s.value);
        }
        if !mem.list().is_empty() || !tables.is_empty() {
            println!();
        }
    }
    if mem.list().is_empty() && mem.states().is_empty() && tables.is_empty() {
        println!("Memory is empty ({}).", mem.path().display());
        if !snaps.is_empty() {
            println!("Snapshots: {} in {}", snaps.len(), mem.backup_dir().display());
        }
        return Ok(());
    }
    if !mem.list().is_empty() {
        println!("Notes ({}):", mem.list().len());
        for n in mem.list() {
            print_note(n);
        }
    }
    if !tables.is_empty() {
        if !mem.list().is_empty() {
            println!();
        }
        println!("Structured tables ({}):", tables.len());
        for t in &tables {
            println!("  {} [{}] ({} rows): {}", t.name, t.kind, t.row_count, t.columns.join(", "));
        }
    }
    if !snaps.is_empty() {
        println!("\nSnapshots: {} stored in {} (run `tasuke memory snapshots` to inspect)", snaps.len(), mem.backup_dir().display());
    }
    Ok(())
}

fn cmd_search(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let mut query_parts = Vec::new();
    let mut category: Option<String> = None;
    let mut scope = MemoryScope::All;
    let mut project: Option<String> = None;
    let mut session: Option<String> = None;
    let mut limit = 10usize;
    let mut json = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--category" | "-c" => category = Some(it.next().ok_or("--category needs a value")?.clone()),
            "--scope" => {
                let raw = it.next().ok_or("--scope needs all|global|project|session|relevant")?;
                scope = MemoryScope::parse(raw).ok_or_else(|| format!("unknown scope {raw:?}"))?;
            }
            "--project" | "-p" => project = Some(it.next().ok_or("--project needs a slug")?.clone()),
            "--session" | "-s" => session = Some(it.next().ok_or("--session needs a session id")?.clone()),
            "--limit" | "-n" => {
                limit = it.next().ok_or("--limit needs a number")?.parse().map_err(|_| "invalid limit")?
            }
            "--json" => json = true,
            other if other.starts_with('-') => return Err(format!("unknown option {other:?}")),
            word => query_parts.push(word),
        }
    }
    let query = if query_parts.is_empty() && (scope != MemoryScope::All || project.is_some() || session.is_some()) {
        "*".to_owned()
    } else {
        query_parts.join(" ")
    };
    if query.trim().is_empty() {
        return Err("search needs a query (or --scope / --project / --session)".into());
    }
    let mut mem = Memory::load(dir).map_err(|e| e.to_string())?;
    let hits = mem
        .search_with(&query, category.as_deref(), scope, project.as_deref(), session.as_deref(), limit)
        .map_err(|e| e.to_string())?;
    if json {
        println!("{}", serde_json::to_string_pretty(&hits).unwrap_or_default());
        return Ok(());
    }
    if hits.is_empty() {
        println!("No matching notes for \"{query}\".");
    } else {
        for n in &hits {
            print_note(n);
        }
    }
    Ok(())
}

fn cmd_add(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let mut text_parts = Vec::new();
    let mut category = String::from("general");
    let mut tags = Vec::new();
    let mut projects = Vec::new();
    let mut sessions = Vec::new();
    let mut global: Option<bool> = None;
    let mut pinned = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--category" | "-c" => category = it.next().ok_or("--category needs a value")?.clone(),
            "--tag" | "-t" => tags.push(it.next().ok_or("--tag needs a value")?.clone()),
            "--project" | "-p" => projects.push(it.next().ok_or("--project needs a slug")?.clone()),
            "--session" | "-s" => sessions.push(it.next().ok_or("--session needs a session id")?.clone()),
            "--global" => global = Some(true),
            "--scoped" => global = Some(false),
            "--pin" => pinned = true,
            other if other.starts_with('-') => return Err(format!("unknown option {other:?}")),
            word => text_parts.push(word),
        }
    }
    let text = text_parts.join(" ");
    let mut mem = Memory::load(dir).map_err(|e| e.to_string())?;
    let id = mem
        .add_scoped(&text, &category, &tags, pinned, global, &projects, &sessions)
        .map_err(|e| e.to_string())?;
    println!("Remembered as {id}.");
    Ok(())
}

fn cmd_tag(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let mut id: Option<String> = None;
    let mut add_projects = Vec::new();
    let mut remove_projects = Vec::new();
    let mut add_sessions = Vec::new();
    let mut remove_sessions = Vec::new();
    let mut global: Option<bool> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--add-project" => add_projects.push(it.next().ok_or("--add-project needs a slug")?.clone()),
            "--remove-project" => remove_projects.push(it.next().ok_or("--remove-project needs a slug")?.clone()),
            "--add-session" => add_sessions.push(it.next().ok_or("--add-session needs a session id")?.clone()),
            "--remove-session" => remove_sessions.push(it.next().ok_or("--remove-session needs a session id")?.clone()),
            "--global" => global = Some(true),
            "--scoped" => global = Some(false),
            other if other.starts_with('-') => return Err(format!("unknown option {other:?}")),
            val if id.is_none() => id = Some(val.to_owned()),
            other => return Err(format!("unexpected argument {other:?}")),
        }
    }
    let id = id.ok_or("tag needs a note id (e.g. m3)")?;
    let mut mem = Memory::load(dir).map_err(|e| e.to_string())?;
    let note = mem
        .tag_note(
            &NoteId::new(id.trim()),
            &add_projects,
            &remove_projects,
            &add_sessions,
            &remove_sessions,
            global,
        )
        .map_err(|e| e.to_string())?;
    print_note(&note);
    Ok(())
}

fn cmd_forget(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let id = args.first().ok_or("forget needs a note id (e.g. m3)")?;
    let mut mem = Memory::load(dir).map_err(|e| e.to_string())?;
    if mem.remove(&NoteId::new(id.trim())).map_err(|e| e.to_string())? {
        println!("Forgot {id}.");
        Ok(())
    } else {
        Err(format!("no note {id}"))
    }
}

fn cmd_state(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let mut clear = false;
    let mut json = false;
    let mut pos = Vec::new();
    for a in args {
        match a.as_str() {
            "--clear" => clear = true,
            "--json" => json = true,
            other if other.starts_with('-') => return Err(format!("unknown option {other:?}")),
            v => pos.push(v),
        }
    }
    let mut mem = Memory::load(dir).map_err(|e| e.to_string())?;
    match pos.as_slice() {
        [] => {
            if json {
                println!("{}", serde_json::to_string_pretty(mem.states()).unwrap_or_default());
            } else if mem.states().is_empty() {
                println!("No working state set.");
            } else {
                for s in mem.states() {
                    println!("{}:{} = {}", s.scope, s.key, s.value);
                }
            }
            Ok(())
        }
        [scope] => {
            let filtered: Vec<_> = mem.states().iter().filter(|s| s.scope == scope.to_ascii_lowercase()).collect();
            if json {
                println!("{}", serde_json::to_string_pretty(&filtered).unwrap_or_default());
            } else if filtered.is_empty() {
                println!("No state entries for scope \"{scope}\".");
            } else {
                for s in filtered {
                    println!("{}:{} = {}", s.scope, s.key, s.value);
                }
            }
            Ok(())
        }
        [scope, key] if clear => {
            if mem.delete_state(scope, key).map_err(|e| e.to_string())? {
                println!("Cleared {scope}:{key}.");
            } else {
                println!("{scope}:{key} was not set.");
            }
            Ok(())
        }
        [scope, key] => match mem.get_state(scope, key).map_err(|e| e.to_string())? {
            Some(v) => {
                println!("{v}");
                Ok(())
            }
            None => Err(format!("no state entry {scope}:{key}")),
        },
        [scope, key, rest @ ..] => {
            let value = rest.join(" ");
            mem.set_state(scope, key, &value).map_err(|e| e.to_string())?;
            println!("Saved {scope}:{key}.");
            Ok(())
        }
    }
}

fn print_note(n: &tasuke_agent::Note) {
    let mut meta = vec![n.category.clone()];
    meta.push(if n.global { "global".to_owned() } else { "scoped".to_owned() });
    for p in &n.projects {
        meta.push(format!("@{p}"));
    }
    if !n.sessions.is_empty() {
        meta.push(format!("sessions:{}", n.sessions.join(",")));
    }
    for t in &n.tags {
        meta.push(format!("#{t}"));
    }
    let pin = if n.pinned { " [pinned]" } else { "" };
    println!("  [{}] ({}){}: {}", n.id, meta.join(" "), pin, n.text);
}

fn cmd_tables(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let mut json = false;
    for a in args {
        match a.as_str() {
            "--json" => json = true,
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    let mem = Memory::load(dir).map_err(|e| e.to_string())?;
    let tables = mem.custom_tables();
    if json {
        println!("{}", serde_json::to_string_pretty(&tables).unwrap_or_default());
        return Ok(());
    }
    if tables.is_empty() {
        println!("No custom structured tables yet.");
    } else {
        for t in &tables {
            println!("{} [{}] ({} rows): {}", t.name, t.kind, t.row_count, t.columns.join(", "));
        }
    }
    Ok(())
}

fn cmd_sql(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let mut write = false;
    let mut yes = false;
    let mut json = false;
    let mut parts = Vec::new();
    for a in args {
        match a.as_str() {
            "--write" | "-w" => write = true,
            "--yes" | "-y" => yes = true,
            "--json" => json = true,
            other if other.starts_with('-') => return Err(format!("unknown option {other:?}")),
            sql => parts.push(sql),
        }
    }
    let sql = parts.join(" ");
    if sql.trim().is_empty() {
        return Err("sql needs a SQL string".into());
    }
    let cancel = AtomicBool::new(false);
    let mut mem = Memory::load(dir).map_err(|e| e.to_string())?;
    if !write {
        let res = mem.query_sql(&sql, &cancel)?;
        if json {
            let out = serde_json::json!({
                "columns": res.columns,
                "rows": res.rows,
                "truncated": res.truncated,
            });
            println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        } else {
            println!("{}", res.format_for_model());
        }
        return Ok(());
    }

    match mem.classify_sql(&sql) {
        SqlClass::Forbidden { reason } => return Err(reason),
        SqlClass::Destructive { reasons } if !yes => {
            return Err(format!(
                "destructive SQL ({}) requires --yes (a safety snapshot will be saved first)",
                reasons.join("; ")
            ));
        }
        _ => {}
    }
    let res = mem.exec_sql(&sql, yes, &cancel)?;
    if json {
        let out = serde_json::json!({
            "statements": res.statements,
            "rows_changed": res.rows_changed,
            "snapshot": res.snapshot,
            "summary": res.summary,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    } else {
        println!("{}", res.summary);
    }
    Ok(())
}

fn cmd_snapshots(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let mut tier_filter: Option<SnapshotTier> = None;
    let mut json = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--tier" | "-t" => {
                let raw = it.next().ok_or("--tier needs a value (safety, manual, recent, hourly, daily, weekly, monthly)")?;
                tier_filter = Some(SnapshotTier::parse(raw).ok_or_else(|| format!("unknown tier {raw:?}"))?);
            }
            "--json" => json = true,
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    let mem = Memory::load(dir).map_err(|e| e.to_string())?;
    let snaps: Vec<_> = mem
        .list_snapshots()
        .into_iter()
        .filter(|s| tier_filter.is_none_or(|t| s.tier == t))
        .collect();
    if json {
        println!("{}", serde_json::to_string_pretty(&snaps).unwrap_or_default());
        return Ok(());
    }
    if snaps.is_empty() {
        println!("No snapshots stored in {}.", mem.backup_dir().display());
        return Ok(());
    }
    println!("Snapshots in {} ({}):", mem.backup_dir().display(), snaps.len());
    for s in &snaps {
        let label = s.label.as_deref().map(|l| format!(" [{l}]")).unwrap_or_default();
        println!("  {:8} {:>8} B  {}{}", s.tier.as_str(), s.bytes, s.filename, label);
    }
    Ok(())
}

fn cmd_snapshot(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let label = if args.is_empty() { None } else { Some(args.join("-")) };
    let mem = Memory::load(dir).map_err(|e| e.to_string())?;
    let info = mem.create_snapshot(SnapshotTier::Manual, label.as_deref()).map_err(|e| e.to_string())?;
    println!("Saved snapshot {} ({} bytes).", info.filename, info.bytes);
    Ok(())
}

fn cmd_restore(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let filename = args.first().ok_or("restore needs a snapshot filename (see `tasuke memory snapshots`)")?;
    let mut mem = Memory::load(dir).map_err(|e| e.to_string())?;
    let pre = mem.restore_snapshot(filename).map_err(|e| e.to_string())?;
    println!("Restored {filename}. Previous state saved as {}.", pre.filename);
    Ok(())
}

fn cmd_history(dir: &DataDir, args: &[String]) -> Result<(), String> {
    let mut kind = "all";
    let mut limit = 20usize;
    let mut json = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--notes" => kind = "notes",
            "--state" => kind = "state",
            "--audit" => kind = "audit",
            "--limit" | "-n" => {
                limit = it.next().ok_or("--limit needs a number")?.parse().map_err(|_| "invalid limit")?;
            }
            "--json" => json = true,
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    let mem = Memory::load(dir).map_err(|e| e.to_string())?;
    let notes = if kind == "all" || kind == "notes" { mem.note_history(limit).map_err(|e| e.to_string())? } else { Vec::new() };
    let state = if kind == "all" || kind == "state" { mem.state_history(limit).map_err(|e| e.to_string())? } else { Vec::new() };
    let audit = if kind == "all" || kind == "audit" { mem.audit_log(limit).map_err(|e| e.to_string())? } else { Vec::new() };
    if json {
        let out = serde_json::json!({ "notes": notes, "state": state, "audit": audit });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        return Ok(());
    }
    if notes.is_empty() && state.is_empty() && audit.is_empty() {
        println!("No archived memory history yet.");
        return Ok(());
    }
    if !notes.is_empty() {
        println!("Archived notes ({}):", notes.len());
        for n in &notes {
            println!("  #{} [{} {}] ({}): {}", n.seq, n.note_id, n.category, n.action, n.text);
        }
    }
    if !state.is_empty() {
        if !notes.is_empty() {
            println!();
        }
        println!("Working state history ({}):", state.len());
        for s in &state {
            let next = s.new_value.as_deref().unwrap_or("<cleared>");
            println!("  #{} {}:{} : {:?} -> {:?}", s.seq, s.scope, s.key, s.old_value, next);
        }
    }
    if !audit.is_empty() {
        if !notes.is_empty() || !state.is_empty() {
            println!();
        }
        println!("SQL audit log ({}):", audit.len());
        for a in &audit {
            let snap = a.snapshot.as_deref().map(|s| format!(" [snap: {s}]")).unwrap_or_default();
            let first = a.sql_text.lines().next().unwrap_or("");
            println!("  #{} {} ({} rows){}: {}", a.id, a.action, a.rows_changed, snap, first);
        }
    }
    Ok(())
}

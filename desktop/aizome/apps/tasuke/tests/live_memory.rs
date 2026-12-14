//! The Memory pages on a memory as it's kept on the disk: what's remembered
//! is changed, the backups say what's in them, one thing is brought back,
//! all of it is gone back to, and each is undone.
//!
//! Everything is under a scratch directory.

#![cfg(feature = "live")]

use std::sync::atomic::AtomicBool;
use std::time::Duration;

use aizome_kit::EditorAction;
use aizome_kit::testing::Harness;
use aizome_kit::theme::Appearance;
use tasuke_agent::{DataDir, Memory, SnapshotTier};
use tasuke_window::app::{Msg, Page, Tasuke};
use tasuke_window::memory::{Act, Cell, Kept, MomentState};

type H = Harness<Tasuke>;

fn act(h: &mut H, a: Act) {
    h.send(Msg::Memory(a));
}

/// Wait for what's read off the window's thread.
fn wait(h: &mut H, what: &str, done: impl Fn(&Tasuke) -> bool) {
    assert!(h.settle(Duration::from_secs(20), done), "{what}; {:?}", h.program().memory_notice);
}

fn notes(h: &H) -> Vec<String> {
    h.program().notes.iter().map(|n| n.text.clone()).collect()
}

#[test]
fn the_memory_on_the_disk_is_read_changed_and_gone_back_to() {
    let root = std::env::temp_dir().join(format!("tasuke-window-memory-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (config, data) = (root.join("config"), root.join("data"));
    // SAFETY: this test binary has this one test, so nothing else reads
    // the environment while it's set.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", &config);
        std::env::set_var("XDG_DATA_HOME", &data);
        std::env::set_var("TASUKE_DATA_DIR", data.join("tasuke"));
        std::env::remove_var("XDG_RUNTIME_DIR");
        std::env::set_var("TASUKE_SECRET_TOOL", root.join("no-secret-tool"));
        std::env::remove_var("ANTHROPIC_API_KEY");
        std::env::remove_var("OPENAI_API_KEY");
    }
    std::fs::create_dir_all(config.join("tasuke")).unwrap();
    std::fs::write(config.join("tasuke/config.toml"), "[server]\nport = 9\n").unwrap();
    let dir = DataDir::new(data.join("tasuke"));
    let store = || Memory::load(&dir).unwrap();
    let cancel = AtomicBool::new(false);
    let mut m = store();
    m.add("Uses zsh").unwrap();
    m.add("The fan is being replaced on Friday").unwrap();
    m.set_state("wow", "character", "Level 31 in Duskwood").unwrap();
    m.exec_sql(
        "CREATE TABLE quests (id INTEGER PRIMARY KEY, name TEXT, level INTEGER);
         INSERT INTO quests (name, level) VALUES ('Hogger', 11), ('Stalvan', 35), ('Ladimore', 34);",
        false,
        &cancel,
    )
    .unwrap();
    let first = m.create_snapshot(SnapshotTier::Manual, None).unwrap().filename;
    drop(m);

    let mut h = Harness::with(Tasuke::live(), Appearance::default(), false);
    let w = h.window();
    wait(&mut h, "the memory is read", |t| !t.loading && t.notes.len() == 2);
    // No model is there to answer, and none is needed here.
    h.program_mut().first_run = None;
    h.send(Msg::Show(Page::Memory));
    h.send(Msg::Fold("backups"));
    let read = |t: &Tasuke| t.looking.moments.iter().all(|m| matches!(m.state, MomentState::Read { .. }));
    wait(&mut h, "the backups are read", move |t| !t.looking.moments.is_empty() && read(t));
    assert!(h.texts(w).iter().any(|t| t == "The same as now"), "{:?}", h.texts(w));

    // A note is changed, one forgotten, and the state moves on.
    let id = h.program().notes[0].id.clone();
    act(&mut h, Act::EditNote(id));
    act(&mut h, Act::Write(EditorAction::SelectAll));
    act(&mut h, Act::Write(EditorAction::Insert("Uses fish".into())));
    act(&mut h, Act::Save);
    assert_eq!(store().list()[0].text, "Uses fish");
    h.send(Msg::MemoryUndo);
    assert_eq!(store().list()[0].text, "Uses zsh");
    let id = h.program().notes[0].id.clone();
    act(&mut h, Act::EditNote(id));
    act(&mut h, Act::Write(EditorAction::Insert(" and fish".into())));
    act(&mut h, Act::Save);
    let id = h.program().notes[1].id.clone();
    h.send(Msg::Forget(id));
    act(&mut h, Act::EditState("wow".into(), "character".into()));
    act(&mut h, Act::Write(EditorAction::Insert(", with a mount".into())));
    act(&mut h, Act::Save);
    assert_eq!(notes(&h), ["Uses zsh and fish"]);

    // A row is changed, its number known, and one deleted and put back.
    act(&mut h, Act::OpenTable("quests".into(), None));
    let rows = |t: &Tasuke| t.looking.table.as_ref().unwrap().found().map(|f| f.rows.clone()).unwrap_or_default();
    wait(&mut h, "its rows are read", move |t| rows(t).len() == 3);
    act(&mut h, Act::ChooseRow(Some(1)));
    act(&mut h, Act::WriteCell(2, "36".into()));
    act(&mut h, Act::SaveRow);
    wait(&mut h, "the row is changed", move |t| rows(t)[1].cells[2] == Cell::Integer(36));
    assert_eq!(h.program().looking.table.as_ref().unwrap().chosen, Some(1));
    act(&mut h, Act::SortRows(2, false));
    wait(&mut h, "they're sorted", move |t| rows(t)[0].cells[2] == Cell::Integer(36));
    assert_eq!(h.program().looking.table.as_ref().unwrap().chosen, Some(0), "the same row, where it is now");
    act(&mut h, Act::DeleteRow);
    wait(&mut h, "the row is gone", move |t| rows(t).len() == 2);
    h.send(Msg::MemoryUndo);
    wait(&mut h, "the row is back", move |t| rows(t).len() == 3);

    // The backup says all of that, and one thing is brought back by itself.
    h.send(Msg::Show(Page::Memory));
    let file = first.clone();
    let since = move |t: &Tasuke| match t.looking.moments.iter().find(|m| m.file == file).map(|m| &m.state) {
        Some(MomentState::Read { since: Some(s), .. }) => s.clone(),
        _ => String::new(),
    };
    let said = "forgot “The fan is being replaced on Friday”, changed “Uses zsh and fish”, “character” changed, table quests changed";
    let all = since.clone();
    h.settle(Duration::from_secs(20), move |t| all(t).contains("quests"));
    assert_eq!(since(h.program()), said);
    act(&mut h, Act::OpenBackup(first.clone()));
    let texts = h.texts(w).join("\n");
    for words in ["The fan is being replaced on Friday", "Uses zsh", "Uses zsh and fish", "Level 31 in Duskwood"] {
        assert!(texts.contains(words), "{words}: {texts}");
    }
    let then = h.program().looking.read[&first].clone().unwrap();
    act(&mut h, Act::BringBack(Box::new(Kept::Note(then.notes[1].clone()))));
    assert_eq!(notes(&h), ["Uses zsh and fish", "The fan is being replaced on Friday"]);
    act(&mut h, Act::BringBack(Box::new(Kept::Table(then.tables[0].0.clone()))));
    let quests = || store().query_sql("SELECT level FROM quests ORDER BY level DESC LIMIT 1", &cancel).unwrap();
    assert!(quests().format_for_model().contains("35"), "{:?}", h.program().memory_notice);
    h.send(Msg::MemoryUndo);
    assert!(quests().format_for_model().contains("36"), "{:?}", h.program().memory_notice);

    // Gone back to, all of it, and that undone.
    act(&mut h, Act::GoBackTo(first));
    assert_eq!(h.program().page, Page::Memory);
    assert_eq!(notes(&h), ["Uses zsh", "The fan is being replaced on Friday"]);
    assert_eq!(store().states()[0].value, "Level 31 in Duskwood");
    h.send(Msg::MemoryUndo);
    assert_eq!(notes(&h), ["Uses zsh and fish", "The fan is being replaced on Friday"]);
    assert_eq!(store().states()[0].value, "Level 31 in Duskwood, with a mount");
    drop(h);
    let _ = std::fs::remove_dir_all(&root);
}

//! Working with files through Hako's window, headless, in a sandbox of
//! its own: keys and clicks, renaming, new folders, the clipboard, the
//! Trash, drags, conflicts, undo, search and the location bar.

mod common;

use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

use aizome_kit::sidestep_ui::{DropAction, Key, Modifiers, NamedKey, PointerButton};
use aizome_kit::testing::Harness;
use aizome_kit::theme::ThemeChoice;
use aizome_kit::{DragSource, Point, Rect, Vec2, WindowKey};
use common::*;
use hako::model::thumbnailer::Programs;
use hako::ui::app::{Options, Request, Sheet};
use hako::ui::browser::Loc;
use hako::ui::fileview::Layout;
use hako::ui::{Hako, Msg};

fn names(h: &Harness<Hako>, w: WindowKey, col: usize) -> Vec<String> {
    h.program()
        .browser(w)
        .unwrap()
        .columns
        .get(col)
        .map(|c| c.rows.iter().map(|e| e.display.clone()).collect())
        .unwrap_or_default()
}

fn selected(h: &Harness<Hako>, w: WindowKey) -> Vec<String> {
    h.program()
        .browser(w)
        .unwrap()
        .selection()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

/// The middle of row `row` of column `col`'s view.
fn row_at(h: &Harness<Hako>, w: WindowKey, col: usize, row: usize) -> Point {
    let r = h.find_id(w, &format!("col-{col}")).unwrap_or_else(|| panic!("column {col} shows"));
    let list = h.program().browser(w).unwrap().layout == Layout::List;
    let top = if list { 24.0 } else { 0.0 };
    Point::new(r.x0 + 60.0, r.y0 + top + row as f64 * 24.0 + 12.0)
}

fn click_name(h: &mut Harness<Hako>, w: WindowKey, col: usize, name: &str) {
    let i = names(h, w, col)
        .iter()
        .position(|n| n == name)
        .unwrap_or_else(|| panic!("{name} in column {col}: {:?}", names(h, w, col)));
    let p = row_at(h, w, col, i);
    h.click(w, p);
}

/// Where the preview's picture is: the largest picture (or icon) the
/// window shows. A picture is drawn in the middle of its room.
fn preview_picture(h: &Harness<Hako>, w: WindowKey) -> Rect {
    use aizome_kit::widget::SemanticRole;
    h.semantics(w)
        .into_iter()
        .filter(|(s, _)| s.role == SemanticRole::Image)
        .map(|(_, r)| r)
        .max_by(|a, b| a.area().total_cmp(&b.area()))
        .expect("the preview's picture")
}

/// What a drag offers and lets a destination do with it, apart from the
/// chip it shows.
fn offer(source: &DragSource) -> String {
    let all = format!("{source:?}");
    all.split(", icon:").next().unwrap_or_default().to_owned()
}

fn open(s: &Sandbox, rel: &str, layout: Layout) -> (Harness<Hako>, WindowKey) {
    let mut h = harness(s, ThemeChoice::Night);
    let w = h.window();
    h.focus_window(w, true);
    h.send(Msg::SetLayout(w, layout));
    h.send(Msg::GoPath(w, s.home().join(rel)));
    settle(&mut h);
    (h, w)
}

#[test]
fn keys_walk_the_columns() {
    let s = Sandbox::new("keys");
    populate(&s);
    let (mut h, w) = open(&s, "", Layout::Column);
    assert_eq!(h.program().browser(w).unwrap().focus, 0);
    // ↓ selects the first, then the next; a folder selected opens.
    h.named(w, NamedKey::ArrowDown, Modifiers::NONE);
    settle(&mut h);
    assert_eq!(selected(&h, w), ["Desktop"]);
    h.named(w, NamedKey::ArrowDown, Modifiers::NONE);
    settle(&mut h);
    assert_eq!(selected(&h, w), ["Documents"]);
    assert_eq!(names(&h, w, 1), ["architecture.md", "budget.csv", "roadmap.md"]);
    // → goes in, selecting the first item; its preview shows.
    h.named(w, NamedKey::ArrowRight, Modifiers::NONE);
    settle(&mut h);
    let b = h.program().browser(w).unwrap();
    assert_eq!(b.focus, 1);
    assert_eq!(selected(&h, w), ["architecture.md"]);
    assert_eq!(h.program().preview_entry(w).unwrap().display, "architecture.md");
    // Typing selects by name.
    h.type_text(w, "ro");
    assert_eq!(selected(&h, w), ["roadmap.md"]);
    // ← comes back out, the column after let go.
    h.named(w, NamedKey::ArrowLeft, Modifiers::NONE);
    let b = h.program().browser(w).unwrap();
    assert_eq!(b.focus, 0);
    assert!(b.columns[1].selected.is_empty());
    assert_eq!(selected(&h, w), ["Documents"]);
    // ❖↑ goes to the enclosing folder; Back and Forward remember.
    h.send(Msg::GoPath(w, s.home().join("work/sidestep")));
    settle(&mut h);
    h.key(w, Key::Named(NamedKey::ArrowUp), Modifiers::SUPER);
    settle(&mut h);
    assert_eq!(h.program().browser(w).unwrap().location(), Some(&Loc::Folder(s.home().join("work"))));
    assert_eq!(selected(&h, w), ["sidestep"]);
    h.command(w, '[');
    settle(&mut h);
    assert_eq!(h.program().browser(w).unwrap().location(), Some(&Loc::Folder(s.home().join("work/sidestep"))));
    h.command(w, ']');
    settle(&mut h);
    assert_eq!(h.program().browser(w).unwrap().location(), Some(&Loc::Folder(s.home().join("work"))));
}

#[test]
fn clicks_select_and_double_clicks_open() {
    let s = Sandbox::new("clicks");
    populate(&s);
    let (mut h, w) = open(&s, "Documents", Layout::List);
    click_name(&mut h, w, 0, "budget.csv");
    assert_eq!(selected(&h, w), ["budget.csv"]);
    // ⇧ extends, ❖ toggles.
    let p = row_at(&h, w, 0, 2);
    h.press(w, p, PointerButton::Left, 1);
    h.release(w, p, PointerButton::Left);
    let p0 = row_at(&h, w, 0, 0);
    let win = w;
    h.key(win, Key::Named(NamedKey::Home), Modifiers::SHIFT);
    assert_eq!(selected(&h, w), ["architecture.md", "budget.csv", "roadmap.md"]);
    let _ = p0;
    // A double click on a folder (in the list) goes in.
    h.send(Msg::GoPath(w, s.home().clone()));
    settle(&mut h);
    let i = names(&h, w, 0).iter().position(|n| n == "work").unwrap();
    let p = row_at(&h, w, 0, i);
    h.press(w, p, PointerButton::Left, 1);
    h.release(w, p, PointerButton::Left);
    h.press(w, p, PointerButton::Left, 2);
    h.release(w, p, PointerButton::Left);
    settle(&mut h);
    assert_eq!(h.program().browser(w).unwrap().location(), Some(&Loc::Folder(s.home().join("work"))));
    // Return opens too.
    h.named(w, NamedKey::Home, Modifiers::NONE);
    h.named(w, NamedKey::Enter, Modifiers::NONE);
    settle(&mut h);
    assert_eq!(h.program().browser(w).unwrap().location(), Some(&Loc::Folder(s.home().join("work/sidestep"))));
}

#[test]
fn new_folders_are_named_and_renames_undo() {
    let s = Sandbox::new("rename");
    populate(&s);
    let (mut h, w) = open(&s, "work", Layout::Column);
    h.key(w, Key::Character("n".into()), Modifiers::SUPER | Modifiers::SHIFT);
    settle(&mut h);
    assert!(s.home().join("work/untitled folder").is_dir());
    let b = h.program().browser(w).unwrap();
    assert!(b.rename.is_some(), "a new folder is named at once");
    assert_eq!(h.focused_name(w).as_deref(), Some("rename"));
    // Type a new name over it.
    h.command(w, 'a');
    h.type_text(w, "plans\n");
    settle(&mut h);
    assert!(s.home().join("work/plans").is_dir());
    assert!(!s.home().join("work/untitled folder").exists());
    assert_eq!(selected(&h, w), ["plans"]);
    // A taken name is refused, in words.
    h.send(Msg::StartRename(WindowKey::NONE));
    h.command(w, 'a');
    h.type_text(w, "notes.txt\n");
    let r = h.program().browser(w).unwrap().rename.clone().expect("still renaming");
    assert!(r.error.unwrap().contains("taken"));
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    settle(&mut h);
    // Undo the rename, then the new folder; redo the folder.
    h.command(w, 'z');
    settle(&mut h);
    assert!(s.home().join("work/untitled folder").is_dir());
    h.command(w, 'z');
    settle(&mut h);
    assert!(!s.home().join("work/untitled folder").exists(), "an undone new folder goes to the Trash");
    h.key(w, Key::Character("z".into()), Modifiers::SUPER | Modifiers::SHIFT);
    settle(&mut h);
    assert!(s.home().join("work/untitled folder").is_dir());
}

#[test]
fn copy_cut_and_paste() {
    let s = Sandbox::new("clipboard");
    populate(&s);
    let (mut h, w) = open(&s, "Documents/roadmap.md", Layout::Column);
    h.command(w, 'c');
    assert_eq!(h.platform.clipboard.as_deref(), Some(s.home().join("Documents/roadmap.md").to_str().unwrap()));
    h.send(Msg::GoPath(w, s.home().join("work")));
    settle(&mut h);
    h.command(w, 'v');
    settle(&mut h);
    assert_eq!(std::fs::read_to_string(s.home().join("work/roadmap.md")).unwrap(), "# Roadmap\n");
    assert!(s.home().join("Documents/roadmap.md").exists(), "a copy");
    assert_eq!(selected(&h, w), ["roadmap.md"], "what came is selected");
    // Again: a conflict, answered by the sheet.
    h.command(w, 'v');
    assert!(wait_for(&mut h, |p| p.sheets.values().any(|s| matches!(s, Sheet::Ask { .. }))), "a conflict asks");
    h.save_png(w, out("conflict-night.png"), 2.0);
    assert!(h.click_text(w, "Keep Both"));
    settle(&mut h);
    assert!(s.home().join("work/roadmap 2.md").exists());
    // Cut and paste moves.
    h.send(Msg::GoPath(w, s.home().join("Documents/budget.csv")));
    settle(&mut h);
    h.command(w, 'x');
    h.send(Msg::GoPath(w, s.home().join("work")));
    settle(&mut h);
    h.command(w, 'v');
    settle(&mut h);
    assert!(s.home().join("work/budget.csv").exists() && !s.home().join("Documents/budget.csv").exists());
    // Undo puts it back.
    h.command(w, 'z');
    settle(&mut h);
    assert!(s.home().join("Documents/budget.csv").exists() && !s.home().join("work/budget.csv").exists());
    // Another program's paths paste too.
    h.platform.clipboard = Some(format!("file://{}\n", s.home().join("Music/eighth.flac").display()));
    h.command(w, 'v');
    settle(&mut h);
    assert!(s.home().join("work/eighth.flac").exists());
}

#[test]
fn the_trash_takes_and_gives_back() {
    let s = Sandbox::new("trash");
    populate(&s);
    let (mut h, w) = open(&s, "Documents/roadmap.md", Layout::Column);
    h.key(w, Key::Named(NamedKey::Backspace), Modifiers::SUPER);
    settle(&mut h);
    assert!(!s.home().join("Documents/roadmap.md").exists());
    assert!(s.path().join("data/Trash/files/roadmap.md").exists());
    assert!(!names(&h, w, 1).contains(&"roadmap.md".to_owned()), "the column follows");
    // Undo restores; redo trashes again.
    h.command(w, 'z');
    settle(&mut h);
    assert!(s.home().join("Documents/roadmap.md").exists());
    h.key(w, Key::Character("z".into()), Modifiers::SUPER | Modifiers::SHIFT);
    settle(&mut h);
    assert!(!s.home().join("Documents/roadmap.md").exists());
    // The Trash lists it by its own name, and Put Back puts it back.
    h.send(Msg::Go(w, Loc::Trash));
    settle(&mut h);
    assert_eq!(names(&h, w, 0), ["roadmap.md"]);
    h.send(Msg::SetLayout(w, Layout::List));
    h.save_png(w, out("trash-night.png"), 2.0);
    click_name(&mut h, w, 0, "roadmap.md");
    h.key(w, Key::Named(NamedKey::Backspace), Modifiers::SUPER);
    settle(&mut h);
    assert!(s.home().join("Documents/roadmap.md").exists(), "❖⌫ in the Trash puts back");
    // Deleting for good asks first.
    h.send(Msg::GoPath(w, s.home().join("Documents/budget.csv")));
    settle(&mut h);
    h.key(w, Key::Named(NamedKey::Backspace), Modifiers::SUPER);
    settle(&mut h);
    h.send(Msg::Go(w, Loc::Trash));
    settle(&mut h);
    click_name(&mut h, w, 0, "budget.csv");
    h.key(w, Key::Named(NamedKey::Backspace), Modifiers::SUPER | Modifiers::ALT);
    assert!(h.texts(w).iter().any(|t| t.contains("for good")), "asked: {:?}", h.texts(w));
    h.save_png(w, out("erase-night.png"), 2.0);
    // Return is Cancel there.
    h.named(w, NamedKey::Enter, Modifiers::NONE);
    settle(&mut h);
    assert!(s.path().join("data/Trash/files/budget.csv").exists());
    h.key(w, Key::Named(NamedKey::Backspace), Modifiers::SUPER | Modifiers::ALT);
    assert!(h.click_text(w, "Delete"));
    settle(&mut h);
    assert!(!s.path().join("data/Trash/files/budget.csv").exists());
    assert!(names(&h, w, 0).is_empty());
    // Empty Trash, also asked.
    h.send(Msg::GoPath(w, s.home().join("Documents/architecture.md")));
    settle(&mut h);
    h.key(w, Key::Named(NamedKey::Backspace), Modifiers::SUPER);
    settle(&mut h);
    h.key(w, Key::Named(NamedKey::Backspace), Modifiers::SUPER | Modifiers::SHIFT);
    assert!(h.click_text(w, "Empty Trash"));
    settle(&mut h);
    assert!(h.program().trash_is_empty());
    assert_eq!(std::fs::read_dir(s.path().join("data/Trash/files")).unwrap().count(), 0);
}

#[test]
fn putting_back_a_folder_closes_its_trash_column() {
    let s = Sandbox::new("restore-folder-column");
    s.file("home/parent/child.txt", "restored content\n");
    let (mut h, w) = open(&s, "parent", Layout::Column);
    // Select the folder in its parent, then send it to the Trash.
    h.send(Msg::GoPath(w, s.home()));
    settle(&mut h);
    click_name(&mut h, w, 0, "parent");
    h.key(w, Key::Named(NamedKey::Backspace), Modifiers::SUPER);
    settle(&mut h);
    assert!(!s.home().join("parent").exists());
    h.send(Msg::Go(w, Loc::Trash));
    settle(&mut h);
    click_name(&mut h, w, 0, "parent");
    settle(&mut h);
    assert_eq!(names(&h, w, 1), ["child.txt"]);
    h.save_png(w, out("trash-folder-before-restore.png"), 2.0);
    h.key(w, Key::Named(NamedKey::Backspace), Modifiers::SUPER);
    settle(&mut h);
    assert_eq!(std::fs::read_to_string(s.home().join("parent/child.txt")).unwrap(), "restored content\n");
    assert!(!s.path().join("data/Trash/files/parent").exists());
    assert!(names(&h, w, 0).is_empty());
    h.save_png(w, out("trash-folder-after-restore.png"), 2.0);
    let b = h.program().browser(w).unwrap();
    assert_eq!(b.columns.len(), 1, "the restored folder no longer belongs to Trash");
    assert_eq!(b.focus, 0);
    assert!(!h.texts(w).iter().any(|t| t.contains("can't be read")));
}

/// The names of what the Trash holds.
fn trashed(s: &Sandbox) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(s.path().join("data/Trash/files"))
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// ❖⌫ is Move to Trash's key, and a text field's for deleting back to the
/// start of the line. In the location field it's the field's, whatever is
/// selected in the columns behind it.
#[test]
fn super_backspace_in_the_location_field_edits_its_text() {
    let s = Sandbox::new("trash-key-location");
    populate(&s);
    let (mut h, w) = open(&s, "work/notes.txt", Layout::Column);
    let notes = s.home().join("work/notes.txt");
    let field = |h: &Harness<Hako>| h.program().browser(w).unwrap().path_edit.clone();
    assert_eq!(selected(&h, w), ["notes.txt"]);
    h.command(w, 'l');
    assert_eq!(h.focused_name(w).as_deref(), Some("location"));
    assert!(field(&h).is_some_and(|t| t.contains("work")));
    // From the end of the folder's path, it empties the field.
    h.named(w, NamedKey::End, Modifiers::NONE);
    h.named(w, NamedKey::Backspace, Modifiers::SUPER);
    settle(&mut h);
    assert!(notes.exists(), "the file selected behind the field went to the Trash: {:?}", trashed(&s));
    assert!(trashed(&s).is_empty());
    assert_eq!(field(&h).as_deref(), Some(""));
    assert_eq!(selected(&h, w), ["notes.txt"]);
    // Pressed again on the empty field, it still trashes nothing.
    h.named(w, NamedKey::Backspace, Modifiers::SUPER);
    h.named(w, NamedKey::Backspace, Modifiers::SUPER);
    settle(&mut h);
    assert!(notes.exists() && trashed(&s).is_empty());
    // The field goes on taking what's typed.
    assert_eq!(h.focused_name(w).as_deref(), Some("location"));
    h.type_text(w, "~/Documents\n");
    settle(&mut h);
    assert_eq!(h.program().browser(w).unwrap().location(), Some(&Loc::Folder(s.home().join("Documents"))));
    // It's the field's only while the field has the keyboard: a press in a
    // column closes the field and takes the keyboard there, and it's Move
    // to Trash's again.
    h.send(Msg::GoPath(w, notes.clone()));
    settle(&mut h);
    h.command(w, 'l');
    let row = names(&h, w, 1).iter().position(|n| n == "notes.txt").unwrap();
    let at = row_at(&h, w, 1, row);
    // (A plain click: the harness holds ❖ from the key before.)
    h.click_with(w, at, Modifiers::NONE);
    assert_eq!(h.focused_name(w).as_deref(), Some("col-1"));
    assert_eq!(selected(&h, w), ["notes.txt"]);
    assert!(field(&h).is_none());
    h.named(w, NamedKey::Backspace, Modifiers::SUPER);
    settle(&mut h);
    assert!(!notes.exists());
    assert_eq!(trashed(&s), ["notes.txt"]);
}

/// In the Trash the same keys are Put Back, Delete Immediately… and
/// Empty Trash…: none of them acts from a field either.
#[test]
fn super_backspace_in_a_field_leaves_the_trash_alone() {
    let s = Sandbox::new("trash-key-in-trash");
    populate(&s);
    let (mut h, w) = open(&s, "Documents/roadmap.md", Layout::Column);
    let roadmap = s.home().join("Documents/roadmap.md");
    let field = |h: &Harness<Hako>| h.program().browser(w).unwrap().path_edit.clone();
    h.named(w, NamedKey::Backspace, Modifiers::SUPER);
    settle(&mut h);
    assert_eq!(trashed(&s), ["roadmap.md"]);
    h.send(Msg::Go(w, Loc::Trash));
    settle(&mut h);
    h.named(w, NamedKey::Home, Modifiers::NONE);
    assert_eq!(selected(&h, w), ["roadmap.md"]);
    h.command(w, 'l');
    assert_eq!(h.focused_name(w).as_deref(), Some("location"));
    for mods in [Modifiers::SUPER, Modifiers::SUPER | Modifiers::ALT, Modifiers::SUPER | Modifiers::SHIFT] {
        h.type_text(w, "~/work");
        h.named(w, NamedKey::Backspace, mods);
        settle(&mut h);
        assert!(!roadmap.exists(), "put back from under the field");
        assert_eq!(trashed(&s), ["roadmap.md"]);
        assert!(h.program().sheets.is_empty(), "nothing is asked");
        assert_eq!(field(&h).as_deref(), Some(""));
    }
    // From the list they act as before: ⌥❖⌫ asks, ❖⌫ puts back.
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    assert_eq!(h.focused_name(w).as_deref(), Some("col-0"));
    h.named(w, NamedKey::Backspace, Modifiers::SUPER | Modifiers::ALT);
    assert!(h.program().sheets.values().any(|s| matches!(s, Sheet::Confirm { .. })));
    h.named(w, NamedKey::Enter, Modifiers::NONE);
    settle(&mut h);
    assert!(h.program().sheets.is_empty() && !roadmap.exists());
    h.named(w, NamedKey::Backspace, Modifiers::SUPER);
    settle(&mut h);
    assert!(roadmap.exists() && trashed(&s).is_empty());
}

/// While a file is being renamed, ❖⌫ edits the name: the file isn't
/// moved to the Trash from under the field.
#[test]
fn super_backspace_while_renaming_edits_the_name() {
    let s = Sandbox::new("trash-key-rename");
    populate(&s);
    let (mut h, w) = open(&s, "work/notes.txt", Layout::Column);
    let notes = s.home().join("work/notes.txt");
    let name = |h: &Harness<Hako>| h.program().browser(w).unwrap().rename.as_ref().map(|r| r.text.clone());
    h.named(w, NamedKey::F(2), Modifiers::NONE);
    assert_eq!(h.focused_name(w).as_deref(), Some("rename"));
    assert_eq!(h.selection(w).as_deref(), Some("notes"), "the name without its extension is selected");
    // With text selected it deletes that, as ⌫ does.
    h.named(w, NamedKey::Backspace, Modifiers::SUPER);
    settle(&mut h);
    assert!(notes.exists(), "the file being renamed went to the Trash: {:?}", trashed(&s));
    assert!(trashed(&s).is_empty());
    assert_eq!(name(&h).as_deref(), Some(".txt"));
    // With none, everything before the caret.
    h.type_text(w, "todo");
    h.named(w, NamedKey::End, Modifiers::NONE);
    h.named(w, NamedKey::Backspace, Modifiers::SUPER);
    settle(&mut h);
    assert!(notes.exists() && trashed(&s).is_empty());
    assert_eq!(name(&h).as_deref(), Some(""));
    assert_eq!(h.focused_name(w).as_deref(), Some("rename"));
    // The name typed after it is the file's.
    h.type_text(w, "plan.txt\n");
    settle(&mut h);
    assert_eq!(std::fs::read_to_string(s.home().join("work/plan.txt")).unwrap(), "notes\n");
    assert!(!notes.exists() && trashed(&s).is_empty(), "renamed, not trashed");
    // The renaming done and the keyboard back in the column, ❖⌫ moves
    // the file to the Trash as before.
    assert_eq!(h.focused_name(w).as_deref(), Some("col-1"));
    assert_eq!(selected(&h, w), ["plan.txt"]);
    h.named(w, NamedKey::Backspace, Modifiers::SUPER);
    settle(&mut h);
    assert!(!s.home().join("work/plan.txt").exists());
    assert_eq!(trashed(&s), ["plan.txt"]);
}

/// The search field: ❖⌫ clears what's typed, and neither the file
/// selected in the columns nor a result selected in the list goes to the
/// Trash, however often it's pressed.
#[test]
fn super_backspace_in_the_search_field_edits_the_query() {
    let s = Sandbox::new("trash-key-search");
    populate(&s);
    let (mut h, w) = open(&s, "work/notes.txt", Layout::Column);
    let notes = s.home().join("work/notes.txt");
    let readme = s.home().join("work/sidestep/README.md");
    let query = |h: &Harness<Hako>| h.program().browser(w).unwrap().search.as_ref().map(|s| s.query.clone());
    // ❖F, and the key at once: nothing to delete, nothing trashed.
    h.command(w, 'f');
    assert_eq!(h.focused_name(w).as_deref(), Some("search"));
    h.named(w, NamedKey::Backspace, Modifiers::SUPER);
    settle(&mut h);
    assert!(notes.exists(), "the file selected in the column went to the Trash: {:?}", trashed(&s));
    // A result selected, then the field clicked to search for something
    // else: the key clears the query.
    h.type_text(w, "readme");
    settle(&mut h);
    let list = h.find_id(w, "col-0").expect("the results");
    h.click(w, Point::new(list.x0 + 60.0, list.y0 + 24.0 + 12.0));
    assert_eq!(h.program().browser(w).unwrap().selection(), vec![readme.clone()]);
    let field = h.find_id(w, "search").expect("the search field");
    h.click(w, field.center());
    assert_eq!(h.focused_name(w).as_deref(), Some("search"));
    h.named(w, NamedKey::End, Modifiers::NONE);
    h.named(w, NamedKey::Backspace, Modifiers::SUPER);
    settle(&mut h);
    assert!(readme.exists(), "the result selected went to the Trash: {:?}", trashed(&s));
    assert_eq!(query(&h), None, "the query is cleared, and the search with it");
    // Again on the empty field, the column's selection showing again.
    assert_eq!(selected(&h, w), ["notes.txt"]);
    h.named(w, NamedKey::Backspace, Modifiers::SUPER);
    settle(&mut h);
    assert!(notes.exists() && readme.exists());
    assert!(trashed(&s).is_empty(), "{:?}", trashed(&s));
}

/// The passphrase field of the sheet that unlocks a volume: ❖⌫ clears
/// what's typed there too, with a file selected in the window behind.
#[test]
fn super_backspace_in_the_passphrase_field_edits_the_passphrase() {
    let s = Sandbox::new("trash-key-unlock");
    populate(&s);
    let (mut h, w) = open(&s, "work/notes.txt", Layout::Column);
    let notes = s.home().join("work/notes.txt");
    let pass = |h: &Harness<Hako>| {
        h.program().sheets.values().find_map(|s| match s {
            Sheet::Unlock { pass, .. } => Some(pass.clone()),
            _ => None,
        })
    };
    h.program_mut().volumes.push(aizome_sys::disks::Volume {
        block: "/dev/hako-test-vault".into(),
        name: "Vault".into(),
        locked: true,
        ..Default::default()
    });
    h.send(Msg::Mount("/dev/hako-test-vault".into()));
    assert_eq!(h.focused_name(w).as_deref(), Some("unlock-pass"));
    h.type_text(w, "not it");
    assert_eq!(pass(&h).as_deref(), Some("not it"));
    h.named(w, NamedKey::Backspace, Modifiers::SUPER);
    settle(&mut h);
    assert!(notes.exists() && trashed(&s).is_empty());
    assert_eq!(pass(&h).as_deref(), Some(""));
}

/// The other menu keys a field edits with: ❖↑ and ❖↓ move the caret to
/// the text's ends (they're Enclosing Folder and Open Selected in the
/// columns), and ⌥❖V pastes text (Move Here).
#[test]
fn a_field_keeps_the_other_keys_it_edits_with() {
    let s = Sandbox::new("text-keys");
    populate(&s);
    let (mut h, w) = open(&s, "Documents/roadmap.md", Layout::Column);
    let roadmap = s.home().join("Documents/roadmap.md");
    let work = s.home().join("work");
    let field = |h: &Harness<Hako>| h.program().browser(w).unwrap().path_edit.clone();
    // Cut a file: Move Here (and Paste) would move it into the folder shown.
    h.command(w, 'x');
    h.send(Msg::GoPath(w, work.join("notes.txt")));
    settle(&mut h);
    h.command(w, 'l');
    h.command(w, 'a');
    h.type_text(w, "bc");
    // ❖↑: the caret goes to the start, the columns stay where they are.
    h.key(w, Key::Named(NamedKey::ArrowUp), Modifiers::SUPER);
    settle(&mut h);
    h.type_text(w, "a");
    // ❖↓: to the end; the file selected isn't opened.
    h.key(w, Key::Named(NamedKey::ArrowDown), Modifiers::SUPER);
    settle(&mut h);
    h.type_text(w, "d");
    assert_eq!(field(&h).as_deref(), Some("abcd"));
    assert_eq!(h.program().browser(w).unwrap().location(), Some(&Loc::Folder(work.clone())));
    assert_eq!(selected(&h, w), ["notes.txt"]);
    assert!(h.program().opened.is_empty(), "opened: {:?}", h.program().opened);
    // ⌥❖V: the clipboard's text (the cut file's path) over the selection.
    h.command(w, 'a');
    h.key(w, Key::Character("v".into()), Modifiers::SUPER | Modifiers::ALT);
    settle(&mut h);
    assert!(roadmap.exists() && !work.join("roadmap.md").exists(), "the cut file was moved here");
    assert_eq!(field(&h).as_deref(), roadmap.to_str());
    // Out of the field, they're the menu's again: Move Here moves the
    // file, ❖↑ goes to the enclosing folder.
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    assert_eq!(h.focused_name(w).as_deref(), Some("col-1"));
    h.key(w, Key::Character("v".into()), Modifiers::SUPER | Modifiers::ALT);
    settle(&mut h);
    assert!(!roadmap.exists() && work.join("roadmap.md").exists());
    h.key(w, Key::Named(NamedKey::ArrowUp), Modifiers::SUPER);
    settle(&mut h);
    assert_eq!(h.program().browser(w).unwrap().location(), Some(&Loc::Folder(s.home())));
}

#[test]
fn an_explicit_path_can_open_through_a_hidden_ancestor() {
    let s = Sandbox::new("hidden-ancestor");
    s.file("home/.private/deep/note.txt", "reachable\n");
    let (mut h, w) = open(&s, ".private/deep", Layout::Column);
    assert!(!names(&h, w, 0).contains(&".private".to_owned()));
    assert_eq!(h.program().browser(w).unwrap().location(), Some(&Loc::Folder(s.home().join(".private/deep"))));
    assert_eq!(names(&h, w, 2), ["note.txt"]);
    // The chosen location remains usable even though its ancestor's
    // row was intentionally hidden in the initial Home listing.
    h.named(w, NamedKey::Home, Modifiers::NONE);
    assert_eq!(selected(&h, w), ["note.txt"]);
    s.file("home/new.txt", "unrelated\n");
    h.send(Msg::DirChanged(s.home()));
    assert!(wait_for(&mut h, |p| p.browser(w).unwrap().columns[0].rows.iter().any(|e| e.display == "new.txt")));
    assert_eq!(h.program().browser(w).unwrap().location(), Some(&Loc::Folder(s.home().join(".private/deep"))));
    assert_eq!(selected(&h, w), ["note.txt"]);
}

#[test]
fn an_explicit_path_can_open_through_an_unlistable_ancestor() {
    use std::os::unix::fs::PermissionsExt;

    let s = Sandbox::new("unlistable-ancestor");
    s.file("home/private/deep/note.txt", "reachable\n");
    let private = s.home().join("private");
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o111)).unwrap();
    let (h, w) = open(&s, "private/deep", Layout::Column);
    // Restore permissions before assertions so sandbox cleanup can run.
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
    let b = h.program().browser(w).unwrap();
    assert!(matches!(b.columns[1].load, hako::ui::browser::Load::Failed(_)));
    assert_eq!(b.location(), Some(&Loc::Folder(private.join("deep"))));
    assert_eq!(names(&h, w, 2), ["note.txt"]);
}

#[test]
fn refreshing_an_ancestor_preserves_or_closes_the_path_and_keyboard_focus() {
    for layout in [Layout::Column, Layout::List, Layout::Icons] {
        let s = Sandbox::new("refresh-ancestor");
        populate(&s);
        let (mut h, w) = open(&s, "work/sidestep/crates", layout);
        let before: Vec<_> = h.program().browser(w).unwrap().columns.iter().map(|c| c.loc.clone()).collect();
        assert_eq!(before.len(), 4);
        assert_eq!(h.program().browser(w).unwrap().focus, 3);
        // An unrelated addition refreshes Home but must not collapse
        // the selected work/sidestep/crates path or steal its focus.
        s.file("home/new.txt", "unrelated\n");
        h.send(Msg::DirChanged(s.home()));
        assert!(wait_for(&mut h, |p| p.browser(w).unwrap().columns[0].rows.iter().any(|e| e.display == "new.txt")));
        settle(&mut h);
        let b = h.program().browser(w).unwrap();
        assert_eq!(b.columns.iter().map(|c| c.loc.clone()).collect::<Vec<_>>(), before);
        assert_eq!(b.focus, 3);
        // Another program moves the ancestor out. Home survives; the
        // obsolete descendants must close, and keyboard input goes Home.
        std::fs::rename(s.home().join("work"), s.path().join("moved-work")).unwrap();
        h.send(Msg::DirChanged(s.home()));
        assert!(wait_for(&mut h, |p| !p.browser(w).unwrap().columns[0].rows.iter().any(|e| e.display == "work")));
        settle(&mut h);
        let b = h.program().browser(w).unwrap();
        assert_eq!(b.columns.len(), 1, "{layout:?}: no obsolete descendants");
        assert_eq!(b.focus, 0);
        assert_eq!(h.focused_name(w).as_deref(), Some("col-0"));
        h.named(w, NamedKey::Home, Modifiers::NONE);
        assert_eq!(selected(&h, w), ["Desktop"]);
        assert!(s.path().join("moved-work/sidestep/crates/sidestep-ui/src/lib.rs").is_file());
    }
}

#[test]
fn drags_move_within_a_disk_and_drops_copy_in() {
    let s = Sandbox::new("drag");
    populate(&s);
    let (mut h, w) = open(&s, "work/notes.txt", Layout::Column);
    // Drag notes.txt (column 1) onto Documents (column 0). (What takes
    // drops says where it is when it's drawn.)
    h.render(w, 1.0);
    let from = row_at(&h, w, 1, names(&h, w, 1).iter().position(|n| n == "notes.txt").unwrap());
    let to = row_at(&h, w, 0, names(&h, w, 0).iter().position(|n| n == "Documents").unwrap());
    h.drag(w, from, to, 6);
    settle(&mut h);
    assert!(s.home().join("Documents/notes.txt").exists());
    assert!(!s.home().join("work/notes.txt").exists(), "moved, on one disk");
    // A drop on itself does nothing.
    h.send(Msg::GoPath(w, s.home().join("work/sidestep")));
    settle(&mut h);
    h.render(w, 1.0);
    let p = row_at(&h, w, 0, names(&h, w, 0).iter().position(|n| n == "work").unwrap());
    h.drag(w, p, Point::new(p.x, p.y + 1.0 + 5.0), 3);
    settle(&mut h);
    assert!(s.home().join("work/sidestep").is_dir());
    // Another program's files dropped on a column are copied there.
    let docs = h.find_id(w, "col-1").unwrap().center();
    let url = format!("file://{}", s.home().join("Music/eighth.flac").display());
    assert!(h.drop(w, docs, vec![url], None));
    settle(&mut h);
    assert!(s.home().join("work/eighth.flac").exists() && s.home().join("Music/eighth.flac").exists());
}

#[test]
fn the_preview_s_picture_drags_its_file_out() {
    let s = Sandbox::new("drag-preview");
    populate(&s);
    let (mut h, w) = open(&s, "Pictures/mark.png", Layout::Column);
    let mark = s.home().join("Pictures/mark.png");
    assert!(wait_for(&mut h, |p| p.previews.get(&mark).is_some_and(|p| p.image.is_some())), "its picture shows");
    h.render(w, 1.0);
    // What a drag of its row carries once it has left the window.
    let from = row_at(&h, w, 0, names(&h, w, 0).iter().position(|n| n == "mark.png").unwrap());
    h.drag(w, from, Point::new(-40.0, from.y), 8);
    settle(&mut h);
    let (by_row, _) = h.program().outbound.clone().expect("the row's drag went out");
    let rows = format!("{:?}", h.drags()[0].1);
    h.end_drag(by_row, DropAction::None);
    // A click on the picture is the click it was (the preview takes the
    // keys, to scroll by), and drags nothing. Nor does the room beside
    // the picture, or a press that hardly moves.
    let room = preview_picture(&h, w);
    let picture = room.center();
    assert_eq!(h.focused_name(w).as_deref(), Some("col-0"));
    h.click(w, picture);
    assert_eq!(h.focused_name(w), None, "the click went to the preview");
    assert!(room.width() > room.height() + 60.0, "a square picture leaves room beside it: {room:?}");
    let beside = Point::new(room.x0 + 20.0, picture.y);
    h.drag(w, beside, beside + Vec2::new(0.0, 40.0), 4);
    h.press(w, picture, PointerButton::Left, 1);
    h.move_to(w, picture + Vec2::new(3.0, 0.0));
    assert_eq!(h.drags().len(), 1, "no drag yet: a click, the room beside, and three points");
    // Moved on, the file goes out, once, however far it's taken.
    h.move_to(w, picture + Vec2::new(12.0, 4.0));
    h.move_to(w, picture + Vec2::new(60.0, 4.0));
    let drags = h.drags();
    assert_eq!(drags.len(), 2, "the picture's drag went out");
    let (id, carried) = drags[1];
    // It offers the file, to copy and nothing else, under the row's chip.
    let a_copy = DragSource::new().urls([hako::model::uri::file_uri(&mark)]).actions(true, false);
    assert_eq!(offer(carried), offer(&a_copy));
    assert_eq!(format!("{carried:?}"), rows, "as its row goes");
    assert_eq!(h.program().outbound, Some((id, vec![mark.clone()])));
    // Whatever took it says it did, Hako moves and deletes nothing.
    h.end_drag(id, DropAction::Move);
    settle(&mut h);
    assert!(mark.exists());
    assert_eq!(selected(&h, w), ["mark.png"]);
    assert_eq!(h.program().outbound, None);
}

#[test]
fn the_preview_drags_what_its_row_would_or_nothing() {
    let s = Sandbox::new("drag-preview-edges");
    populate(&s);
    let (mut h, w) = open(&s, "Documents/roadmap.md", Layout::Column);
    let drag = |h: &mut Harness<Hako>| {
        h.render(w, 1.0);
        let from = preview_picture(h, w).center();
        h.drag(w, from, from + Vec2::new(40.0, 10.0), 4);
        settle(h);
        h.drags().len()
    };
    // A file with no picture of its own goes by its icon.
    let roadmap = s.home().join("Documents/roadmap.md");
    assert_eq!(drag(&mut h), 1);
    let first = h.drags()[0].0;
    assert_eq!(h.program().outbound, Some((first, vec![roadmap.clone()])));
    h.end_drag(first, DropAction::Copy);
    // Gone since it was selected (the column hasn't heard): there's
    // nothing to carry.
    std::fs::remove_file(&roadmap).unwrap();
    assert_eq!(h.program().preview_entry(w).map(|e| e.path), Some(roadmap));
    assert_eq!(drag(&mut h), 1, "a file that's gone drags nothing");
    assert_eq!(h.program().outbound, None);
    // In the Trash it's the file the can holds, as it is for its row.
    h.send(Msg::GoPath(w, s.home().join("Documents/budget.csv")));
    settle(&mut h);
    h.key(w, Key::Named(NamedKey::Backspace), Modifiers::SUPER);
    settle(&mut h);
    h.send(Msg::Go(w, Loc::Trash));
    settle(&mut h);
    click_name(&mut h, w, 0, "budget.csv");
    settle(&mut h);
    let trashed = s.path().join("data/Trash/files/budget.csv");
    assert_eq!(h.program().preview_entry(w).map(|e| e.path), Some(trashed.clone()));
    assert_eq!(drag(&mut h), 2);
    let second = h.drags()[1].0;
    assert_eq!(h.program().outbound, Some((second, vec![trashed.clone()])));
    h.end_drag(second, DropAction::Copy);
    assert!(trashed.exists());
    // Several items selected show no preview to drag by; nor does a
    // folder, which opens its column instead.
    h.send(Msg::GoPath(w, s.home().join("Downloads/fonts.tar.gz")));
    settle(&mut h);
    assert!(h.program().preview_entry(w).is_some());
    h.key(w, Key::Named(NamedKey::End), Modifiers::SHIFT);
    assert_eq!(selected(&h, w).len(), 3);
    assert!(h.program().preview_entry(w).is_none());
    h.send(Msg::GoPath(w, s.home().join("work/sidestep")));
    settle(&mut h);
    assert!(h.program().preview_entry(w).is_none());
}

#[test]
fn hidden_files_show_on_asking() {
    let s = Sandbox::new("hidden");
    populate(&s);
    let (mut h, w) = open(&s, "", Layout::List);
    assert!(!names(&h, w, 0).contains(&".bashrc".to_owned()));
    h.send(Msg::ToggleHidden);
    assert!(names(&h, w, 0).contains(&".bashrc".to_owned()));
    let k = aizome_kit::sidestep_ui::KeyEvent {
        key: Key::Character(">".into()),
        text: None,
        pressed: true,
        repeat: false,
        code: hako::ui::keys::KEY_DOT,
        modifiers: Modifiers::SUPER | Modifiers::SHIFT,
        composing: None, native: Default::default(),
    };
    assert!(matches!(hako::ui::view::window_key(&k), Some(Msg::ToggleHidden)));
}

#[test]
fn the_location_bar_and_reveal() {
    let s = Sandbox::new("location");
    populate(&s);
    let (mut h, w) = open(&s, "", Layout::Column);
    h.command(w, 'l');
    assert_eq!(h.focused_name(w).as_deref(), Some("location"));
    h.command(w, 'a');
    h.type_text(w, "~/work/sidestep/Cargo.toml\n");
    settle(&mut h);
    assert_eq!(h.program().browser(w).unwrap().location(), Some(&Loc::Folder(s.home().join("work/sidestep"))));
    assert_eq!(selected(&h, w), ["Cargo.toml"]);
    // A place that isn't there says so.
    h.command(w, 'l');
    h.command(w, 'a');
    h.type_text(w, "/nowhere/at/all\n");
    assert!(h.program().browser(w).unwrap().path_error.is_some());
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    // `--select FILE` opens a window with it selected.
    let n = h.windows().len();
    h.send(Msg::Requests(vec![Request::Reveal(s.home().join("Pictures/mark.png"))], None));
    settle(&mut h);
    let w2 = *h.windows().last().unwrap();
    assert_eq!(h.windows().len(), n + 1);
    assert_eq!(h.program().browser(w2).unwrap().selection(), vec![s.home().join("Pictures/mark.png")]);
    // Files shown together in one folder share its window; the window
    // opened last takes the launcher's token.
    let n = h.windows().len();
    let downloads = s.home().join("Downloads");
    h.send(Msg::Requests(
        vec![
            Request::Reveal(downloads.join("release-notes.pdf")),
            Request::Reveal(s.home().join("Documents/roadmap.md")),
            Request::Reveal(downloads.join("fonts.tar.gz")),
        ],
        Some("launchers-token".into()),
    ));
    settle(&mut h);
    let ws = h.windows();
    assert_eq!(ws.len(), n + 2);
    assert_eq!(h.program().browser(ws[n]).unwrap().location(), Some(&Loc::Folder(downloads)));
    assert_eq!(selected(&h, ws[n]), ["fonts.tar.gz", "release-notes.pdf"]);
    assert_eq!(selected(&h, ws[n + 1]), ["roadmap.md"]);
    assert_eq!(h.platform.activations.last().unwrap().1.as_deref(), Some("launchers-token"));
}

/// Go to Folder starts with the folder's path, a slash and the caret
/// after them, so what's typed goes on below the folder.
#[test]
fn go_to_folder_starts_below_the_folder() {
    let s = Sandbox::new("go-to-folder");
    populate(&s);
    s.dir("home/work/.cache");
    s.dir("home/work/日本 語/sub");
    let (mut h, w) = open(&s, "work", Layout::Column);
    let work = s.home().join("work");
    let field = |h: &Harness<Hako>| h.program().browser(w).unwrap().path_edit.clone();
    let here = |h: &Harness<Hako>| h.program().browser(w).unwrap().location().cloned();
    let slashed = |p: &std::path::Path| Some(format!("{}/", p.display()));

    // ❖L: the folder and one slash, nothing selected, the caret at the
    // end (⇧← from there selects the slash).
    h.command(w, 'l');
    assert_eq!(h.focused_name(w).as_deref(), Some("location"));
    assert_eq!(field(&h), slashed(&work));
    assert_eq!(h.selection(w), None);
    h.named(w, NamedKey::ArrowLeft, Modifiers::SHIFT);
    assert_eq!(h.selection(w).as_deref(), Some("/"));
    h.named(w, NamedKey::ArrowRight, Modifiers::NONE);
    // What's typed goes on below the folder: a hidden one, say.
    h.type_text(w, ".cache");
    assert_eq!(field(&h), Some(format!("{}/.cache", work.display())));
    h.type_text(w, "\n");
    settle(&mut h);
    assert_eq!(here(&h), Some(Loc::Folder(work.join(".cache"))));
    assert_eq!(field(&h), None);

    // Return on the text as it stands stays put: the columns and the
    // selection are kept, and Back has nothing new to remember.
    h.send(Msg::GoPath(w, work.clone()));
    settle(&mut h);
    h.named(w, NamedKey::Home, Modifiers::NONE);
    settle(&mut h);
    let chosen = selected(&h, w);
    assert_eq!(chosen.len(), 1);
    let b = h.program().browser(w).unwrap();
    let (columns, back, focus) = (b.columns.len(), b.back.clone(), b.focus);
    h.command(w, 'l');
    assert_eq!(field(&h), slashed(&work));
    h.type_text(w, "\n");
    settle(&mut h);
    let b = h.program().browser(w).unwrap();
    assert_eq!((b.path_edit.as_ref(), b.path_error.as_ref()), (None, None));
    assert_eq!(b.location(), Some(&Loc::Folder(work.clone())));
    assert_eq!((b.columns.len(), &b.back), (columns, &back));
    assert_eq!(selected(&h, w), chosen);
    assert_eq!(h.focused_name(w), Some(format!("col-{focus}")));

    // Escape puts the folders back, whatever was typed, and the field
    // starts at the end again however it was left. ⇧❖G opens it too,
    // though the Go menu lists the command once.
    h.command(w, 'l');
    h.type_text(w, "nowhere");
    h.named(w, NamedKey::Home, Modifiers::NONE);
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    assert_eq!(field(&h), None);
    assert!(h.find_id(w, "location").is_none());
    assert_eq!(here(&h), Some(Loc::Folder(work.clone())));
    assert_eq!(h.focused_name(w), Some(format!("col-{focus}")));
    h.key(w, Key::Character("G".into()), Modifiers::SUPER | Modifiers::SHIFT);
    assert_eq!(h.focused_name(w).as_deref(), Some("location"));
    assert_eq!(field(&h), slashed(&work));
    let bar = hako::ui::menus::menu_bar(h.program());
    let listed = bar.menus().iter().flat_map(|m| m.actions()).filter(|a| a.label == "Go to Folder…").count();
    assert_eq!(listed, 1);
    // A name with a space in it, not ASCII, and a slash typed after it.
    h.type_text(w, "日本 語/\n");
    settle(&mut h);
    let odd = work.join("日本 語");
    assert_eq!(here(&h), Some(Loc::Folder(odd.clone())));
    h.command(w, 'l');
    assert_eq!(field(&h), slashed(&odd), "one slash");
    h.type_text(w, "sub\n");
    settle(&mut h);
    assert_eq!(here(&h), Some(Loc::Folder(odd.join("sub"))));

    // The top of the disk is its one slash; the Trash and Recent have no
    // path, so the field starts empty there.
    h.send(Msg::GoPath(w, "/".into()));
    settle(&mut h);
    h.command(w, 'l');
    assert_eq!(field(&h).as_deref(), Some("/"));
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    for loc in [Loc::Trash, Loc::Recent] {
        h.send(Msg::Go(w, loc.clone()));
        settle(&mut h);
        h.command(w, 'l');
        assert_eq!(field(&h).as_deref(), Some(""), "{loc:?}");
        h.named(w, NamedKey::Escape, Modifiers::NONE);
        assert_eq!(field(&h), None);
    }
}

#[test]
fn search_finds_by_name_under_the_folder() {
    let s = Sandbox::new("search");
    populate(&s);
    let (mut h, w) = open(&s, "work", Layout::Column);
    h.command(w, 'f');
    assert_eq!(h.focused_name(w).as_deref(), Some("search"));
    h.type_text(w, "readme");
    settle(&mut h);
    let b = h.program().browser(w).unwrap();
    let results: Vec<PathBuf> = b.search.as_ref().unwrap().results.iter().map(|e| e.path.clone()).collect();
    assert_eq!(results, vec![s.home().join("work/sidestep/README.md")]);
    h.save_png(w, out("search-night.png"), 2.0);
    h.send(Msg::EndSearch(w));
    assert!(h.program().browser(w).unwrap().search.is_none());
}

#[test]
fn quick_look_and_get_info() {
    let s = Sandbox::new("info");
    populate(&s);
    let (mut h, w) = open(&s, "Documents/architecture.md", Layout::Column);
    h.key(w, Key::Character(" ".into()), Modifiers::NONE);
    settle(&mut h);
    assert!(h.program().sheets.values().any(|s| matches!(s, Sheet::QuickLook { .. })));
    assert!(h.texts(w).iter().any(|t| t.contains("Parts and processes")), "the text shows");
    h.save_png(w, out("quicklook-night.png"), 2.0);
    // ↓ goes on to the next item, in the sheet and the column.
    h.named(w, NamedKey::ArrowDown, Modifiers::NONE);
    settle(&mut h);
    assert_eq!(selected(&h, w), ["budget.csv"]);
    assert!(h.texts(w).iter().any(|t| t == "budget.csv"), "{:?}", h.texts(w));
    h.named(w, NamedKey::ArrowUp, Modifiers::NONE);
    settle(&mut h);
    assert_eq!(selected(&h, w), ["architecture.md"]);
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    assert!(h.program().sheets.is_empty());
    h.command(w, 'i');
    settle(&mut h);
    assert!(h.texts(w).iter().any(|t| t == "Markdown document"));
    h.save_png(w, out("info-night.png"), 2.0);
}

#[test]
fn quick_look_repaints_same_sized_pictures_when_paging() {
    use aizome_kit::widget::SemanticRole;

    let s = Sandbox::new("quick-look-pictures");
    let pictures = s.dir("home/Pictures");
    let red = [220, 30, 40, 255];
    let blue = [20, 60, 230, 255];
    for (name, color) in [("a.png", red), ("b.png", blue)] {
        aizome_kit::testing::write_png(&pictures.join(name), 800, 600, &color.repeat(800 * 600)).unwrap();
    }

    for layout in [Layout::Column, Layout::List, Layout::Icons] {
        let (mut h, w) = open(&s, "Pictures/a.png", layout);
        h.key(w, Key::Character(" ".into()), Modifiers::NONE);
        for (arrow, name, color) in [
            (None, "a.png", red),
            (Some(NamedKey::ArrowRight), "b.png", blue),
            (Some(NamedKey::ArrowLeft), "a.png", red),
            (Some(NamedKey::ArrowDown), "b.png", blue),
            (Some(NamedKey::ArrowUp), "a.png", red),
        ] {
            if let Some(arrow) = arrow {
                h.named(w, arrow, Modifiers::NONE);
            }
            assert_eq!(selected(&h, w), [name]);
            let path = pictures.join(name);
            assert!(
                h.program()
                    .sheets
                    .values()
                    .any(|s| { matches!(s, Sheet::QuickLook { entry, .. } if entry.path == path) })
            );
            assert!(wait_for(&mut h, |p| { p.previews.get(&path).is_some_and(|p| p.full && p.image.is_some()) }));
            let picture = h
                .semantics(w)
                .into_iter()
                .filter(|(s, _)| s.role == SemanticRole::Image)
                .map(|(_, r)| r)
                .max_by(|a, b| a.area().total_cmp(&b.area()))
                .expect("Quick Look's picture");
            let center = picture.center();
            // A real frame must repaint the picture, not just the filename.
            assert!(h.take_damage(w).iter().any(|r| r.contains(center)), "{layout:?}: {name}");
            // The second paint fills the widget's scaled-image cache. Check
            // the visible pixels as well as the selected path and caption.
            for _ in 0..2 {
                let (width, _, pixels) = h.render_rgba(w, 1.0);
                let offset = (center.y as usize * width as usize + center.x as usize) * 4;
                assert_eq!(&pixels[offset..offset + 4], &color, "{layout:?}: {name}");
            }
        }
    }
}

#[test]
fn live_updates_follow_the_disk() {
    let s = Sandbox::new("live");
    populate(&s);
    let mut opts = hako::ui::Options::sandbox(s.path());
    opts.home = s.home();
    opts.watch = true;
    let mut h = Harness::with(Hako::new(opts), appearance(ThemeChoice::Night), false);
    let w = h.window();
    settle(&mut h);
    h.send(Msg::GoPath(w, s.home().join("Documents")));
    settle(&mut h);
    std::fs::write(s.home().join("Documents/new.txt"), "fresh").unwrap();
    assert!(
        wait_for(&mut h, |p| p.browser(w).unwrap().columns[0].rows.iter().any(|e| e.display == "new.txt")),
        "a file made outside shows"
    );
    let _ = &mut h;
}

#[test]
fn the_operations_window_pauses_and_stops_jobs() {
    let s = Sandbox::new("ops");
    populate(&s);
    s.file("home/Documents/notes.txt", "already here");
    let (mut h, w) = open(&s, "work/notes.txt", Layout::Column);
    h.command(w, 'c');
    h.send(Msg::GoPath(w, s.home().join("Documents")));
    settle(&mut h);
    // The paste waits on the conflict; the operations window comes after
    // a moment.
    h.command(w, 'v');
    assert!(wait_for(&mut h, |p| p.jobs.first().is_some_and(|j| j.question.is_some())));
    h.advance(std::time::Duration::from_millis(700));
    let ops = h.program().ops_window.expect("the operations window");
    assert!(h.texts(ops).iter().any(|t| t.contains("Copying “notes.txt” to “Documents”")), "{:?}", h.texts(ops));
    assert!(h.texts(ops).iter().any(|t| t == "Waiting for an answer"));
    let id = h.program().jobs[0].id;
    h.send(Msg::PauseJob(id));
    assert!(h.program().jobs[0].paused());
    h.save_png(ops, out("operations-night.png"), 2.0);
    // Stop: the question goes, the job ends, nothing came, the window closes.
    h.send(Msg::CancelJob(id));
    settle(&mut h);
    assert!(h.program().jobs.is_empty());
    assert!(h.program().ops_window.is_none());
    assert_eq!(std::fs::read_to_string(s.home().join("Documents/notes.txt")).unwrap(), "already here");
    assert_eq!(std::fs::read_dir(s.home().join("Documents")).unwrap().count(), 4, "nothing else came");
}

#[test]
fn context_menus_offer_what_fits() {
    let s = Sandbox::new("menus");
    populate(&s);
    let (h, w) = open(&s, "Downloads/fonts.tar.gz", Layout::List);
    let labels = |m: &aizome_kit::Menu<Msg>| {
        m.spec()
            .items
            .iter()
            .filter_map(|i| match i {
                aizome_kit::menu::ItemSpec::Action(a) => Some(a.label.clone()),
                _ => None,
            })
            .collect::<Vec<String>>()
    };
    let m = h.program().item_menu(w);
    let l = labels(&m);
    for want in
        ["Open", "Get Info", "Rename…", "Duplicate", "Compress “fonts.tar.gz”", "Extract Here", "Copy", "Move to Trash"]
    {
        assert!(l.iter().any(|x| x == want), "{want} in {l:?}");
    }
}

#[test]
fn a_drag_that_waits_over_a_folder_opens_it() {
    let s = Sandbox::new("spring");
    populate(&s);
    let (mut h, w) = open(&s, "work/notes.txt", Layout::Column);
    h.render(w, 1.0);
    let from = row_at(&h, w, 1, names(&h, w, 1).iter().position(|n| n == "notes.txt").unwrap());
    let over = row_at(&h, w, 1, names(&h, w, 1).iter().position(|n| n == "sidestep").unwrap());
    h.press(w, from, PointerButton::Left, 1);
    for i in 1..=6 {
        h.move_to(w, from.lerp(over, i as f64 / 6.0));
    }
    // Waiting there opens sidestep in the next column.
    h.advance(std::time::Duration::from_millis(1000));
    settle(&mut h);
    assert_eq!(names(&h, w, 2), ["crates", "Cargo.toml", "README.md"]);
    h.render(w, 1.0);
    // Let go in it: the file goes in.
    let into = h.find_id(w, "col-2").unwrap();
    let at = Point::new(into.x0 + 80.0, into.y1 - 60.0);
    h.move_to(w, at);
    h.release(w, at, PointerButton::Left);
    settle(&mut h);
    assert!(s.home().join("work/sidestep/notes.txt").exists());
    assert!(!s.home().join("work/notes.txt").exists());
}

#[test]
fn compress_and_extract_from_the_window() {
    if hako::fsops::archive::bsdtar().is_none() {
        eprintln!("no bsdtar here: skipped");
        return;
    }
    let s = Sandbox::new("archive-ui");
    populate(&s);
    let (mut h, w) = open(&s, "Documents/architecture.md", Layout::List);
    h.key(w, Key::Named(NamedKey::End), Modifiers::SHIFT);
    assert_eq!(selected(&h, w).len(), 3);
    h.send(Msg::Compress(WindowKey::NONE, hako::fsops::archive::Format::Zip));
    settle(&mut h);
    let zip = s.home().join("Documents/Archive.zip");
    assert!(zip.is_file());
    assert_eq!(selected(&h, w), ["Archive.zip"], "the archive is selected");
    // Undo takes it to the Trash.
    h.command(w, 'z');
    settle(&mut h);
    assert!(!zip.exists());
    h.key(w, Key::Character("z".into()), Modifiers::SUPER | Modifiers::SHIFT);
    settle(&mut h);
    assert!(zip.is_file());
    // Opening an archive extracts it beside itself.
    h.send(Msg::OpenSelection(WindowKey::NONE));
    settle(&mut h);
    assert!(s.home().join("Documents/Archive/roadmap.md").is_file());
}

#[test]
fn a_drag_out_of_the_window_goes_on_as_the_desktop_s() {
    let s = Sandbox::new("drag-out");
    populate(&s);
    let (mut h, w) = open(&s, "work/notes.txt", Layout::Column);
    h.render(w, 1.0);
    let notes = s.home().join("work/notes.txt");
    let url = format!("file://{}", notes.display());
    let drag_out = |h: &mut Harness<Hako>| {
        let from = row_at(h, w, 1, names(h, w, 1).iter().position(|n| n == "notes.txt").unwrap());
        h.drag(w, from, Point::new(-40.0, from.y), 8);
        settle(h);
        h.program().outbound.clone().expect("Hako's drag went out")
    };
    let folder =
        |h: &Harness<Hako>, name: &str| row_at(h, w, 0, names(h, w, 0).iter().position(|n| n == name).unwrap());
    let (first, files) = drag_out(&mut h);
    assert_eq!(files, std::slice::from_ref(&notes));
    assert!(notes.exists(), "nothing moved");
    // Dropped nowhere, it's over: the same files dropped later come from
    // another program, and are copied.
    h.end_drag(first, DropAction::None);
    assert_eq!(h.program().outbound, None);
    assert!(h.drop(w, folder(&h, "Music"), vec![url.clone()], None));
    settle(&mut h);
    assert!(s.home().join("Music/notes.txt").exists() && notes.exists(), "copied");
    // Out again and dropped back on a Hako window, it's Hako's own: it
    // moves. The first drag's end, heard late, forgets nothing.
    let (second, _) = drag_out(&mut h);
    h.end_drag(first, DropAction::None);
    assert!(h.program().outbound.is_some());
    assert!(h.drop(w, folder(&h, "Documents"), vec![url], None));
    settle(&mut h);
    assert!(s.home().join("Documents/notes.txt").exists() && !notes.exists());
    h.end_drag(second, DropAction::Copy);
    assert_eq!(h.program().outbound, None);
}

#[test]
fn a_question_outlives_its_window() {
    let s = Sandbox::new("orphan");
    populate(&s);
    s.file("home/Documents/notes.txt", "already here");
    let (mut h, w) = open(&s, "work/notes.txt", Layout::Column);
    h.send(Msg::NewWindow);
    settle(&mut h);
    h.command(w, 'c');
    h.send(Msg::GoPath(w, s.home().join("Documents")));
    settle(&mut h);
    h.command(w, 'v');
    assert!(wait_for(&mut h, |p| p.jobs.first().is_some_and(|j| j.question.is_some())));
    h.send(Msg::CloseWindow(w));
    let p = h.program();
    let j = &p.jobs[0];
    assert_ne!(j.window, w, "asked over the other window now");
    assert!(j.sheet.is_some_and(|s| p.sheets.contains_key(&s)));
    let other = j.window;
    assert!(h.click_text(other, "Skip"));
    settle(&mut h);
    assert!(h.program().jobs.is_empty());
}

#[test]
fn command_scroll_sizes_the_icons() {
    let s = Sandbox::new("icon-size");
    for i in 0..60 {
        s.file(&format!("home/many/file-{i:02}"), "x");
    }
    let (mut h, w) = open(&s, "many", Layout::Icons);
    let col = h.program().browser(w).unwrap().focus;
    let view = h.find_id(w, &format!("col-{col}")).expect("the icons show");
    // The second item of the second line, with icons at 72 points (cells of
    // 124).
    let per_line = (view.width() / 124.0).floor() as usize;
    let cell_w = (view.width() / per_line as f64).floor();
    let at = Point::new(view.x0 + cell_w * 1.5, view.y0 + 124.0 * 1.5);

    // A key let go says what is held, and does nothing else: ❖ stays down
    // for the wheel.
    let held = Key::Named(NamedKey::ModeSwitch);
    h.key_up(w, held.clone(), Modifiers::SUPER);
    h.scroll(w, at, Vec2::new(0.0, -40.0));
    h.key_up(w, held, Modifiers::NONE);
    assert_eq!(h.program().settings.icon_size.icons, 72.0);
    h.click(w, at);
    assert_eq!(selected(&h, w), [names(&h, w, col)[per_line + 1].clone()]);

    // Without a modifier the wheel scrolls, here by a line.
    h.scroll(w, at, Vec2::new(0.0, 124.0));
    h.click(w, at);
    assert_eq!(selected(&h, w), [names(&h, w, col)[per_line * 2 + 1].clone()]);
    assert_eq!(h.program().settings.icon_size.icons, 72.0);
}

#[test]
fn open_in_terminal_starts_the_default_terminal_in_the_folder() {
    use aizome_sys::apps::{AppIndex, XdgDirs};
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new("terminal");
    populate(&s);
    let folder = s.dir("home/work/Ann's \"$HOME\"\nnotes");
    // A stand-in terminal, chosen as Settings would choose it, that writes
    // down the folder and arguments it got.
    let program = s.file(
        "term",
        "#!/bin/sh\nout=\"$(dirname \"$0\")/started\"\nprintf '%s\\0' \"$PWD\" \"$@\" > \"$out.part\"\nmv \"$out.part\" \"$out\"\n",
    );
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    s.file(
        "usr/share/applications/term.desktop",
        &format!(
            "[Desktop Entry]\nType=Application\nName=Term\nCategories=TerminalEmulator;\nExec=\"{}\" --own\nX-TerminalArgExec=--\n",
            program.display()
        ),
    );
    s.file("home/.config/xdg-terminals.list", "term.desktop\n");
    let (mut h, w) = open(&s, "work", Layout::List);
    h.send(Msg::Apps(std::sync::Arc::new(AppIndex::load_with(XdgDirs::rooted(s.path()), Default::default()))));
    h.render(w, 1.0);
    let row = h.program().browser(w).unwrap().columns.last().unwrap().rows.iter().position(|e| e.path == folder);
    let col = h.program().browser(w).unwrap().columns.len() - 1;
    let at = row_at(&h, w, col, row.expect("the folder is listed"));
    h.press(w, at, PointerButton::Right, 1);
    h.release(w, at, PointerButton::Right);
    // The menu: Open, then Open in Terminal.
    for k in [NamedKey::ArrowDown, NamedKey::ArrowDown, NamedKey::Enter] {
        h.key(w, Key::Named(k), Modifiers::default());
    }
    let started = s.path().join("started");
    assert!(wait_for(&mut h, |_| started.exists()), "the terminal started");
    let got = std::fs::read(&started).unwrap();
    assert_eq!(got, format!("{}\0--own\0", folder.display()).into_bytes());
}

#[test]
fn middle_click_opens_a_folder_in_a_new_window() {
    let s = Sandbox::new("new-window");
    populate(&s);
    let (mut h, w) = open(&s, "work", Layout::List);
    let col = h.program().browser(w).unwrap().focus;
    click_name(&mut h, w, col, "notes.txt");
    let folder = names(&h, w, col).iter().position(|n| n == "sidestep").expect("the folder is listed");
    let at = row_at(&h, w, col, folder);
    h.press(w, at, PointerButton::Middle, 1);
    h.release(w, at, PointerButton::Middle);
    settle(&mut h);
    let [first, second] = h.windows()[..] else { panic!("a second window: {:?}", h.windows()) };
    assert_eq!(first, w);
    let at_folder = |w| h.program().browser(w).unwrap().location().cloned();
    assert_eq!(at_folder(second), Some(Loc::Folder(s.home().join("work/sidestep"))));
    assert_eq!(at_folder(first), Some(Loc::Folder(s.home().join("work"))));
    assert_eq!(selected(&h, first), ["notes.txt"]);
}

/// With a file selected, a double click on the folder's own crumb (not the
/// last one then) types from that folder's path, selected whole.
#[test]
fn double_click_on_the_current_crumb_edits_the_folders_path() {
    let s = Sandbox::new("crumb-double-click");
    populate(&s);
    let (mut h, w) = open(&s, "work/notes.txt", Layout::Column);
    let field = |h: &Harness<Hako>| h.program().browser(w).unwrap().path_edit.clone();
    let work = s.home().join("work").display().to_string();
    // The path bar comes before the columns, so this is the crumb.
    let at = h.find(w, "work").unwrap().center();
    for clicks in [1, 2] {
        h.press(w, at, PointerButton::Left, clicks);
        h.release(w, at, PointerButton::Left);
    }
    assert_eq!(field(&h).as_deref(), Some(work.as_str()));
    assert_eq!(h.focused_name(w).as_deref(), Some("location"));
    // All of it is selected: typing replaces it.
    h.type_text(w, "~");
    assert_eq!(field(&h).as_deref(), Some("~"));
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    assert_eq!(field(&h), None);
}

#[test]
fn places_are_added_and_removed_leaving_the_other_bookmarks_alone() {
    let s = Sandbox::new("places");
    populate(&s);
    // A remote address, a missing folder, a line that's no address, a label
    // that isn't UTF-8, and no newline at the end.
    let mut before = b"sftp://host/srv Server\nfile:///nowhere/gone Gone\nnot an address\n".to_vec();
    before.extend_from_slice(hako::model::uri::file_uri(&s.home().join("work")).as_bytes());
    before.extend_from_slice(b" W\xffrk");
    let file = s.file("config/gtk-3.0/bookmarks", "");
    std::fs::write(&file, &before).unwrap();
    let mut opts = hako::ui::Options::sandbox(s.path());
    opts.home = s.home();
    opts.bookmarks = Some(file.clone());
    let mut h = Harness::with(Hako::new(opts), appearance(ThemeChoice::Night), false);
    let w = h.window();
    h.focus_window(w, true);
    h.send(Msg::SetLayout(w, Layout::List));
    h.send(Msg::GoPath(w, s.home().join("work")));
    settle(&mut h);
    assert!(wait_for(&mut h, |p| !p.own_places.is_empty()), "the bookmarks are read");
    // Right click at `at` and take the menu's item `n` (from 1).
    let choose = |h: &mut Harness<Hako>, at: Point, n: usize| {
        h.press(w, at, PointerButton::Right, 1);
        h.release(w, at, PointerButton::Right);
        for _ in 0..n {
            h.key(w, Key::Named(NamedKey::ArrowDown), Modifiers::default());
        }
        h.key(w, Key::Named(NamedKey::Enter), Modifiers::default());
    };
    h.render(w, 1.0);
    let col = h.program().browser(w).unwrap().focus;
    let row = names(&h, w, col).iter().position(|n| n == "sidestep").expect("the folder is listed");
    let at = row_at(&h, w, col, row);
    // Open, Open in Terminal, Open in New Window, Add to Places.
    choose(&mut h, at, 4);
    assert!(wait_for(&mut h, |p| p.own_places.len() == 2), "the folder is added");
    let mut added = before.clone();
    added.push(b'\n');
    added.extend_from_slice(hako::model::uri::file_uri(&s.home().join("work/sidestep")).as_bytes());
    assert_eq!(std::fs::read(&file).unwrap(), added);
    h.render(w, 1.0);
    // The sidebar's row: Open, Open in New Window, Open in Terminal, Copy
    // Path, Remove from Places.
    let at = h.find(w, "sidestep").expect("its row in the sidebar").center();
    choose(&mut h, at, 5);
    assert!(wait_for(&mut h, |p| p.own_places.len() == 1), "the folder is removed");
    assert_eq!(std::fs::read(&file).unwrap(), before);
    h.render(w, 1.0);
    assert!(h.find(w, "sidestep").is_none());
}

#[test]
fn a_folder_isnt_pasted_into_itself_by_way_of_a_link() {
    let s = Sandbox::new("paste-into-link");
    populate(&s);
    // Empty, so that copying it into itself could only go as deep as a path
    // can, taking no room.
    let folder = s.dir("home/work/b");
    std::os::unix::fs::symlink("b", s.home().join("work/link")).unwrap();
    let (mut h, w) = open(&s, "work", Layout::List);
    let col = h.program().browser(w).unwrap().focus;
    click_name(&mut h, w, col, "b");
    h.command(w, 'c');
    h.render(w, 1.0);
    let row = names(&h, w, col).iter().position(|n| n == "link").expect("the link is listed");
    let at = row_at(&h, w, col, row);
    h.press(w, at, PointerButton::Right, 1);
    h.release(w, at, PointerButton::Right);
    // From the foot of the menu: Delete Immediately…, Move to Trash, Copy Path,
    // Paste Into Folder.
    for k in [NamedKey::ArrowUp, NamedKey::ArrowUp, NamedKey::ArrowUp, NamedKey::ArrowUp, NamedKey::Enter] {
        h.key(w, Key::Named(k), Modifiers::default());
    }
    assert!(wait_for(&mut h, |p| p.sheets.values().any(|s| matches!(s, Sheet::Message { .. }))), "it's refused");
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0);
}

#[test]
fn deleting_for_good_refuses_what_it_must_and_takes_a_link_not_its_target() {
    let s = Sandbox::new("files-delete-for-good");
    s.file("home/disk/kept.txt", "kept");
    std::os::unix::fs::symlink(s.home().join("disk"), s.home().join("way-to-disk")).unwrap();
    let mut opts = Options::sandbox(s.path());
    // Browsing starts above the home folder, so that it can be selected.
    opts.home = s.path().to_path_buf();
    // Stands in for a disk's mount point.
    opts.trash.topdirs = Some(vec![s.home().join("disk")]);
    let mut h = Harness::with(Hako::new(opts), appearance(ThemeChoice::Night), false);
    settle(&mut h);
    let w = h.window();
    h.focus_window(w, true);
    h.send(Msg::SetLayout(w, Layout::List));
    let ask = |h: &mut Harness<Hako>, dir: PathBuf, col: usize, name: &str| {
        h.send(Msg::GoPath(w, dir));
        settle(h);
        click_name(h, w, col, name);
        h.key(w, Key::Named(NamedKey::Backspace), Modifiers::SUPER | Modifiers::ALT);
        settle(h);
    };
    let refused = [(s.path().to_path_buf(), 0, "home", "home folder"), (s.home(), 1, "disk", "disk is mounted")];
    for (dir, col, name, why) in refused {
        ask(&mut h, dir, col, name);
        assert!(h.texts(w).iter().any(|t| t.contains(why)), "refused: {:?}", h.texts(w));
        assert!(h.click_text(w, "OK"));
    }
    ask(&mut h, s.home(), 1, "way-to-disk");
    assert!(h.click_text(w, "Delete"));
    settle(&mut h);
    assert!(s.home().join("way-to-disk").symlink_metadata().is_err());
    assert!(s.home().join("disk/kept.txt").exists());
}

#[test]
fn a_read_only_template_gives_a_writable_copy_and_the_next_a_name_of_its_own() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new("new-document");
    populate(&s);
    let template = s.file("home/Templates/letter.txt", "Dear you,\n");
    std::fs::set_permissions(&template, std::fs::Permissions::from_mode(0o444)).unwrap();
    let (mut h, w) = open(&s, "Videos", Layout::List);
    assert!(wait_for(&mut h, |p| !p.templates.is_empty()), "the templates are listed");
    for name in ["letter.txt", "letter 2.txt"] {
        h.render(w, 1.0);
        let col = h.program().browser(w).unwrap().focus;
        let r = h.find_id(w, &format!("col-{col}")).unwrap();
        // Empty space: New Folder, then New Document, whose foot is the template.
        let at = Point::new(r.center().x, r.y1 - 20.0);
        h.press(w, at, PointerButton::Right, 1);
        h.release(w, at, PointerButton::Right);
        for k in [NamedKey::ArrowDown, NamedKey::ArrowDown, NamedKey::ArrowRight, NamedKey::End, NamedKey::Enter] {
            h.key(w, Key::Named(k), Modifiers::default());
        }
        let made = s.home().join("Videos").join(name);
        assert!(wait_for(&mut h, |p| p.browser(w).unwrap().rename.is_some()), "{name} is named at once");
        assert_eq!(selected(&h, w), [name]);
        assert_eq!(std::fs::read_to_string(&made).unwrap(), "Dear you,\n");
        assert_eq!(std::fs::metadata(&made).unwrap().permissions().mode() & 0o777, 0o644);
        h.named(w, NamedKey::Escape, Modifiers::NONE);
        // Nothing selected, for the next menu to be the empty space's.
        h.send(Msg::GoPath(w, s.home().join("Videos")));
        h.send(Msg::Select(w, col, Vec::new()));
        settle(&mut h);
    }
    let folder = std::fs::read_dir(s.home().join("Videos")).unwrap();
    let mut held: Vec<_> = folder.map(|e| e.unwrap().file_name()).collect();
    held.sort();
    assert_eq!(held, ["letter 2.txt", "letter.txt", "tiles.mkv"], "no part file is left");
}

/// Wait for every thumbnail asked for.
fn thumbnails_made(h: &mut Harness<Hako>) {
    settle(h);
    assert!(wait_for(h, |p| !p.thumbs_pending()), "the thumbnails are done");
}

#[test]
fn a_file_that_failed_and_then_changed_gets_a_thumbnail() {
    let s = Sandbox::new("thumb-changed");
    let pic = s.file("home/shots/arriving.png", "half a download");
    let (mut h, _) = open(&s, "shots", Layout::Icons);
    thumbnails_made(&mut h);
    assert!(!h.program().thumbs.images.contains_key(&pic));
    write_png(&pic, 64, 40);
    h.send(Msg::DirChanged(s.home().join("shots")));
    assert!(wait_for(&mut h, |p| p.thumbs.images.contains_key(&pic)), "tried again");
}

#[test]
fn thumbnails_dropped_by_leaving_a_folder_are_made_on_return() {
    let s = Sandbox::new("thumb-return");
    for i in 0..40 {
        write_png(&s.home().join(format!("shots/{i:02}.png")), 64, 40);
    }
    s.dir("home/elsewhere");
    let (mut h, w) = open(&s, "shots", Layout::Icons);
    h.send(Msg::GoPath(w, s.home().join("elsewhere")));
    thumbnails_made(&mut h);
    assert!(h.program().thumbs.images.len() < 40, "left before they were all made");
    h.send(Msg::GoPath(w, s.home().join("shots")));
    thumbnails_made(&mut h);
    assert_eq!(h.program().thumbs.images.len(), 40);
}

/// A window at `rel` of a Hako that draws thumbnails with `programs`.
fn open_with(s: &Sandbox, rel: &str, programs: Programs) -> Harness<Hako> {
    let mut opts = Options::sandbox(s.path());
    opts.home = s.home();
    opts.programs = programs;
    let mut h = Harness::with(Hako::new(opts), appearance(ThemeChoice::Night), false);
    settle(&mut h);
    let w = h.window();
    h.send(Msg::SetLayout(w, Layout::Icons));
    h.send(Msg::GoPath(w, s.home().join(rel)));
    h
}

/// Date a file a minute back: one just written is left alone a moment.
fn made_earlier(file: &std::path::Path) {
    let then = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    std::fs::File::options().write(true).open(file).unwrap().set_modified(then).unwrap();
}

#[test]
fn a_thumbnail_program_that_hangs_is_stopped() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new("thumb-hang");
    let video = s.file("home/clips/stuck.mp4", "not really");
    made_earlier(&video);
    // Starts another process, writes some of its output (its fourth
    // argument) and never ends.
    let pids = s.path().join("pids");
    let script =
        format!("#!/bin/sh\n[ \"$1\" = probe ] && exit\nsleep 60 &\necho $$ $! > {pids:?}\necho part > \"$4\"\nwait\n");
    let program = s.file("stand-in", &script);
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Another test's fork may still hold the script open for writing.
    while std::process::Command::new(&program).arg("probe").status().is_err() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let limit = std::time::Duration::from_millis(500);
    let programs = Programs { ffmpegthumbnailer: Some(program), time_limit: limit, ..Programs::none() };

    let mut h = open_with(&s, "clips", programs);
    thumbnails_made(&mut h);

    assert!(!h.program().thumbs.images.contains_key(&video));
    let cache = h.program().opts.thumbnails.clone().unwrap();
    let meta = std::fs::metadata(&video).unwrap();
    assert!(!cache.failed(&video, meta.mtime(), meta.len()), "no mark, so it's tried again");
    assert_eq!(std::fs::read_dir(&cache.root).unwrap().count(), 0, "nothing is left in the cache");
    let pids = std::fs::read_to_string(pids).expect("the program ran");
    let running =
        |pid: &str| std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| !stat.contains(") Z "));
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while pids.split_whitespace().any(running) {
        assert!(std::time::Instant::now() < until, "a process is left");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn a_video_gets_a_thumbnail() {
    let programs = Programs::from_env();
    if programs.ffmpegthumbnailer.is_none() {
        eprintln!("no ffmpegthumbnailer here: skipped");
        return;
    }
    let s = Sandbox::new("thumb-video");
    let video = s.home().join("clips/clip.mp4");
    s.dir("home/clips");
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/../../crates/aizome-media/tests/fixtures/clip.mp4");
    std::fs::copy(fixture, &video).unwrap();
    made_earlier(&video);

    let mut h = open_with(&s, "clips", programs);
    thumbnails_made(&mut h);

    assert!(h.program().thumbs.images.contains_key(&video));
}

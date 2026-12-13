//! The chooser driven as a person would, on the kit's stand-in platform,
//! in a home of its own: what it lists, what each mode answers, and what
//! it remembers.

use aizome_kit::layout::Size;
use aizome_kit::sidestep_ui::{Modifiers, NamedKey};
use aizome_kit::testing::Harness;
use aizome_portal::chooser::model::Loc;
use aizome_portal::chooser::{Chooser, Msg};
use aizome_portal::memory::Memory;
use aizome_portal::request::{Choice, Filter, Mode, Rule, bytes_of_path};
use hako::model::uri::file_uri;

mod common;
use common::*;

fn names(h: &Harness<Chooser>) -> Vec<String> {
    h.program().browser.shown.iter().map(|e| e.display.clone()).collect()
}

fn row_of(h: &Harness<Chooser>, name: &str) -> usize {
    names(h).iter().position(|n| n == name).unwrap_or_else(|| panic!("no “{name}” in {:?}", names(h)))
}

fn uris(h: &Harness<Chooser>) -> Vec<String> {
    h.program().answer.as_ref().expect("an answer").uris.clone()
}

#[test]
fn opens_over_the_app_that_asked() {
    let home = Home::new("parent");
    let h = chooser(&home, request(Mode::Open, &home.path("Documents")));
    let w = h.window();
    let opened = h.platform.windows.values().next().unwrap();
    assert_eq!(opened.spec.foreign_parent.as_deref(), Some("exported-1"));
    assert_eq!(h.title(w), "Open File");
    assert!(h.texts(w).iter().any(|t| t == "Open"));
}

#[test]
fn lists_folders_first_without_hidden_files() {
    let home = Home::new("list");
    let mut h = chooser(&home, request(Mode::Open, &home.path("Documents")));
    assert_eq!(names(&h), ["Taxes", "notes.md", "report.pdf"]);
    h.send(Msg::Hidden(true));
    assert_eq!(names(&h), ["Taxes", ".secret", "notes.md", "report.pdf"]);
}

#[test]
fn opens_a_file_and_navigates_into_folders() {
    let home = Home::new("open");
    let mut h = chooser(&home, request(Mode::Open, &home.path("")));
    // A folder activated is entered, not chosen.
    let docs = row_of(&h, "Documents");
    h.send(Msg::Activate(docs));
    settle(&mut h);
    assert_eq!(h.program().browser.loc, Loc::Folder(home.path("Documents")));
    assert!(h.program().answer.is_none());
    h.send(Msg::Select(vec![row_of(&h, "notes.md")]));
    h.send(Msg::Accept);
    assert_eq!(uris(&h), [file_uri(&home.path("Documents/notes.md"))]);
    assert!(h.program().answer.as_ref().unwrap().writable);
    assert!(h.platform.quit);
    // The next chooser starts where this one chose.
    let memory = Memory::load(&home.path(".state/file-chooser.json"));
    assert_eq!(memory.folder(""), Some(home.path("Documents")));
}

#[test]
fn back_forward_and_up() {
    let home = Home::new("history");
    let mut h = chooser(&home, request(Mode::Open, &home.path("Documents")));
    h.send(Msg::Up);
    settle(&mut h);
    assert_eq!(h.program().browser.loc, Loc::Folder(home.path("")));
    // Up selects the folder it came from.
    assert_eq!(h.program().browser.selected, vec![row_of(&h, "Documents")]);
    h.send(Msg::Back);
    settle(&mut h);
    assert_eq!(h.program().browser.loc, Loc::Folder(home.path("Documents")));
    h.send(Msg::Forward);
    settle(&mut h);
    assert_eq!(h.program().browser.loc, Loc::Folder(home.path("")));
}

#[test]
fn filters_by_pattern_and_type_and_remembers_the_choice() {
    let home = Home::new("filters");
    let images =
        Filter { name: "Images".into(), rules: vec![Rule::Glob("*.jpg".into()), Rule::Mime("image/png".into())] };
    let text = Filter { name: "Text".into(), rules: vec![Rule::Mime("text/plain".into())] };
    let mut r = request(Mode::Open, &home.path("Pictures"));
    r.filters = vec![images.clone(), text.clone()];
    r.current_filter = Some(text.clone());
    let mut h = chooser(&home, r);
    assert_eq!(names(&h), ["readme.txt"]);
    h.send(Msg::Filter(0));
    assert_eq!(names(&h), ["cat.png", "DOG.JPG"]);
    h.send(Msg::Select(vec![0]));
    h.send(Msg::Accept);
    assert_eq!(h.program().answer.as_ref().unwrap().current_filter, Some(images));
}

#[test]
fn opens_several_but_not_folders_with_them() {
    let home = Home::new("multiple");
    let mut r = request(Mode::Open, &home.path("Documents"));
    r.multiple = true;
    let mut h = chooser(&home, r);
    h.send(Msg::Select(vec![0, 1]));
    h.send(Msg::Accept);
    assert!(h.program().answer.is_none());
    assert!(h.program().browser.problem.is_some());
    h.send(Msg::Select(vec![row_of(&h, "notes.md"), row_of(&h, "report.pdf")]));
    h.send(Msg::Accept);
    assert_eq!(uris(&h), [file_uri(&home.path("Documents/notes.md")), file_uri(&home.path("Documents/report.pdf"))]);
}

#[test]
fn chooses_a_folder_or_the_one_it_is_in() {
    let home = Home::new("directory");
    let mut r = request(Mode::Open, &home.path("Documents"));
    r.directory = true;
    let mut h = chooser(&home, r);
    assert_eq!(names(&h), ["Taxes"]);
    let w = h.window();
    assert!(h.texts(w).iter().any(|t| t == "Choose"));
    h.send(Msg::Accept);
    assert_eq!(uris(&h), [file_uri(&home.path("Documents"))]);

    let mut r = request(Mode::Open, &home.path("Documents"));
    r.directory = true;
    let mut h = chooser(&home, r);
    h.send(Msg::Select(vec![0]));
    h.send(Msg::Accept);
    assert_eq!(uris(&h), [file_uri(&home.path("Documents/Taxes"))]);
}

#[test]
fn saves_a_new_file_with_the_choices() {
    let home = Home::new("save");
    let mut r = request(Mode::Save, &home.path("Documents"));
    r.current_name = Some("summary.md".into());
    r.title = "Export Summary".into();
    r.accept_label = Some("Export".into());
    r.choices = vec![
        Choice {
            id: "format".into(),
            label: "Format".into(),
            options: vec![("md".into(), "Markdown".into()), ("txt".into(), "Plain text".into())],
            default: "md".into(),
        },
        Choice { id: "toc".into(), label: "Contents".into(), options: vec![], default: "false".into() },
    ];
    let mut h = chooser(&home, r);
    let w = h.window();
    assert_eq!(h.title(w), "Export Summary");
    assert_eq!(h.focused_name(w).as_deref(), Some("chooser-name"));
    h.send(Msg::Choice(0, "txt".into()));
    h.send(Msg::Choice(1, "true".into()));
    h.named(w, NamedKey::Enter, Modifiers::default());
    let a = h.program().answer.as_ref().expect("saved");
    assert_eq!(a.uris, [file_uri(&home.path("Documents/summary.md"))]);
    assert_eq!(a.choices, [("format".into(), "txt".into()), ("toc".into(), "true".into())]);
    assert!(!a.writable);
}

#[test]
fn asks_before_replacing() {
    let home = Home::new("replace");
    let mut r = request(Mode::Save, &home.path("Documents"));
    r.current_file = Some(bytes_of_path(&home.path("Documents/notes.md")));
    let mut h = chooser(&home, r);
    // Save As: the file's own name and folder, the file selected.
    assert_eq!(h.program().browser.name, "notes.md");
    assert_eq!(h.program().browser.selected, vec![row_of(&h, "notes.md")]);
    h.send(Msg::Accept);
    let w = h.window();
    assert!(h.program().answer.is_none());
    assert!(h.texts(w).iter().any(|t| t.contains("already exists")), "{:?}", h.texts(w));
    assert!(h.click_text(w, "Replace"));
    assert_eq!(uris(&h), [file_uri(&home.path("Documents/notes.md"))]);
}

#[test]
fn a_typed_folder_is_gone_into_and_a_bad_name_is_explained() {
    let home = Home::new("typed");
    let mut h = chooser(&home, request(Mode::Save, &home.path("")));
    h.send(Msg::Name("Documents/Taxes".into()));
    h.send(Msg::Accept);
    settle(&mut h);
    assert_eq!(h.program().browser.loc, Loc::Folder(home.path("Documents/Taxes")));
    assert_eq!(h.program().browser.name, "");
    h.send(Msg::Name("nowhere/x.txt".into()));
    h.send(Msg::Accept);
    assert!(h.program().browser.problem.as_deref().is_some_and(|p| p.contains("no folder")));
    h.send(Msg::Name("~/Downloads/from-home.txt".into()));
    h.send(Msg::Accept);
    assert_eq!(uris(&h), [file_uri(&home.path("Downloads/from-home.txt"))]);
}

#[test]
fn a_new_filter_changes_the_extension() {
    let home = Home::new("extension");
    let mut r = request(Mode::Save, &home.path(""));
    r.current_name = Some("drawing.png".into());
    r.filters = vec![
        Filter { name: "PNG".into(), rules: vec![Rule::Glob("*.png".into())] },
        Filter { name: "JPEG".into(), rules: vec![Rule::Glob("*.jpg".into())] },
    ];
    let mut h = chooser(&home, r);
    h.send(Msg::Filter(1));
    assert_eq!(h.program().browser.name, "drawing.jpg");
}

#[test]
fn saves_several_files_without_overwriting() {
    let home = Home::new("save-files");
    let mut r = request(Mode::SaveFiles, &home.path("Documents"));
    r.files = vec![b"notes.md".to_vec(), b"new.txt".to_vec(), b"new.txt".to_vec()];
    let mut h = chooser(&home, r);
    h.send(Msg::Accept);
    assert_eq!(
        uris(&h),
        [
            file_uri(&home.path("Documents/notes 2.md")),
            file_uri(&home.path("Documents/new.txt")),
            file_uri(&home.path("Documents/new 2.txt")),
        ]
    );
}

#[test]
fn makes_a_folder_and_saves_in_it() {
    let home = Home::new("new-folder");
    let mut h = chooser(&home, request(Mode::Save, &home.path("")));
    h.send(Msg::NewFolder);
    h.send(Msg::SheetText("Drafts".into()));
    h.send(Msg::SheetSubmit);
    settle(&mut h);
    assert!(home.path("Drafts").is_dir());
    assert_eq!(h.program().browser.loc, Loc::Folder(home.path("Drafts")));
    // Making it again explains why not.
    h.send(Msg::Up);
    settle(&mut h);
    h.send(Msg::NewFolder);
    h.send(Msg::SheetText("Drafts".into()));
    h.send(Msg::SheetSubmit);
    assert!(h.program().sheet_problem().is_some_and(|p| p.contains("already")));
}

#[test]
fn goes_to_a_typed_folder_or_file() {
    let home = Home::new("go-to");
    let mut h = chooser(&home, request(Mode::Open, &home.path("Pictures")));
    h.send(Msg::GoTo);
    h.send(Msg::SheetText("~/Documents/report.pdf".into()));
    h.send(Msg::SheetSubmit);
    settle(&mut h);
    assert_eq!(h.program().browser.loc, Loc::Folder(home.path("Documents")));
    assert_eq!(h.program().browser.selected, vec![row_of(&h, "report.pdf")]);
    h.send(Msg::GoTo);
    h.send(Msg::SheetText("../nowhere".into()));
    h.send(Msg::SheetSubmit);
    assert!(h.program().sheet_problem().is_some());
}

#[test]
fn cancelling_answers_nothing() {
    let home = Home::new("cancel");
    let mut h = chooser(&home, request(Mode::Open, &home.path("")));
    let w = h.window();
    h.named(w, NamedKey::Escape, Modifiers::default());
    assert!(h.platform.quit);
    assert!(h.program().answer.is_none());
}

#[test]
fn an_unreadable_folder_says_so() {
    let home = Home::new("unreadable");
    let h = chooser(&home, request(Mode::Open, &home.path("")));
    let mut h = h;
    h.send(Msg::Go(Loc::Folder(home.path("gone"))));
    settle(&mut h);
    let w = h.window();
    assert!(h.texts(w).iter().any(|t| t.contains("isn't there")), "{:?}", h.texts(w));
}

#[test]
fn long_filter_name_leaves_action_buttons_usable() {
    let home = Home::new("long-filter");
    let mut r = request(Mode::Save, &home.path("Downloads"));
    r.current_name = Some("ascii.png".into());
    r.filters = vec![
        Filter {
            name: "*. here's some food for thought! This contemplative #ASCIIart adaptation of #TheThinker, the crowning element in #AugusteRodin's #GatesOfHell, was made by @littlebitspace".into(),
            rules: vec![Rule::Glob("*".into())],
        },
        Filter { name: "All Files".into(), rules: vec![Rule::Glob("*".into())] },
    ];
    let mut h = chooser(&home, r);
    let w = h.window();
    for size in [Size::new(860.0, 540.0), Size::new(560.0, 360.0)] {
        h.resize(w, size);
        let filter = h.find_id(w, "chooser-filter").expect("filter dropdown");
        let hidden = h.find(w, "Show hidden files").expect("hidden checkbox");
        let cancel = h.find(w, "Cancel").expect("cancel button");
        let save = h.find(w, "Save").expect("save button");
        assert!(
            filter.width() >= 80.0 && filter.width() <= 220.0,
            "filter took {}pt at {}pt wide",
            filter.width(),
            size.width
        );
        assert!(hidden.width() >= 100.0 && hidden.x1 <= cancel.x0, "hidden {hidden:?} cancel {cancel:?}");
        assert!(cancel.width() >= 64.0 && cancel.x1 <= save.x0, "cancel {cancel:?} save {save:?}");
        assert!(save.width() >= 64.0 && save.x1 <= size.width, "save {save:?} window {}", size.width);
    }
    // At minimum width, the capped filter dropdown remains clickable and opens its menu.
    let filter = h.find_id(w, "chooser-filter").expect("filter dropdown");
    h.click(w, filter.center());
    let popups = h.popups(w);
    assert_eq!(popups.len(), 1, "clicking capped filter dropdown did not open its menu");
    let (popup, rect) = popups[0];
    h.click_popup(popup, aizome_kit::Point::new(rect.width() / 2.0, rect.height() - 12.0));
    assert_eq!(h.program().browser.filter, Some(1));
    assert!(h.click_text(w, "Save"));
    assert_eq!(uris(&h), [file_uri(&home.path("Downloads/ascii.png"))]);
}

#[test]
fn long_filter_and_long_accept_label_keep_hidden_checkbox_usable() {
    let home = Home::new("long-filter-accept");
    let mut r = request(Mode::Save, &home.path("Downloads"));
    r.current_name = Some("ascii.png".into());
    r.accept_label = Some("Export selected files to this folder".into());
    r.filters = vec![
        Filter {
            name: "*. here's some food for thought! This contemplative #ASCIIart adaptation of #TheThinker".into(),
            rules: vec![Rule::Glob("*".into())],
        },
        Filter { name: "All Files".into(), rules: vec![Rule::Glob("*".into())] },
    ];
    let mut h = chooser(&home, r);
    let w = h.window();
    h.resize(w, Size::new(860.0, 540.0));
    let wide_hidden_w = h.find(w, "Show hidden files").expect("hidden checkbox at 860pt").width();
    h.resize(w, Size::new(560.0, 360.0));
    let filter = h.find_id(w, "chooser-filter").expect("filter dropdown");
    let hidden = h.find(w, "Show hidden files").expect("hidden checkbox");
    let cancel = h.find(w, "Cancel").expect("cancel button");
    let accept = h.find(w, "Export selected files to this folder").expect("accept button");
    assert!(filter.width() > 0.0 && filter.x1 <= hidden.x0, "filter {filter:?} hidden {hidden:?}");
    assert!(
        (hidden.width() - wide_hidden_w).abs() <= 1.0 && hidden.x1 <= cancel.x0,
        "hidden crushed from {wide_hidden_w}pt to {hidden:?} beside {cancel:?}"
    );
    assert!(cancel.x1 <= accept.x0 && accept.x1 <= 560.0, "cancel {cancel:?} accept {accept:?}");
    assert!(!h.program().browser.hidden);
    assert!(h.click_text(w, "Show hidden files"));
    assert!(h.program().browser.hidden);
}

#[test]
fn a_short_filter_leaves_room_for_the_full_accept_label() {
    let home = Home::new("short-filter");
    let label = "Export all selected files to the current directory";
    let mut r = request(Mode::Save, &home.path("Downloads"));
    r.current_name = Some("chosen.txt".into());
    r.accept_label = Some(label.into());
    r.filters = vec![Filter { name: "All".into(), rules: vec![Rule::Glob("*".into())] }];
    let mut h = chooser(&home, r);
    let w = h.window();
    let natural = h.find(w, label).unwrap().width();
    let hidden = h.find(w, "Show hidden files").unwrap();
    let cancel = h.find(w, "Cancel").unwrap();
    // Remove only the extra space before Cancel, leaving the usual 10pt gap.
    let spare = cancel.x0 - hidden.x1 - 10.0;
    h.resize(w, Size::new((h.size(w).width - spare).max(560.0), 360.0));
    assert_eq!(h.find(w, label).unwrap().width(), natural);
}

#[test]
fn an_extra_long_accept_label_leaves_the_other_controls_usable() {
    let home = Home::new("long-action");
    let label = "Save the selected files to the current directory, then return to the application";
    for filtered in [true, false] {
        let mut r = request(Mode::Save, &home.path("Downloads"));
        r.current_name = Some("chosen.txt".into());
        r.accept_label = Some(label.into());
        if filtered {
            r.filters = vec![Filter { name: "All supported file formats".into(), rules: vec![Rule::Glob("*".into())] }];
        }
        let mut h = chooser(&home, r);
        let w = h.window();
        let wide = h.find(w, label).unwrap();
        let hidden_width = h.find(w, "Show hidden files").unwrap().width();
        h.resize(w, Size::new(560.0, 360.0));
        let hidden = h.find(w, "Show hidden files").unwrap();
        let cancel = h.find(w, "Cancel").unwrap();
        let accept = h.find(w, label).unwrap();
        assert!(hidden.width() >= hidden_width && hidden.x1 <= cancel.x0, "{hidden:?} {cancel:?}");
        if filtered {
            let filter = h.find_id(w, "chooser-filter").unwrap();
            assert!(filter.width() >= 80.0 && filter.x1 <= hidden.x0, "{filter:?} {hidden:?}");
        }
        assert!(cancel.width() >= 64.0 && cancel.x1 <= accept.x0);
        assert!(accept.width() >= 64.0 && accept.x1 <= 560.0 && accept.width() < wide.width());
        let was_hidden = h.program().browser.hidden;
        assert!(h.click_text(w, "Show hidden files"));
        assert_ne!(h.program().browser.hidden, was_hidden);
        assert!(h.click_text(w, label));
        assert_eq!(uris(&h), [file_uri(&home.path("Downloads/chosen.txt"))]);
    }
}

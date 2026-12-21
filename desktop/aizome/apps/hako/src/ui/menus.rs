//! Hako's menus: the menu bar (published to the shell, or drawn in the
//! window) and the context menus of items and places.

use std::path::{Path, PathBuf};

use aizome_kit::prelude::*;

use super::app::{Hako, Msg};
use super::browser::{Browser, Loc};
use super::fileview::Layout;
use super::settings::IconSizes;
use super::view::CrumbKind;
use crate::fsops::archive::{self, Format};
use crate::fsops::names;
use crate::model::entry::SortKey;
use crate::model::places;

/// The window the menus act on: the last one the person used.
fn current(h: &Hako) -> WindowKey {
    h.owner(WindowKey::NONE)
}

pub fn menu_bar(h: &Hako) -> MenuBar<Msg> {
    // Commands go to the window with the keyboard when they're chosen;
    // what's enabled follows the one that had it last.
    let b = h.windows.get(&current(h));
    let w = WindowKey::NONE;
    let sel = b.map(|b| b.selection()).unwrap_or_default();
    let has_sel = !sel.is_empty();
    let in_trash = b.is_some_and(|b| b.search.is_none() && b.focused().is_some_and(|c| c.loc == Loc::Trash));
    let folder = b.is_some_and(|b| b.search.is_none() && b.target_folder().is_some());
    let single = sel.len() == 1;
    let archive_sel = sel.iter().any(|p| p.file_name().is_some_and(|n| archive::is_archive(&n.to_string_lossy())));
    let layout = b.map(|b| b.layout).unwrap_or(h.settings.layout);
    let item = |label: &str, msg: Msg| MenuItem::new(label, msg);

    let mut file = Menu::new("File")
        .item(item("New Window", Msg::NewWindow).shortcut(Shortcut::cmd('N')))
        .item(item("New Folder", Msg::NewFolder(w)).shortcut(Shortcut::cmd('N').shift()).enabled(folder && !in_trash))
        .submenu(new_document_menu(h, w, folder && !in_trash))
        .separator()
        .item(item("Open", Msg::OpenSelection(w)).shortcut(Shortcut::cmd('O')).enabled(has_sel));
    if let Some(open_with) = open_with_menu(h, w, &sel) {
        file = file.submenu(open_with);
    }
    let terminal = b.and_then(|b| terminal_folder(h, b));
    let can_open_terminal = terminal.is_some();
    file = file
        .item(open_in_terminal(w, terminal.unwrap_or_default()).enabled(can_open_terminal))
        .item(item("Quick Look", Msg::QuickLook(w)).enabled(has_sel))
        .item(item("Get Info", Msg::GetInfo(w)).shortcut(Shortcut::cmd('I')))
        .separator()
        .item(
            item("Rename…", Msg::StartRename(w))
                .shortcut(Shortcut::key(ShortcutKey::F(2)))
                .enabled(single && !in_trash),
        )
        .item(item("Duplicate", Msg::Duplicate(w)).shortcut(Shortcut::cmd('D')).enabled(has_sel && !in_trash))
        .item(item(&compress_label(&sel), Msg::Compress(w, Format::Zip)).enabled(has_sel && !in_trash))
        .submenu(compress_as(w, has_sel && !in_trash))
        .item(item("Extract", Msg::Extract(w)).enabled(archive_sel && !in_trash))
        .separator();
    // ❖⌫ (with ⌥ or ⇧ too) deletes back to the start of the line in a
    // field: while the location, a name, the search or a passphrase has
    // the keyboard, the key is that text's, not these items'.
    if in_trash {
        file = file
            .item(
                item("Put Back", Msg::PutBack(w))
                    .shortcut(Shortcut::cmd_key(ShortcutKey::Backspace))
                    .yields_to_text()
                    .enabled(has_sel),
            )
            .item(
                item("Delete Immediately…", Msg::AskErase(w))
                    .shortcut(Shortcut::cmd_key(ShortcutKey::Backspace).alt())
                    .yields_to_text()
                    .enabled(has_sel),
            );
    } else {
        file = file
            .item(
                item("Move to Trash", Msg::Trash(w))
                    .shortcut(Shortcut::cmd_key(ShortcutKey::Backspace))
                    .yields_to_text()
                    .enabled(has_sel),
            )
            .item(
                item("Delete Immediately…", Msg::AskDelete(w))
                    .shortcut(Shortcut::cmd_key(ShortcutKey::Backspace).alt())
                    .yields_to_text()
                    .enabled(has_sel),
            );
    }
    file = file
        .item(
            item("Empty Trash…", Msg::AskEmptyTrash(w))
                .shortcut(Shortcut::cmd_key(ShortcutKey::Backspace).shift())
                .yields_to_text()
                .enabled(!h.trash_is_empty()),
        )
        .separator()
        .item(item("Close Window", Msg::CloseWindow(w)).shortcut(Shortcut::cmd('W')));

    let undo = match h.history.undo_label() {
        Some(l) => format!("Undo {l}"),
        None => "Undo".into(),
    };
    let redo = match h.history.redo_label() {
        Some(l) => format!("Redo {l}"),
        None => "Redo".into(),
    };
    let can_paste = folder && !in_trash;
    let edit = Menu::new("Edit")
        .item(
            MenuItem::new(undo, Msg::Undo)
                .role(MenuRole::Undo)
                .shortcut(Shortcut::cmd('Z'))
                .enabled(h.history.undo_label().is_some()),
        )
        .item(
            MenuItem::new(redo, Msg::Redo)
                .role(MenuRole::Redo)
                .shortcut(Shortcut::cmd('Z').shift())
                .enabled(h.history.redo_label().is_some()),
        )
        .separator()
        .item(item("Cut", Msg::Cut(w)).role(MenuRole::Cut).shortcut(Shortcut::cmd('X')).enabled(has_sel && !in_trash))
        .item(item("Copy", Msg::Copy(w)).role(MenuRole::Copy).shortcut(Shortcut::cmd('C')).enabled(has_sel))
        .item(item("Paste", Msg::Paste(w, false)).role(MenuRole::Paste).shortcut(Shortcut::cmd('V')).enabled(can_paste))
        // A field pastes text on ⌥❖V as on ❖V.
        .item(
            item("Move Here", Msg::Paste(w, true))
                .shortcut(Shortcut::cmd('V').alt())
                .yields_to_text()
                .enabled(can_paste),
        )
        .item(item("Select All", Msg::SelectAll(w)).role(MenuRole::SelectAll).shortcut(Shortcut::cmd('A')))
        .separator()
        .item(item("Copy Path", Msg::CopyPath(w)).shortcut(Shortcut::cmd('C').alt()))
        .separator()
        .item(item("Find…", Msg::FocusSearch(w)).shortcut(Shortcut::cmd('F')));

    let shown = h.shown_layout(current(h)).unwrap_or(layout);
    let size = h.settings.icon_size.of(shown);
    let bigger = h.settings.icon_size.stepped(shown, 1) != size;
    let smaller = h.settings.icon_size.stepped(shown, -1) != size;

    let sort = h.settings.sort;
    let mut sort_menu = Menu::new("Sort By");
    for (label, key) in [
        ("Name", SortKey::Name),
        ("Size", SortKey::Size),
        ("Kind", SortKey::Kind),
        ("Date Modified", SortKey::Modified),
    ] {
        sort_menu = sort_menu.item(item(label, Msg::SortBy(key)).checked(sort.key == key));
    }
    sort_menu = sort_menu
        .separator()
        .item(item("Ascending", Msg::SortAscending(true)).checked(sort.ascending))
        .item(item("Descending", Msg::SortAscending(false)).checked(!sort.ascending))
        .separator()
        .item(item("Folders First", Msg::FoldersFirst(!sort.folders_first)).checked(sort.folders_first));
    let view = Menu::new("View")
        .item(
            item("as Columns", Msg::SetLayout(w, Layout::Column))
                .shortcut(Shortcut::cmd('1'))
                .checked(layout == Layout::Column),
        )
        .item(
            item("as List", Msg::SetLayout(w, Layout::List))
                .shortcut(Shortcut::cmd('2'))
                .checked(layout == Layout::List),
        )
        .item(
            item("as Icons", Msg::SetLayout(w, Layout::Icons))
                .shortcut(Shortcut::cmd('3'))
                .checked(layout == Layout::Icons),
        )
        .separator()
        .item(item("Bigger", Msg::IconStep(w, 1)).shortcut(Shortcut::cmd('+')).enabled(bigger))
        .item(item("Smaller", Msg::IconStep(w, -1)).shortcut(Shortcut::cmd('-')).enabled(smaller))
        .item(
            item("Default Size", Msg::DefaultIconSize(w))
                .shortcut(Shortcut::cmd('0'))
                .enabled(size != IconSizes::default().of(shown)),
        )
        .separator()
        .submenu(sort_menu)
        .item(
            item("Show Hidden Files", Msg::ToggleHidden)
                .shortcut(Shortcut::cmd('.').shift())
                .checked(h.settings.hidden),
        );

    let mut go = Menu::new("Go")
        .item(item("Back", Msg::Back(w)).shortcut(Shortcut::cmd('[')).enabled(b.is_some_and(|b| !b.back.is_empty())))
        .item(
            item("Forward", Msg::Forward(w))
                .shortcut(Shortcut::cmd(']'))
                .enabled(b.is_some_and(|b| !b.forward.is_empty())),
        )
        // ❖↑ and ❖↓ go to the ends of a field's text.
        .item(item("Enclosing Folder", Msg::Up(w)).shortcut(Shortcut::cmd_key(ShortcutKey::Up)).yields_to_text())
        .item(
            item("Open Selected", Msg::OpenSelection(w))
                .shortcut(Shortcut::cmd_key(ShortcutKey::Down))
                .yields_to_text()
                .enabled(has_sel),
        )
        .separator();
    let shortcut_for = |kind| match kind {
        crate::model::places::PlaceKind::Home => Some(Shortcut::cmd('H').shift()),
        crate::model::places::PlaceKind::Desktop => Some(Shortcut::cmd('D').shift()),
        crate::model::places::PlaceKind::Documents => Some(Shortcut::cmd('O').shift()),
        crate::model::places::PlaceKind::Downloads => Some(Shortcut::cmd('L').alt()),
        _ => None,
    };
    for p in &h.places {
        let mut i = item(&p.name, Msg::Go(w, Loc::Folder(p.path.clone()))).key(&p.path);
        if let Some(s) = shortcut_for(p.kind) {
            i = i.shortcut(s);
        }
        go = go.item(i);
    }
    if h.opts.services {
        go = go.item(item("Recent", Msg::Go(w, Loc::Recent)).shortcut(Shortcut::cmd('F').shift()));
    }
    go = go
        .item(item("Trash", Msg::Go(w, Loc::Trash)))
        .separator()
        // Listed once; ⇧❖G does it too (`view::window_key`).
        .item(item("Go to Folder…", Msg::EditPath(w, None)).shortcut(Shortcut::cmd('L')));

    MenuBar::standard(&aizome_kit::AppInfo::new(crate::APP_ID, "Hako", "Files"))
        .with_file_menu(file)
        .replace("Edit", edit)
        .insert(3, view)
        .insert(4, go)
}

fn compress_label(sel: &[PathBuf]) -> String {
    match sel {
        [one] => {
            format!("Compress “{}”", one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
        }
        [] => "Compress".into(),
        _ => format!("Compress {} Items", sel.len()),
    }
}

fn compress_as(w: WindowKey, enabled: bool) -> Menu<Msg> {
    let mut m = Menu::new("Compress As");
    for f in Format::ALL {
        m = m.item(MenuItem::new(f.label(), Msg::Compress(w, f)).enabled(enabled));
    }
    m
}

/// "New Document ▸": an empty file, then a copy of each template.
fn new_document_menu(h: &Hako, w: WindowKey, enabled: bool) -> Menu<Msg> {
    let mut m = Menu::new("New Document").item(MenuItem::new("Empty File", Msg::NewDocument(w, None)).enabled(enabled));
    if !h.templates.is_empty() {
        m = m.separator();
    }
    for t in &h.templates {
        let label = names::display(t.file_name().unwrap_or_default());
        let item = MenuItem::new(label, Msg::NewDocument(w, Some(t.clone())));
        // By path: a template can be called what another item is.
        m = m.item(item.key(t.to_string_lossy()).enabled(enabled));
    }
    m
}

/// "Open With ▸": the apps that open the selection's type, its default
/// first.
fn open_with_menu(h: &Hako, w: WindowKey, sel: &[PathBuf]) -> Option<Menu<Msg>> {
    let apps = h.apps.as_ref()?;
    let entries = h.windows.get(&h.owner(w))?.selected_entries();
    let [e] = entries.as_slice() else { return None };
    if e.is_folder() {
        return None;
    }
    let ids = apps.apps_for(&e.mime);
    let mut m = Menu::new("Open With");
    for (i, id) in ids.iter().take(12).enumerate() {
        if let Some(app) = apps.get(id) {
            let label = if i == 0 { format!("{} (default)", app.name) } else { app.name.clone() };
            m = m.item(MenuItem::new(label, Msg::OpenWith(w, sel[0].clone(), id.clone())).key(id));
        }
    }
    if ids.is_empty() {
        m = m.item(MenuItem::new("No apps open this kind", Msg::Nop).enabled(false));
    }
    Some(m)
}

/// The folder "Open in Terminal" means in `b`: the one folder selected,
/// else the folder shown. None for Recent, the Trash and what's in it.
fn terminal_folder(h: &Hako, b: &Browser) -> Option<PathBuf> {
    let searching = b.search.is_some();
    if !searching && b.focused().is_some_and(|c| matches!(c.loc, Loc::Recent | Loc::Trash)) {
        return None;
    }
    let dir = match b.selected_entries().as_slice() {
        [one] if one.is_folder() => one.path.clone(),
        _ if searching => return None,
        _ => b.target_folder()?.to_path_buf(),
    };
    Some(dir).filter(|d| !h.opts.trash.names_a_can(d))
}

fn open_in_terminal(w: WindowKey, dir: PathBuf) -> MenuItem<Msg> {
    MenuItem::new("Open in Terminal", Msg::OpenTerminal(w, dir))
}

fn open_in_new_window(loc: Loc) -> MenuItem<Msg> {
    MenuItem::new("Open in New Window", Msg::OpenInNewWindow(loc))
}

/// The menu of a crumb in window `w`'s path bar, if it has one: it acts on
/// the crumb's own path, not on the selection.
pub(super) fn crumb_menu(h: &Hako, w: WindowKey, kind: &CrumbKind) -> Option<Menu<Msg>> {
    let copy = |p: &Path| MenuItem::new("Copy Path", Msg::CopyPathOf(p.to_path_buf()));
    let edit = |p: &Path| MenuItem::new("Edit Path", Msg::EditPath(w, Some(p.to_path_buf())));
    let m = Menu::new("");
    Some(match kind {
        CrumbKind::Folder(p) => {
            let mut m = m.item(copy(p));
            if !h.opts.trash.names_a_can(p) {
                m = m.item(open_in_terminal(w, p.clone()));
            }
            m.item(open_in_new_window(Loc::Folder(p.clone()))).item(edit(p))
        }
        CrumbKind::File(p) => m.item(copy(p)).item(edit(p)),
        CrumbKind::Trash => m.item(open_in_new_window(Loc::Trash)),
        CrumbKind::Recent => return None,
    })
}

/// A row of the sidebar, as its menu needs to know it.
#[derive(Clone, Debug)]
pub enum SideRow {
    /// A place, a mounted disk, Recent or the Trash.
    Place(Loc),
    /// A folder the person added.
    Own(PathBuf),
    /// A volume that isn't mounted, by its block device.
    Volume(String),
}

/// The menu of a row of window `w`'s sidebar.
pub(super) fn place_menu(h: &Hako, w: WindowKey, row: &SideRow) -> Menu<Msg> {
    let m = Menu::new("");
    let loc = match row {
        SideRow::Place(loc) => loc.clone(),
        SideRow::Own(p) => Loc::Folder(p.clone()),
        SideRow::Volume(block) => {
            let idle = !h.mounting.contains(block);
            return m
                .item(MenuItem::new("Open", Msg::Mount(block.clone())).enabled(idle))
                .item(MenuItem::new("Open in New Window", Msg::MountInNewWindow(block.clone())).enabled(idle));
        }
    };
    let mut m = m.item(MenuItem::new("Open", Msg::Go(w, loc.clone()))).item(open_in_new_window(loc.clone()));
    if let Loc::Folder(p) = loc {
        m = m.item(open_in_terminal(w, p.clone())).item(MenuItem::new("Copy Path", Msg::CopyPathOf(p)));
    }
    if let SideRow::Own(p) = row {
        m = m.separator().item(MenuItem::new("Remove from Places", Msg::RemovePlace(w, p.clone())));
    }
    m
}

/// Whether `folder` can be added to the sidebar: not there already, and not
/// in the Trash.
fn can_add_place(h: &Hako, folder: &Path) -> bool {
    h.opts.bookmarks.is_some()
        && !h.opts.trash.names_a_can(folder)
        && places::kind_of(folder, &h.places).is_none()
        && places::kind_of(folder, &h.own_places).is_none()
}

/// The menu of what's selected in window `w` (or of where it is, if
/// nothing is).
pub fn item_menu(h: &Hako, w: WindowKey) -> Menu<Msg> {
    let Some(b) = h.windows.get(&w) else { return Menu::new("") };
    let sel = b.selection();
    let entries = b.selected_entries();
    let in_trash = b.search.is_none() && b.focused().is_some_and(|c| c.loc == Loc::Trash);
    let elsewhere = b.search.is_some() || b.focused().is_some_and(|c| c.loc == Loc::Recent);
    let mut m = Menu::new("");
    if sel.is_empty() {
        let folder = b.target_folder().is_some() && !in_trash;
        m = m
            .item(MenuItem::new("New Folder", Msg::NewFolder(w)).enabled(folder))
            .submenu(new_document_menu(h, w, folder))
            .item(MenuItem::new("Paste", Msg::Paste(w, false)).enabled(folder))
            .separator();
        if let Some(dir) = terminal_folder(h, b) {
            m = m.item(open_in_terminal(w, dir)).separator();
        }
        m = m
            .item(MenuItem::new("Get Info", Msg::GetInfo(w)))
            .item(MenuItem::new("Show Hidden Files", Msg::ToggleHidden).checked(h.settings.hidden));
        if in_trash {
            m = m.separator().item(MenuItem::new("Empty Trash…", Msg::AskEmptyTrash(w)).enabled(!h.trash_is_empty()));
        }
        return m;
    }
    m = m.item(MenuItem::new("Open", Msg::OpenSelection(w)));
    if let Some(ow) = open_with_menu(h, w, &sel) {
        m = m.submenu(ow);
    }
    if let [one] = entries.as_slice()
        && one.is_folder()
    {
        if let Some(dir) = terminal_folder(h, b) {
            m = m.item(open_in_terminal(w, dir));
        }
        if !in_trash {
            m = m.item(open_in_new_window(Loc::Folder(one.path.clone())));
            if can_add_place(h, &one.path) {
                m = m.item(MenuItem::new("Add to Places", Msg::AddPlace(w, one.path.clone())));
            }
        }
    }
    if elsewhere && let [one] = sel.as_slice() {
        m = m.item(MenuItem::new("Show in Enclosing Folder", Msg::ShowInFolder(w, one.clone())));
    }
    m = m
        .separator()
        .item(MenuItem::new("Get Info", Msg::GetInfo(w)))
        .item(MenuItem::new("Quick Look", Msg::QuickLook(w)));
    if in_trash {
        return m
            .separator()
            .item(MenuItem::new("Put Back", Msg::PutBack(w)))
            .item(MenuItem::new("Delete Immediately…", Msg::AskErase(w)))
            .separator()
            .item(MenuItem::new("Empty Trash…", Msg::AskEmptyTrash(w)));
    }
    m = m
        .item(MenuItem::new("Rename…", Msg::StartRename(w)).enabled(sel.len() == 1 && !elsewhere))
        .item(MenuItem::new("Duplicate", Msg::Duplicate(w)))
        .item(MenuItem::new(compress_label(&sel), Msg::Compress(w, Format::Zip)))
        .submenu(compress_as(w, true));
    if entries.iter().any(|e| archive::is_archive(&e.display)) {
        m = m.item(MenuItem::new("Extract Here", Msg::Extract(w)));
    }
    m = m.separator().item(MenuItem::new("Cut", Msg::Cut(w))).item(MenuItem::new("Copy", Msg::Copy(w)));
    if let [one] = entries.as_slice()
        && one.is_folder()
    {
        let into = Msg::PasteInto(w, one.path.clone());
        m = m.item(MenuItem::new("Paste Into Folder", into).enabled(h.focused_folder(w).is_some()));
    }
    m.item(MenuItem::new("Copy Path", Msg::CopyPath(w)))
        .separator()
        .item(MenuItem::new("Move to Trash", Msg::Trash(w)))
        .item(MenuItem::new("Delete Immediately…", Msg::AskDelete(w)))
}

impl Hako {
    pub fn item_menu(&self, w: WindowKey) -> Menu<Msg> {
        item_menu(self, w)
    }
}

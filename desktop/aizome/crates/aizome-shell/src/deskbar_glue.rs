//! The Deskbar's part of the shell: its model from the window model, the
//! notifications and the Shelf; its surface; what its rows do.

use aizome_config::DeskbarSide;
use aizome_ipc::{Request, WindowId};
use aizome_kit::prelude::*;
use aizome_kit::{Anchors, KeyboardInteractivity, Layer, LayerOptions, Margins, MenuStyle};

use crate::actions::Action;
use crate::apps::catalog;
use crate::deskbar::{AppRow, DeskbarModel, DeskbarMsg, Moving, NoteCard, ShelfRow, WindowRow};
use crate::look::Hue;
use crate::menus::model::{Entry, Menu as ShellMenu};
use crate::shelf::ShelfItem;
use crate::shell::{Msg, Shell, Surface, at_point, layer};
use crate::widgets::drawn::DragPhase;

/// Transient visibility never writes the user's persistent fold preference.
#[derive(Default)]
pub(crate) struct Visibility {
    pub revealed: bool,
    pub inside: bool,
    pub control_inside: bool,
    pub menu: Option<u64>,
    pub dragging: Option<DragTarget>,
    /// The platform owns this drag until drop or cancellation, even if its
    /// Shelf row disappears or stops receiving pointer events.
    pub native_drag: Option<DragId>,
    pub generation: u64,
}

pub(crate) enum DragTarget {
    App(String),
    Window(WindowId),
}

/// The edge across the screen from `side`.
fn other_side(side: DeskbarSide) -> DeskbarSide {
    match side {
        DeskbarSide::Left => DeskbarSide::Right,
        DeskbarSide::Right => DeskbarSide::Left,
    }
}

impl Shell {
    pub fn deskbar_visible(&self) -> bool {
        !self.deskbar_cfg.collapsed && (!self.deskbar_cfg.auto_hide || self.deskbar_visibility.revealed)
    }

    pub(crate) fn deskbar_hover(&mut self, control: bool, inside: bool, cx: &mut Cx<Msg>) {
        let v = &mut self.deskbar_visibility;
        if control {
            v.control_inside = inside;
        } else {
            v.inside = inside;
        }
        v.generation = v.generation.wrapping_add(1);
        if self.deskbar_cfg.auto_hide && !self.deskbar_cfg.collapsed {
            if inside {
                v.revealed = true;
            } else {
                self.arm_deskbar_hide(cx);
            }
        }
    }

    pub(crate) fn arm_deskbar_hide(&mut self, cx: &mut Cx<Msg>) {
        let v = &mut self.deskbar_visibility;
        if self.deskbar_cfg.auto_hide && v.revealed && !v.inside && !v.control_inside && v.menu.is_none() {
            v.generation = v.generation.wrapping_add(1);
            cx.after(std::time::Duration::from_millis(350), Msg::Deskbar(DeskbarMsg::AutoHide(v.generation)));
        }
    }

    fn deskbar_menu_style(&mut self) -> MenuStyle<Msg> {
        self.serial = self.serial.wrapping_add(1);
        self.deskbar_visibility.menu = Some(self.serial);
        MenuStyle::at_point().on_closed(Msg::Deskbar(DeskbarMsg::MenuClosed(self.serial)))
    }

    /// An app's name, glyph and colour, as the Deskbar shows it.
    pub fn app_look(&self, app_id: &str) -> (String, Icon, Hue) {
        let index = self.apps.as_deref();
        let hello = self
            .registry
            .apps()
            .find(|a| crate::apps::same_app_identity(&a.app_id, app_id, index))
            .map(|a| a.name.clone());
        let name = catalog::display_name(index, hello.as_deref(), app_id);
        let (glyph, hue) = catalog::glyph_for(app_id).unwrap_or_else(|| {
            let cats = index.and_then(|i| i.match_window(app_id)).map(|a| a.categories.clone()).unwrap_or_default();
            (catalog::glyph_by_category(&cats), Hue::Text2)
        });
        (name, glyph, hue)
    }

    /// The Deskbar's face width, as `[deskbar] width` asks (in range, and
    /// within its share of the main display: the setting stays as it is, so
    /// a wider display gives it back).
    pub fn deskbar_width(&self) -> f64 {
        crate::deskbar::fit_width(self.deskbar_cfg.width, self.deskbar_most())
    }

    /// The widest the Deskbar is on the main display.
    pub fn deskbar_most(&self) -> f64 {
        crate::deskbar::most_width(self.primary().map_or(f64::INFINITY, |s| s.output.frame.width()))
    }

    /// The width an edge drag under way would give the Deskbar, shown over
    /// it until the drag ends.
    pub fn deskbar_preview_width(&self) -> Option<f64> {
        self.deskbar_preview.map(|(_, w)| w)
    }

    /// The width the bar's systray header keeps: the full Deskbar's when it
    /// hangs under it at the right, so their left edges line up.
    pub fn header_width(&self) -> f64 {
        let w = self.deskbar_width();
        match self.deskbar_cfg.side {
            DeskbarSide::Right if crate::deskbar::density(w) == crate::deskbar::Density::Full => w,
            _ => crate::menubar::HEADER,
        }
    }

    /// Whether an app's windows show folded under it.
    pub fn is_folded(&self, app_id: &str, windows: usize, focused: bool) -> bool {
        let entry = self.folded.get(app_id).copied().or_else(|| {
            let index = self.apps.as_deref()?;
            self.folded.iter().find(|(k, _)| crate::apps::same_app_identity(k, app_id, Some(index))).map(|(_, &v)| v)
        });
        match entry {
            Some(f) => f,
            None => windows >= 3 && !focused,
        }
    }

    pub fn deskbar_model(&self) -> DeskbarModel {
        let index = self.apps.as_deref();
        let mut apps: Vec<AppRow> = self
            .wm
            .deskbar(&self.deskbar_cfg.pinned, index)
            .into_iter()
            .map(|a| {
                let (name, glyph, hue) = self.app_look(&a.app_id);
                let folded = self.is_folded(&a.app_id, a.windows.len(), a.focused);
                AppRow {
                    image: self.icons.get(&a.app_id).cloned().flatten().map(crate::look::Pic),
                    name,
                    glyph,
                    hue,
                    folded,
                    focused: a.focused,
                    windows: a
                        .windows
                        .into_iter()
                        .map(|w| WindowRow {
                            id: w.id,
                            title: w.title,
                            focused: w.focused,
                            note: w.note,
                            urgent: w.urgent,
                        })
                        .collect(),
                    unread: 0,
                    cards: Vec::new(),
                    app_id: a.app_id,
                }
            })
            .collect();
        // Unread notifications under their app (apps not running get a row).
        let mut note_apps: Vec<String> = Vec::new();
        for app in self.notes.apps_with_unread() {
            let id = crate::apps::canonical_app_id(&app, index).to_owned();
            if !note_apps.contains(&id) {
                note_apps.push(id);
            }
        }
        for app in note_apps {
            let unread: Vec<&crate::notifications::store::Notification> = self
                .notes
                .list
                .iter()
                .rev()
                .filter(|n| {
                    !n.read && (n.filed_under == app || crate::apps::same_app_identity(&n.filed_under, &app, index))
                })
                .collect();
            let row = if let Some(pos) =
                apps.iter().position(|a| a.app_id == app || crate::apps::same_app_identity(&a.app_id, &app, index))
            {
                &mut apps[pos]
            } else {
                let (name, glyph, hue) = self.app_look(&app);
                let name = unread.first().map(|n| n.app_name.clone()).filter(|n| !n.is_empty()).unwrap_or(name);
                apps.push(AppRow {
                    app_id: app.clone(),
                    name,
                    glyph,
                    hue,
                    image: self.icons.get(&app).cloned().flatten().map(crate::look::Pic),
                    windows: vec![],
                    folded: true,
                    focused: false,
                    unread: 0,
                    cards: vec![],
                });
                apps.last_mut().unwrap()
            };
            row.unread = unread.len();
            let all = self.notes_open.iter().any(|a| crate::apps::same_app_identity(a, &row.app_id, index));
            row.cards = unread
                .iter()
                .take(if all { 8 } else { 1 })
                .map(|n| NoteCard {
                    id: n.id,
                    summary: n.summary.clone(),
                    body: n.body.clone(),
                    buttons: n.buttons().cloned().collect(),
                })
                .collect();
        }
        // Unlisted apps retain their normal pinned/launch order; explicit
        // ordering never manufactures a row for an app that has gone away.
        let mut order_rank: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::with_capacity(self.deskbar_cfg.order.len());
        for (pos, id) in self.deskbar_cfg.order.iter().enumerate() {
            order_rank.entry(crate::apps::canonical_app_id(id, index)).or_insert(pos);
        }
        apps.sort_by_key(|a| {
            order_rank.get(crate::apps::canonical_app_id(&a.app_id, index)).copied().unwrap_or(usize::MAX)
        });
        let shelf = self
            .shelf
            .items
            .iter()
            .map(|i| {
                let (glyph, hue) = i.glyph();
                ShelfRow {
                    label: i.label(),
                    glyph,
                    hue,
                    dim: matches!(i, ShelfItem::Text { .. }),
                    uri: i.as_uri(&self.shelf.dir),
                    drag_text: i.as_text(&self.shelf.dir),
                }
            })
            .collect();
        DeskbarModel {
            apps,
            shelf,
            hide_shelf: !self.deskbar_cfg.show_shelf,
            max_height: self.primary().map(|s| (s.output.frame.height() - crate::menubar::HEIGHT).max(1.0)),
            side: self.deskbar_cfg.side,
            width: self.deskbar_width(),
            moving: match self.deskbar_landing {
                None => Moving::No,
                Some((_, false)) => Moving::Held,
                Some((_, true)) => Moving::Leaving,
            },
            icon_rev: self.icon_rev,
        }
    }

    /// Whether a new shell's Deskbar has replaced this one's where it
    /// would open, on the main display (a restart, see
    /// `deskbar_replaced_on`). It opens on another display as ever: when
    /// the one it was closed on has gone, the compositor closed it for
    /// that, and no shell's replaced it.
    fn deskbar_replaced(&self) -> bool {
        self.deskbar_replaced_on.is_some() && self.deskbar_replaced_on == self.primary().map(|s| s.output.id)
    }

    /// Open, size or close the Deskbar to match the settings and its
    /// content.
    pub fn sync_deskbar(&mut self, cx: &mut Cx<Msg>) {
        // A row removed during a drag cannot deliver its release. Drop its
        // visibility hold when the source disappears from the current view.
        if let Some(drag) = &self.deskbar_visibility.dragging {
            let model = self.deskbar_model();
            let present = match drag {
                // Match exact widget key: if `Msg::Apps` re-keyed the row from
                // an alias to its canonical desktop ID, the original widget is
                // gone and cannot deliver `DragPhase::End`.
                DragTarget::App(id) => model.apps.iter().any(|a| a.app_id == *id),
                DragTarget::Window(id) => model.apps.iter().any(|a| !a.folded && a.windows.iter().any(|w| w.id == *id)),
            };
            if !present {
                self.deskbar_visibility.dragging = None;
                self.deskbar_drag = None;
                self.arm_deskbar_hide(cx);
            }
        }
        // The main display changed, or the Deskbar's kind or edge did: it
        // opens again, there (and the compositor refits windows the way it
        // does for any Deskbar arriving).
        let moved = self.deskbar_output.is_some() && self.deskbar_output != self.primary().map(|s| s.output.id);
        let mut reopened = false;
        if (moved || self.deskbar_transient != self.deskbar_cfg.auto_hide || self.deskbar_side != self.deskbar_cfg.side)
            && let Some(k) = self.deskbar.take()
        {
            reopened = true;
            cx.close_window(k);
            self.surfaces.remove(&k);
            self.deskbar_size = None;
            self.end_deskbar_drags(cx);
            self.deskbar_visibility.inside = false;
            self.deskbar_visibility.dragging = None;
            self.deskbar_visibility.native_drag = None;
            self.deskbar_visibility.menu = None;
            self.deskbar_drag = None;
        }
        let want = self.deskbar_visible() && !self.screens.is_empty();
        match (want, self.deskbar) {
            (false, Some(k)) => {
                cx.close_window(k);
                self.surfaces.remove(&k);
                self.deskbar = None;
                self.deskbar_size = None;
                self.end_deskbar_drags(cx);
                self.deskbar_visibility.inside = false;
                self.deskbar_visibility.menu = None;
                self.deskbar_visibility.dragging = None;
                self.deskbar_visibility.native_drag = None;
                self.deskbar_drag = None;
            }
            // Replaced there by a new shell's (a restart): the compositor
            // closed this one's for it, and it isn't opened there again.
            (true, None) if self.deskbar_replaced() => {}
            (true, None) => {
                let Some(output) = self.primary().map(|s| s.output.id) else { return };
                let model = self.deskbar_model();
                let size = crate::deskbar::size(&model);
                // A transient reveal overlays apps; only a persistent Deskbar
                // participates in the compositor's automatic window layout.
                let namespace = if self.deskbar_cfg.auto_hide { "aizome-deskbar-transient" } else { "aizome-deskbar" };
                let side = match self.deskbar_cfg.side {
                    DeskbarSide::Right => Anchors::RIGHT,
                    DeskbarSide::Left => Anchors::LEFT,
                };
                let opts = LayerOptions::new(Layer::Top, namespace)
                    .anchors(Anchors::TOP | side)
                    // Placed by its margin from the output's top, whatever others'
                    // zones (the bar's) say.
                    .exclusive_zone(-1)
                    .margins(Margins::new(crate::menubar::HEIGHT as i32, 0, 0, 0))
                    .keyboard(KeyboardInteractivity::OnDemand)
                    .output(output);
                let k = cx.open_window(layer(opts, size.width, size.height, "Deskbar"));
                cx.set_input_region(k, Some(crate::deskbar::input_region(&model)));
                self.surfaces.insert(k, Surface::Deskbar);
                self.deskbar = Some(k);
                self.deskbar_size = Some(size);
                self.deskbar_transient = self.deskbar_cfg.auto_hide;
                self.deskbar_output = Some(output);
                self.deskbar_side = self.deskbar_cfg.side;
                // Revealed and moved away from the pointer (the old surface
                // can't say it left): hide unless the pointer comes in.
                if reopened {
                    self.arm_deskbar_hide(cx);
                }
            }
            (true, Some(k)) => {
                let model = self.deskbar_model();
                let size = crate::deskbar::size(&model);
                if self.deskbar_size != Some(size) {
                    cx.set_layer_size(k, size);
                    cx.set_input_region(k, Some(crate::deskbar::input_region(&model)));
                    self.deskbar_size = Some(size);
                }
            }
            (false, None) => {}
        }
    }

    pub fn deskbar_msg(&mut self, m: DeskbarMsg, cx: &mut Cx<Msg>) {
        match m {
            DeskbarMsg::FocusApp(app_id) => {
                // A row that's there for its notifications alone (no
                // window, and no app this system knows: the shell's own
                // "Screenshot" and "Aizome") has nothing to launch, and
                // trying only files another notification under it. It shows
                // them instead, as its count does.
                let index = self.apps.as_deref();
                let window = self.wm.app_window_to_activate(&app_id, index).is_some();
                let known = index.is_some_and(|i| i.match_window_identity(&app_id).is_some());
                let has_unread = self
                    .notes
                    .list
                    .iter()
                    .any(|n| !n.read && crate::apps::same_app_identity(&n.filed_under, &app_id, index));
                if !window && !known && has_unread {
                    self.deskbar_msg(DeskbarMsg::ShowNotes(app_id), cx);
                } else {
                    self.run(Action::FocusApp { app_id }, cx);
                }
            }
            DeskbarMsg::AppMenu(app_id, at) => {
                let Some(k) = self.deskbar else { return };
                let index = self.apps.as_deref();
                let running = self.wm.app_window_to_activate(&app_id, index).is_some();
                let pinned = self.deskbar_cfg.pinned.iter().any(|p| crate::apps::same_app_identity(p, &app_id, index));
                let apps = self.deskbar_model().apps;
                let position =
                    apps.iter().position(|a| crate::apps::same_app_identity(&a.app_id, &app_id, index)).unwrap_or(0);
                let menu = ShellMenu::new(
                    self.app_look(&app_id).0,
                    vec![
                        Entry::action("New Window", Action::NewWindow { app_id: app_id.clone() }),
                        Entry::action("Hide", Action::HideApp { app_id: app_id.clone() }).enabled(running),
                        Entry::action("Quit", Action::QuitApp { app_id: app_id.clone() }).enabled(running),
                        Entry::separator(),
                        Entry::action("Keep in Deskbar", Action::Pin { app_id: app_id.clone(), on: !pinned })
                            .checked(pinned),
                        Entry::separator(),
                        Entry::action("Move Up", Action::MoveDeskbarApp { app_id: app_id.clone(), down: false })
                            .enabled(position > 0),
                        Entry::action("Move Down", Action::MoveDeskbarApp { app_id: app_id.clone(), down: true })
                            .enabled(position + 1 < apps.len()),
                    ],
                );
                let style = self.deskbar_menu_style();
                self.show_menu(k, at_point(at), &menu, style, cx);
            }
            DeskbarMsg::AppDrag(app, center, phase) => match phase {
                DragPhase::Start(at) => {
                    self.deskbar_visibility.dragging = Some(DragTarget::App(app.clone()));
                    self.deskbar_drag = Some((app, at));
                }
                DragPhase::Move(_) => {}
                DragPhase::End(_) | DragPhase::Cancel => {
                    self.deskbar_visibility.dragging = None;
                    if let Some((source, from)) = self.deskbar_drag.take()
                        && let DragPhase::End(at) = phase
                        && source == app
                        && (0.0..self.deskbar_width()).contains(&at.x)
                    {
                        let model = self.deskbar_model();
                        let before = model.insertion_at(center + at.y - from.y);
                        self.reorder_deskbar_app(&app, before);
                    }
                    self.arm_deskbar_hide(cx);
                }
            },
            DeskbarMsg::Fold(app_id) => {
                let index = self.apps.as_deref();
                let model_folded = self
                    .deskbar_model()
                    .apps
                    .iter()
                    .find(|a| crate::apps::same_app_identity(&a.app_id, &app_id, index))
                    .map(|a| a.folded)
                    .unwrap_or(false);
                self.folded.retain(|k, _| !crate::apps::same_app_identity(k, &app_id, index));
                self.folded.insert(crate::apps::canonical_app_id(&app_id, index).to_owned(), !model_folded);
            }
            DeskbarMsg::FocusWindow(id) => self.ipc.send(Request::Focus { id }),
            DeskbarMsg::CloseWindow(id) => self.ipc.send(Request::Close { id: Some(id) }),
            DeskbarMsg::WindowDrag(id, phase) => {
                if matches!(phase, DragPhase::Start(_)) {
                    self.deskbar_visibility.dragging = Some(DragTarget::Window(id));
                }
                if matches!(phase, DragPhase::End(_) | DragPhase::Cancel) {
                    self.deskbar_visibility.dragging = None;
                    self.arm_deskbar_hide(cx);
                }
                if let DragPhase::End(p) = phase
                    && let Some(desk) = self.desk_at_deskbar_point(p)
                {
                    self.ipc.send(Request::MoveToDesk {
                        id: Some(id),
                        desk: aizome_ipc::DeskSel::Index(desk),
                        follow: false,
                    });
                }
            }
            DeskbarMsg::OpenNote(id) => self.open_note(id, cx),
            DeskbarMsg::DismissNote(id) => self.dismiss_note(id),
            DeskbarMsg::NoteAction(id, key) => self.note_action(id, &key),
            DeskbarMsg::ShowNotes(app) => {
                let index = self.apps.as_deref();
                if self.notes_open.iter().any(|a| crate::apps::same_app_identity(a, &app, index)) {
                    self.notes_open.retain(|a| !crate::apps::same_app_identity(a, &app, index));
                    for n in &mut self.notes.list {
                        if crate::apps::same_app_identity(&n.filed_under, &app, index) {
                            n.read = true;
                        }
                    }
                } else {
                    self.notes_open.push(crate::apps::canonical_app_id(&app, index).to_owned());
                }
            }
            DeskbarMsg::ShelfOpen(i) => {
                if let Some(item) = self.shelf.items.get(i).cloned() {
                    self.open_shelf_item(&item, cx);
                }
            }
            DeskbarMsg::ShelfMenu(i, at) => {
                let Some(k) = self.deskbar else { return };
                let Some(item) = self.shelf.items.get(i) else { return };
                let text = item.as_text(&self.shelf.dir);
                let open = match item.target(&self.shelf.dir) {
                    Some(path) => Action::Open { path },
                    None => match item {
                        ShelfItem::Link { url } => Action::OpenUrl { url: url.clone() },
                        _ => Action::None,
                    },
                };
                let menu = ShellMenu::new(
                    item.label(),
                    vec![
                        Entry::action("Open", open.clone()).enabled(open != Action::None),
                        Entry::action("Copy", Action::Copy { text }),
                        Entry::separator(),
                        Entry::action("Remove", Action::ShelfRemove { index: i }),
                    ],
                );
                let style = self.deskbar_menu_style();
                self.show_menu(k, at_point(at), &menu, style, cx);
            }
            DeskbarMsg::Park(urls, text) => {
                for u in &urls {
                    if let Some(item) = ShelfItem::from_uri(u) {
                        self.shelf.park(item);
                    }
                }
                if urls.is_empty()
                    && let Some(t) = text
                {
                    self.shelf.park(ShelfItem::from_text(&t));
                }
                self.save_shelf();
            }
            DeskbarMsg::AutoHide(generation) => {
                let v = &mut self.deskbar_visibility;
                if self.deskbar_cfg.auto_hide
                    && generation == v.generation
                    && !v.inside
                    && !v.control_inside
                    && v.menu.is_none()
                    && v.dragging.is_none()
                    && v.native_drag.is_none()
                {
                    v.revealed = false;
                }
            }
            DeskbarMsg::MenuClosed(serial) => {
                if self.deskbar_visibility.menu == Some(serial) {
                    self.deskbar_visibility.menu = None;
                    self.arm_deskbar_hide(cx);
                }
            }
            DeskbarMsg::Grip(phase) => {
                // Let go over the other half of the main display, the
                // Deskbar moves to its edge. Until then, where it would go
                // shows there, lit once letting go would take it.
                let Some((left, screen)) = self.deskbar_left() else { return };
                let side = |p: Point| if left + p.x < screen / 2.0 { DeskbarSide::Left } else { DeskbarSide::Right };
                match phase {
                    DragPhase::Cancel => self.end_deskbar_move(cx),
                    DragPhase::Start(p) => self.show_deskbar_landing(side(p) != self.deskbar_cfg.side, cx),
                    // Only the drag under way: one that ended early (the
                    // pointer went, the screen locked) takes nothing.
                    DragPhase::Move(p) => {
                        if let Some((_, shown)) = &mut self.deskbar_landing {
                            *shown = side(p) != self.deskbar_cfg.side;
                        }
                    }
                    DragPhase::End(p) => {
                        let side = side(p);
                        let live = self.deskbar_landing.is_some();
                        self.end_deskbar_move(cx);
                        if live && side != self.deskbar_cfg.side {
                            self.run(Action::PlaceDeskbar { side: Some(side), width: None }, cx);
                        }
                    }
                }
            }
            DeskbarMsg::Edge(phase) => {
                // By how far the pointer has gone since the press, in the
                // surface's coordinates, which hold still: the Deskbar keeps
                // its size until it's let go, and the width shows over it
                // meanwhile.
                let p = match phase {
                    DragPhase::Cancel => return self.end_deskbar_resize(cx),
                    DragPhase::Start(p) => {
                        self.deskbar_resize = Some((self.deskbar_width(), p.x));
                        return;
                    }
                    DragPhase::Move(p) | DragPhase::End(p) => p,
                };
                let Some((from, x)) = self.deskbar_resize else { return };
                let w = match self.deskbar_cfg.side {
                    DeskbarSide::Left => from + (p.x - x),
                    DeskbarSide::Right => from - (p.x - x),
                };
                let w = crate::deskbar::fit_width(w, self.deskbar_most());
                // Shown while dragging; taken, and saved, when let go. The
                // Deskbar's size, and so the windows beside it, change once.
                if matches!(phase, DragPhase::End(_)) {
                    self.end_deskbar_resize(cx);
                    if w != from {
                        self.run(Action::PlaceDeskbar { side: None, width: Some(w) }, cx);
                    }
                } else {
                    self.preview_deskbar_width(w, cx);
                }
            }
            DeskbarMsg::PlaceMenu(at) => {
                let Some(k) = self.deskbar else { return };
                let menu = self.deskbar_place_menu();
                let style = self.deskbar_menu_style();
                self.show_menu(k, at_point(at), &menu, style, cx);
            }
        }
    }

    /// The grip's menu: which edge, how wide. Ticks mark the side and the
    /// width the Deskbar has. When the main display hasn't room for the
    /// width asked for, no size is ticked (none is what it is), and a line
    /// says how wide it is instead.
    pub fn deskbar_place_menu(&self) -> ShellMenu {
        let side = self.deskbar_cfg.side;
        let width = self.deskbar_width();
        let most = self.deskbar_most();
        let narrowed = width < crate::deskbar::clamp_width(self.deskbar_cfg.width);
        let place = |s| Action::PlaceDeskbar { side: Some(s), width: None };
        let size = |w| Action::PlaceDeskbar { side: None, width: Some(w) };
        let mut entries = vec![
            Entry::action("At the Left", place(DeskbarSide::Left)).checked(side == DeskbarSide::Left),
            Entry::action("At the Right", place(DeskbarSide::Right)).checked(side == DeskbarSide::Right),
            Entry::separator(),
        ];
        // Sizes wider than the main display has room for are off.
        for (label, w) in aizome_config::DESKBAR_SIZES {
            entries.push(Entry::action(label, size(w)).checked(width == w && !narrowed).enabled(w <= most));
        }
        if narrowed {
            entries.push(Entry::separator());
            entries.push(
                Entry::action("As Wide as This Display Allows", Action::None)
                    .detail(format!("{width}pt"))
                    .checked(true)
                    .enabled(false),
            );
        }
        ShellMenu::new("Deskbar".to_owned(), entries)
    }

    /// Shows the width an edge drag would give the Deskbar, on a surface of
    /// its own over it (at the same edge, as wide as the Deskbar can be),
    /// which takes no input: the pointer stays the Deskbar's.
    fn preview_deskbar_width(&mut self, w: f64, cx: &mut Cx<Msg>) {
        if let Some((_, shown)) = &mut self.deskbar_preview {
            *shown = w;
            return;
        }
        let Some(screen) = self.primary() else { return };
        let output = screen.output.id;
        let width = crate::deskbar::most_width(screen.output.frame.width()) + crate::deskbar::SHADOW;
        let height = (screen.output.frame.height() - crate::menubar::HEIGHT).max(1.0);
        let side = match self.deskbar_cfg.side {
            DeskbarSide::Right => Anchors::RIGHT,
            DeskbarSide::Left => Anchors::LEFT,
        };
        // Not "aizome-deskbar": the compositor fits windows beside that
        // one alone, and this one reserves nothing.
        let opts = LayerOptions::new(Layer::Overlay, "aizome-deskbar-preview")
            .anchors(Anchors::TOP | side)
            .exclusive_zone(-1)
            .margins(Margins::new(crate::menubar::HEIGHT as i32, 0, 0, 0))
            .keyboard(KeyboardInteractivity::None)
            .output(output);
        let k = cx.open_window(layer(opts, width, height, "Deskbar width"));
        cx.set_input_region(k, Some(Vec::new()));
        self.surfaces.insert(k, Surface::DeskbarPreview);
        self.deskbar_preview = Some((k, w));
    }

    /// The edge drag over (let go, or the Deskbar went): its preview goes.
    pub(crate) fn end_deskbar_resize(&mut self, cx: &mut Cx<Msg>) {
        self.deskbar_resize = None;
        if let Some((k, _)) = self.deskbar_preview.take() {
            cx.close_window(k);
            self.surfaces.remove(&k);
        }
    }

    /// The preview's view: the Deskbar at the width the drag would give it.
    pub fn deskbar_preview_view(&self) -> aizome_kit::element::Element<Msg> {
        match self.deskbar_preview {
            Some((_, w)) => {
                let mut m = self.deskbar_model();
                m.width = w;
                crate::deskbar::preview(&m)
            }
            None => aizome_kit::space(0.0),
        }
    }

    /// Shows where a drag of the grip would put the Deskbar: its face at the
    /// other edge of the main display, as wide and tall as it is, on a
    /// surface of its own that takes no input. Opened as the drag starts,
    /// and `leaving` while letting go would move it.
    fn show_deskbar_landing(&mut self, leaving: bool, cx: &mut Cx<Msg>) {
        if let Some((_, shown)) = &mut self.deskbar_landing {
            *shown = leaving;
            return;
        }
        let Some(output) = self.primary().map(|s| s.output.id) else { return };
        let m = self.deskbar_model();
        let height = (m.height() - crate::deskbar::SHADOW).max(1.0);
        let side = match other_side(self.deskbar_cfg.side) {
            DeskbarSide::Right => Anchors::RIGHT,
            DeskbarSide::Left => Anchors::LEFT,
        };
        // Not "aizome-deskbar": nothing is fitted beside it.
        let opts = LayerOptions::new(Layer::Overlay, "aizome-deskbar-landing")
            .anchors(Anchors::TOP | side)
            .exclusive_zone(-1)
            .margins(Margins::new(crate::menubar::HEIGHT as i32, 0, 0, 0))
            .keyboard(KeyboardInteractivity::None)
            .output(output);
        let k = cx.open_window(layer(opts, m.width, height, "Deskbar destination"));
        cx.set_input_region(k, Some(Vec::new()));
        self.surfaces.insert(k, Surface::DeskbarLanding);
        self.deskbar_landing = Some((k, leaving));
    }

    /// The grip's drag over (let go, or the Deskbar went): where it would
    /// have gone stops showing.
    fn end_deskbar_move(&mut self, cx: &mut Cx<Msg>) {
        if let Some((k, _)) = self.deskbar_landing.take() {
            cx.close_window(k);
            self.surfaces.remove(&k);
        }
    }

    /// Drags of the Deskbar's edge and grip over, nothing taken: the
    /// Deskbar or its display went, the pointer was taken, the screen
    /// locked.
    pub(crate) fn end_deskbar_drags(&mut self, cx: &mut Cx<Msg>) {
        self.end_deskbar_resize(cx);
        self.end_deskbar_move(cx);
    }

    /// The landing's view: the face at the other edge.
    pub fn deskbar_landing_view(&self) -> aizome_kit::element::Element<Msg> {
        match self.deskbar_landing {
            Some((_, leaving)) => crate::deskbar::landing(other_side(self.deskbar_cfg.side), leaving),
            None => aizome_kit::space(0.0),
        }
    }

    /// The Deskbar surface's left edge in its output, and the output's
    /// width.
    fn deskbar_left(&self) -> Option<(f64, f64)> {
        let screen = self.primary()?.output.frame.width();
        let left = match self.deskbar_cfg.side {
            DeskbarSide::Left => 0.0,
            DeskbarSide::Right => screen - self.deskbar_width() - crate::deskbar::SHADOW,
        };
        Some((left, screen))
    }

    pub fn save_shelf(&self) {
        if self.opts.live
            && let Err(e) = self.shelf.save()
        {
            log::warn!("the Shelf: {e}");
        }
    }

    pub fn move_deskbar_app(&mut self, app: &str, down: bool) {
        let apps = self.deskbar_model().apps;
        let index = self.apps.as_deref();
        let Some(i) = apps.iter().position(|a| crate::apps::same_app_identity(&a.app_id, app, index)) else { return };
        let before = if down { (i + 2).min(apps.len()) } else { i.saturating_sub(1) };
        self.reorder_deskbar_app(app, before);
    }

    fn reorder_deskbar_app(&mut self, app: &str, before: usize) {
        let index = self.apps.as_deref();
        let mut ids: Vec<String> = self.deskbar_model().apps.into_iter().map(|a| a.app_id).collect();
        let Some(i) = ids.iter().position(|id| crate::apps::same_app_identity(id, app, index)) else { return };
        let before = before.min(ids.len());
        let at = before.saturating_sub(usize::from(i < before));
        if at == i {
            return;
        }
        let id = ids.remove(i);
        ids.insert(at, id);
        // Keep preferences for absent apps, ready for their next launch.
        for id in &self.deskbar_cfg.order {
            if !ids.iter().any(|existing| crate::apps::same_app_identity(existing, id, index)) {
                ids.push(id.clone());
            }
        }
        self.deskbar_cfg.order = ids;
        self.save_section("deskbar");
    }

    fn open_shelf_item(&mut self, item: &ShelfItem, cx: &mut Cx<Msg>) {
        match item {
            ShelfItem::Link { url } => self.run(Action::OpenUrl { url: url.clone() }, cx),
            ShelfItem::Text { text } => self.run(Action::Copy { text: text.clone() }, cx),
            other => {
                if let Some(path) = other.target(&self.shelf.dir) {
                    self.run(Action::Open { path }, cx);
                }
            }
        }
    }

    /// The Desk in the bar's strip under a point of the Deskbar (a window
    /// dragged there).
    pub fn desk_at_deskbar_point(&self, p: Point) -> Option<u32> {
        let screen = self.primary()?;
        // The surface's left edge in the output: flush with it at the left,
        // its width (with the shadow) in from the right otherwise.
        let left = match self.deskbar_cfg.side {
            DeskbarSide::Left => 0.0,
            DeskbarSide::Right => screen.output.frame.width() - self.deskbar_width() - crate::deskbar::SHADOW,
        };
        let x = left + p.x;
        let y = crate::menubar::HEIGHT + p.y;
        if y < 0.0 || y >= crate::menubar::HEIGHT {
            return None;
        }
        self.desk_strip.iter().find(|(_, r)| r.x0 <= x && x < r.x1).map(|(i, _)| *i)
    }
}

impl Shell {
    /// Look up the icons of apps in the Deskbar the shell has no glyph
    /// for (once each, at 16pt on a 2× screen; SVGs drawn at that size).
    pub fn find_icons(&mut self) {
        let Some(lookup) = &self.icon_lookup else { return };
        let index = self.apps.as_deref();
        let wanted: Vec<String> = self
            .wm
            .deskbar(&self.deskbar_cfg.pinned, index)
            .into_iter()
            .map(|a| a.app_id)
            .chain(
                self.notes.apps_with_unread().into_iter().map(|a| crate::apps::canonical_app_id(&a, index).to_owned()),
            )
            .filter(|a| !self.icons.contains_key(a) && catalog::glyph_for(a).is_none())
            .collect();
        for app in wanted {
            if self.icons.contains_key(&app) {
                continue;
            }
            let name = self
                .apps
                .as_deref()
                .and_then(|i| i.match_window(&app))
                .and_then(|e| e.icon.clone())
                .unwrap_or_else(|| app.clone());
            let image = lookup.lookup(&name, 16, 2).and_then(|p| crate::icons::read(&p, 16, 2));
            self.icons.insert(app, image);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_fold_by_default_from_three_windows() {
        let s = Shell::new(crate::shell::Options::default());
        assert!(s.is_folded("firefox", 3, false));
        assert!(!s.is_folded("firefox", 3, true));
        assert!(!s.is_folded("foot", 2, false));
    }

    type Requests = std::sync::mpsc::Receiver<(Request, Option<u64>)>;

    /// A Deskbar at the right, as wide as it starts, with foot's two
    /// windows ("cargo test" and the focused "htop"), and what the shell
    /// asks the compositor.
    fn two_windows() -> (aizome_kit::testing::Harness<Shell>, WindowKey, Requests) {
        let mut h = aizome_kit::testing::Harness::new(Shell::new(crate::shell::Options::default()));
        let (ipc, requests) = crate::ipc::Ipc::recording();
        h.program_mut().ipc = ipc;
        h.set_outputs(vec![aizome_kit::Output {
            id: 1,
            name: "eDP-1".into(),
            connector: Some("eDP-1".into()),
            frame: Rect::new(0.0, 0.0, 1440.0, 900.0),
            scale: 1.0,
            integer_scale: 1,
            ..Default::default()
        }]);
        h.program_mut().wm.reset(crate::wm::Snapshot {
            windows: vec![
                aizome_ipc::WindowInfo {
                    id: 7,
                    app_id: "foot".into(),
                    title: "cargo test".into(),
                    ..Default::default()
                },
                aizome_ipc::WindowInfo { id: 8, app_id: "foot".into(), title: "htop".into(), ..Default::default() },
            ],
            focused: Some(8),
            ..Default::default()
        });
        h.send(Msg::Nothing);
        let db = h.program().deskbar.expect("the Deskbar");
        h.resize(db, crate::deskbar::size(&h.program().deskbar_model()));
        (h, db, requests)
    }

    fn focused(requests: &Requests) -> Vec<WindowId> {
        requests
            .try_iter()
            .filter_map(|(r, _)| match r {
                Request::Focus { id } => Some(id),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_click_on_a_window_row_under_the_edge_focuses_it() {
        use aizome_kit::sidestep_ui::PointerButton;
        let (mut h, db, requests) = two_windows();
        let row = h.find(db, "cargo test").expect("the window's row");
        // The Deskbar stands at the right: its inner edge is over the rows'
        // first 5pt, after the shadow.
        let at = Point::new(crate::deskbar::SHADOW + 2.0, row.center().y);
        h.click(db, at);
        let sent: Vec<Request> = requests.try_iter().map(|(r, _)| r).collect();
        assert!(sent.contains(&Request::Focus { id: 7 }), "{sent:?}");
        // A drag from there is the edge's, not the row's.
        h.press(db, at, PointerButton::Left, 1);
        h.move_to(db, at - aizome_kit::layout::Vec2::new(40.0, 0.0));
        h.release(db, at - aizome_kit::layout::Vec2::new(40.0, 0.0), PointerButton::Left);
        assert_eq!(h.program().deskbar_cfg.width, crate::deskbar::WIDTH + 40.0);
        let sent: Vec<Request> = requests.try_iter().map(|(r, _)| r).collect();
        assert!(!sent.iter().any(|r| matches!(r, Request::Focus { .. })), "{sent:?}");
    }

    #[test]
    fn an_edge_drag_whose_release_goes_elsewhere_ends_unsaved() {
        use aizome_kit::layout::Vec2;
        use aizome_kit::sidestep_ui::PointerButton;
        let (mut h, db, requests) = two_windows();
        let row = h.find(db, "cargo test").expect("the window's row");
        let at = Point::new(crate::deskbar::SHADOW + 2.0, row.center().y);
        h.enter(db, at);
        h.press(db, at, PointerButton::Left, 1);
        h.move_to(db, at - Vec2::new(40.0, 0.0));
        assert_eq!(h.program().deskbar_preview_width(), Some(crate::deskbar::WIDTH + 40.0));
        // The pointer leaves with the button down: the compositor took it
        // (a grab of its own), and the release goes elsewhere.
        h.leave(db);
        assert_eq!(h.program().deskbar_preview_width(), None, "the outline goes");
        assert!(h.windows().iter().all(|k| h.title(*k) != "Deskbar width"));
        assert_eq!(h.program().deskbar_cfg.width, crate::deskbar::WIDTH, "nothing taken");
        // Back over the edge, no button down: no outline.
        h.enter(db, at);
        h.move_to(db, at - Vec2::new(20.0, 0.0));
        assert_eq!(h.program().deskbar_preview_width(), None, "hovering drags nothing");
        // The next click is the row's: the lost press doesn't take its
        // release. Foot's count takes clicks only (it folds the windows), so
        // it doesn't take the pointer, which would end a stale press anyway.
        let foot = h.find(db, "Foot").expect("foot's row");
        let count = Point::new(crate::deskbar::SHADOW + crate::deskbar::WIDTH - 28.0, foot.center().y);
        h.click(db, count);
        assert!(h.find(db, "cargo test").is_none(), "folded: {:?}", h.texts(db));
        h.click(db, count);
        h.click(db, row.center());
        assert_eq!(focused(&requests), [7]);
        assert_eq!(h.program().deskbar_cfg.width, crate::deskbar::WIDTH);
        // And a press on the edge drags again.
        let at = Point::new(crate::deskbar::SHADOW + 2.0, foot.center().y);
        h.press(db, at, PointerButton::Left, 1);
        h.move_to(db, at - Vec2::new(30.0, 0.0));
        h.release(db, at - Vec2::new(30.0, 0.0), PointerButton::Left);
        assert_eq!(h.program().deskbar_cfg.width, crate::deskbar::WIDTH + 30.0);
        assert_eq!(focused(&requests), [] as [WindowId; 0]);
    }

    /// A Deskbar at the right, `width` wide, with a screenshot's notification
    /// filed under "Screenshot", the shell's own sender and no app. The
    /// shell is live from here, so launches are recorded (no activation
    /// token comes, so nothing starts).
    fn a_screenshot_note(width: f64) -> (aizome_kit::testing::Harness<Shell>, WindowKey) {
        let mut h = aizome_kit::testing::Harness::new(Shell::new(crate::shell::Options::default()));
        h.set_outputs(vec![aizome_kit::Output {
            id: 1,
            name: "eDP-1".into(),
            frame: Rect::new(0.0, 0.0, 1440.0, 900.0),
            scale: 1.0,
            integer_scale: 1,
            ..Default::default()
        }]);
        h.program_mut().deskbar_cfg.width = width;
        h.send(Msg::Ipc(crate::ipc::IpcEvent::Event(aizome_ipc::Event::ScreenshotTaken {
            path: "/home/u/Pictures/Screenshot.png".into(),
        })));
        let db = h.program().deskbar.expect("the Deskbar");
        h.resize(db, crate::deskbar::size(&h.program().deskbar_model()));
        assert_eq!(h.program().notes.unread("Screenshot").len(), 1);
        h.program_mut().opts.live = true;
        (h, db)
    }

    /// Nothing was launched, and no launch failed.
    fn launched_nothing(h: &aizome_kit::testing::Harness<Shell>) {
        let launches: Vec<_> = h.program().launches.values().map(|(l, _)| l.clone()).collect();
        assert!(launches.is_empty(), "{launches:?}");
        assert!(h.program().notes.list.iter().all(|n| !n.summary.contains("could not open")));
    }

    #[test]
    fn the_slim_count_shows_the_notifications_then_marks_them_read() {
        let (mut h, db) = a_screenshot_note(150.0);
        let count = h.find(db, "1 new").expect("the count, a target of its own");
        h.click(db, count.center());
        launched_nothing(&h);
        assert_eq!(h.program().notes_open, ["Screenshot"], "its notifications show");
        h.click(db, count.center());
        launched_nothing(&h);
        assert!(h.program().notes.unread("Screenshot").is_empty(), "read");
        assert!(h.program().deskbar_model().apps.iter().all(|a| a.app_id != "Screenshot"), "and its row went");
    }

    #[test]
    fn a_row_there_only_for_notifications_launches_nothing() {
        for width in [150.0, crate::deskbar::WIDTH] {
            let (mut h, db) = a_screenshot_note(width);
            let row = h.find(db, "Screenshot").expect("the sender's row");
            // Its name, away from the count.
            h.click(db, Point::new(row.x0 + 40.0, row.center().y));
            launched_nothing(&h);
            assert_eq!(h.program().notes_open, ["Screenshot"], "{width}: its notifications show instead");
        }
        // An app it doesn't know, with no notifications, is still asked
        // for: the launch says it wasn't found.
        let (mut h, _) = a_screenshot_note(crate::deskbar::WIDTH);
        h.send(Msg::Deskbar(DeskbarMsg::FocusApp("org.example.Gone".into())));
        assert_eq!(h.program().launches.len(), 1);
    }

    #[test]
    fn deskbar_reconciles_pinned_aliases_across_pin_order_fold_and_notes() {
        use aizome_ipc::WindowInfo;
        let mut h = aizome_kit::testing::Harness::new(Shell::new(crate::shell::Options::default()));
        let index = crate::apps::test_index(&[
            ("org.telegram.desktop", "Name=Telegram\nStartupWMClass=TelegramDesktop"),
            ("antigravity-hub", "Name=Antigravity\nStartupWMClass=Antigravity"),
        ]);
        {
            let s = h.program_mut();
            s.apps = Some(index);
            s.deskbar_cfg.pinned = vec!["TelegramDesktop".into(), "antigravity".into()];
            s.deskbar_cfg.order = vec!["antigravity".into(), "TelegramDesktop".into()];
            s.folded.insert("TelegramDesktop".into(), true);
            s.wm.reset(crate::wm::Snapshot {
                current_desk: 1,
                windows: vec![
                    WindowInfo {
                        id: 1,
                        app_id: "org.telegram.desktop".into(),
                        title: "Telegram".into(),
                        desk: Some(1),
                        ..Default::default()
                    },
                    WindowInfo {
                        id: 2,
                        app_id: "antigravity".into(),
                        title: "Antigravity".into(),
                        desk: Some(1),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            });
            // A carried notification filed under the legacy alias merges into the canonical row.
            s.notes.post_as(
                10,
                crate::notifications::store::Incoming {
                    app_name: "Telegram".into(),
                    summary: "Alice".into(),
                    body: "Hello".into(),
                    ..Default::default()
                },
                "TelegramDesktop".into(),
                false,
                1,
            );
        }
        h.set_outputs(vec![aizome_kit::Output {
            id: 1,
            name: "eDP-1".into(),
            frame: Rect::new(0.0, 0.0, 1440.0, 900.0),
            scale: 1.0,
            integer_scale: 1,
            ..Default::default()
        }]);
        h.send(Msg::Nothing);

        let rows = h.program().deskbar_model().apps;
        assert_eq!(
            rows.iter().map(|r| r.app_id.as_str()).collect::<Vec<_>>(),
            ["antigravity-hub", "org.telegram.desktop"]
        );
        assert_eq!(rows[1].name, "Telegram");
        assert_eq!(rows[1].windows.len(), 1);
        assert!(rows[1].folded, "carried fold preference under the alias still applies");
        assert_eq!(rows[1].unread, 1, "carried notification under the alias attaches to the merged row");

        // Toggling ShowNotes twice expands and marks the aliased notification read.
        h.send(Msg::Deskbar(DeskbarMsg::ShowNotes("org.telegram.desktop".into())));
        h.send(Msg::Deskbar(DeskbarMsg::ShowNotes("org.telegram.desktop".into())));
        assert_eq!(h.program().deskbar_model().apps[1].unread, 0);

        // Moving up updates order without leaving stale alias duplicates behind.
        h.send(Msg::Run(Action::MoveDeskbarApp { app_id: "org.telegram.desktop".into(), down: false }));
        assert_eq!(h.program().deskbar_cfg.order, ["org.telegram.desktop", "antigravity-hub"]);

        // Unpinning the canonical row removes the legacy alias from settings.
        h.send(Msg::Run(Action::Pin { app_id: "org.telegram.desktop".into(), on: false }));
        assert_eq!(h.program().deskbar_cfg.pinned, ["antigravity"]);

        // Re-pinning stores the canonical desktop ID instead of the alias.
        h.send(Msg::Run(Action::Pin { app_id: "TelegramDesktop".into(), on: true }));
        assert_eq!(h.program().deskbar_cfg.pinned, ["antigravity", "org.telegram.desktop"]);
    }

    #[test]
    fn startup_icon_cache_refreshes_when_app_index_loads() {
        use aizome_sys::apps::{AppIndex, IconLookup, Locale, XdgDirs};
        use std::sync::Arc;
        let root = std::env::temp_dir().join(format!("aizome-shell-icon-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dirs = XdgDirs::rooted(&root);
        let apps_dir = dirs.data_home.join("applications");
        let icon_dir = dirs.data_home.join("icons/hicolor/32x32/apps");
        std::fs::create_dir_all(&apps_dir).unwrap();
        std::fs::create_dir_all(&icon_dir).unwrap();
        std::fs::write(
            apps_dir.join("org.telegram.desktop.desktop"),
            "[Desktop Entry]\nType=Application\nName=Telegram\nExec=Telegram\nIcon=org.telegram.desktop\nStartupWMClass=TelegramDesktop\n",
        )
        .unwrap();
        std::fs::write(
            apps_dir.join("antigravity-hub.desktop"),
            "[Desktop Entry]\nType=Application\nName=Antigravity\nExec=antigravity\nIcon=antigravity\nStartupWMClass=Antigravity\n",
        )
        .unwrap();
        // Minimal valid 1x1 SVG icon for both apps.
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"32\" height=\"32\"><rect width=\"32\" height=\"32\" fill=\"#29a9ea\"/></svg>";
        std::fs::write(icon_dir.join("org.telegram.desktop.svg"), svg).unwrap();
        std::fs::write(icon_dir.join("antigravity.svg"), svg).unwrap();
        std::fs::write(
            dirs.data_home.join("icons/hicolor/index.theme"),
            "[Icon Theme]\nName=Hicolor\nDirectories=32x32/apps\n\n[32x32/apps]\nSize=32\nType=Scalable\n",
        )
        .unwrap();

        let mut h = aizome_kit::testing::Harness::new(Shell::new(crate::shell::Options::default()));
        {
            let s = h.program_mut();
            s.icon_lookup = Some(IconLookup::new(&dirs, "hicolor"));
            s.deskbar_cfg.pinned = vec!["TelegramDesktop".into(), "antigravity-hub".into()];
        }
        // First update runs before AppIndex arrives: neither literal ID matches an icon file.
        h.send(Msg::Nothing);
        assert!(h.program().deskbar_model().apps.iter().all(|a| a.image.is_none()));

        // Once AppIndex arrives, the negative icon cache is cleared, icon_rev
        // bumps for repainting, and both icons resolve.
        let rev_before = h.program().deskbar_model().icon_rev;
        let index = Arc::new(AppIndex::load_with(dirs, Locale::default()));
        // An in-progress drag on the pre-index alias key cancels cleanly when
        // Msg::Apps re-keys the row to its canonical desktop ID.
        h.program_mut().deskbar_visibility.dragging = Some(DragTarget::App("TelegramDesktop".into()));
        h.send(Msg::Apps(crate::shell::AppsLoaded(index)));
        let model = h.program().deskbar_model();
        assert_ne!(model.icon_rev, rev_before);
        assert!(h.program().deskbar_visibility.dragging.is_none());
        let rows = model.apps;
        assert_eq!(
            rows.iter().map(|r| r.app_id.as_str()).collect::<Vec<_>>(),
            ["org.telegram.desktop", "antigravity-hub"]
        );
        assert!(rows[0].image.is_some(), "TelegramDesktop resolves to org.telegram.desktop icon after AppIndex loads");
        assert!(rows[1].image.is_some(), "antigravity-hub resolves to Icon=antigravity after AppIndex loads");

        let _ = std::fs::remove_dir_all(&root);
    }
}

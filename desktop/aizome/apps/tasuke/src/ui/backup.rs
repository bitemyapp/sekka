//! What's in one backup of the memory, sorted by what has become of it
//! since: so it's known what going back would do, and one note can be
//! brought back without the rest.

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::row as row_of;
use aizome_kit::{column, row};

use super::memory::{about, notice, pressed, table_row, words};
use super::{fold, note, page, para};
use crate::app::{Msg, Note, Page, ProjectItem, StateItem, TableItem, Tasuke};
use crate::memory::{Act, Contents, Difference, Kept, MomentState, counted};
use crate::time::{Clock, capital};

pub fn view(app: &Tasuke) -> Element<Msg> {
    let clock = app.clock();
    let back = button("Memory").icon(Icon::ChevronLeft).compact().on_press(Msg::Show(Page::Memory)).id("backup-back");
    let moment = app.open_moment();
    let contents = app.looking.backup.as_ref().and_then(|f| app.looking.read.get(f)).and_then(|r| r.as_ref().ok());
    let (Some(moment), Some(then)) = (moment, contents) else {
        return page("backup", vec![back.into(), para("This backup isn't kept any more.")]);
    };
    let d = Difference::new(then, app.remembered());
    let same = matches!(moment.state, MomentState::Read { since: None, .. });
    let go = button("Go back to all of it")
        .icon(Icon::RotateCcw)
        .primary()
        .enabled(!same)
        .on_press(Msg::Memory(Act::GoBackTo(moment.file.clone())))
        .id("backup-go");
    let title = text(capital(&clock.moment(moment.at))).size(18.0).weight(700.0);
    let mut held = vec![then.holds()];
    held.extend(moment.why.map(str::to_owned));
    held.push(format!("{} KiB", moment.bytes.div_ceil(1024)));
    let mut head = column![
        row![back, title, spacer(), go].spacing(12.0).align(Align::Center).width(Fill),
        text(held.join(" · ")).size(12.0).role(Role::Text3).wrap(),
    ]
    .spacing(8.0)
    .width(Fill);
    if !d.is_none() {
        head = head.push(para(
            "Bring back one thing at a time, or go back to all of it: that also takes away what was added since. \
             What's here now is kept as another backup.",
        ));
    }
    let mut parts: Vec<Element<Msg>> = vec![head.into()];
    parts.extend(notice(app));
    if d.is_none() {
        parts.push(note(Icon::CircleCheck, Role::Success, "It's the same as what Tasuke remembers now."));
    }
    if then.notes.is_empty() && then.states.is_empty() && then.tables.is_empty() && !then.projects.is_empty() {
        parts.push(para("There were no notes then, only your projects."));
    }

    let file = &moment.file;
    let mut gone: Vec<Element<Msg>> = Vec::new();
    gone.extend(d.notes.gone.iter().map(|n| note_row(app, n, &clock, true)));
    gone.extend(d.states.gone.iter().map(|s| state_row(s, true)));
    gone.extend(d.tables.gone.iter().map(|t| kept_table(t, file, None)));
    gone.extend(d.projects.gone.iter().map(|p| project_row(p, true)));
    if !gone.is_empty() {
        parts.push(form_section("Gone since", gone));
    }

    let mut changed: Vec<Element<Msg>> = Vec::new();
    for (was, is) in &d.notes.changed {
        let now = if was.text == is.text { about(app, is, &clock) } else { is.text.clone() };
        changed.push(kept(Icon::StickyNote, &was.text, about(app, was, &clock), Some(now), Some(Kept::Note((*was).clone()))));
    }
    for (was, is) in &d.states.changed {
        let about = format!("{} · {}", was.key, was.scope);
        changed.push(kept(Icon::Clock, &was.value, about, Some(is.value.clone()), Some(Kept::State((*was).clone()))));
    }
    for (was, is) in &d.tables.changed {
        let now = match (was.columns == is.columns, was.row_count == is.row_count) {
            (true, true) => "as many rows, with something else in them".to_owned(),
            (true, false) => counted(is.row_count as usize, "row", "rows"),
            (false, _) => format!("{} of {}", counted(is.row_count as usize, "row", "rows"), is.columns.join(", ")),
        };
        changed.push(kept_table(was, file, Some(now)));
    }
    for (was, is) in &d.projects.changed {
        changed.push(kept(Icon::FolderGit, &was.name, about_project(was), Some(about_project(is)), Some(Kept::Project((*was).clone()))));
    }
    if !changed.is_empty() {
        parts.push(form_section("Changed since", changed));
    }

    let mut added: Vec<Element<Msg>> = Vec::new();
    added.extend(d.notes.added.iter().map(|n| note_row(app, n, &clock, false)));
    added.extend(d.states.added.iter().map(|s| state_row(s, false)));
    added.extend(d.tables.added.iter().map(|t| table_row(t, None)));
    added.extend(d.projects.added.iter().map(|p| project_row(p, false)));
    if !added.is_empty() {
        parts.push(form_section("Added since", added));
    }

    let alike = Contents {
        notes: d.notes.same.iter().map(|n| (*n).clone()).collect(),
        states: d.states.same.iter().map(|s| (*s).clone()).collect(),
        projects: d.projects.same.iter().map(|p| (*p).clone()).collect(),
        tables: d.tables.same.iter().map(|t| ((*t).clone(), 0)).collect(),
    };
    let mut rest: Vec<Element<Msg>> = Vec::new();
    rest.extend(alike.notes.iter().map(|n| note_row(app, n, &clock, false)));
    rest.extend(alike.states.iter().map(|s| state_row(s, false)));
    rest.extend(alike.tables.iter().map(|(t, _)| table_row(t, Some(file))));
    rest.extend(alike.projects.iter().map(|p| project_row(p, false)));
    if !rest.is_empty() {
        if d.is_none() {
            parts.push(form_section("What's in it", rest));
        } else {
            let open = app.folds.contains("backup-same");
            let line = fold(&format!("The same now: {}", alike.holds()), open, Msg::Fold("backup-same"));
            let mut body = column![container(line).padding([0.0, 8.0])].spacing(8.0).width(Fill);
            if open {
                body = body.push(form_section("", rest));
            }
            parts.push(body.into());
        }
    }
    page("backup", parts)
}

/// How something is now, under how it was.
fn now_line(now: String) -> Element<Msg> {
    row![
        container(text("Now").mono().size(10.5).letter_spacing(1.0).caps().role(Role::Text3)).padding([4.5, 0.0, 0.0, 0.0]),
        text(now).size(12.5).role(Role::Text2).wrap().line_height(1.4).width(Fill),
    ]
    .spacing(8.0)
    .align(Align::Start)
    .width(Fill)
    .into()
}

/// Something as the backup has it, how it is now where that's different, and
/// the button that brings it back.
fn kept(glyph: Icon, title: &str, about: String, now: Option<String>, back: Option<Kept>) -> Element<Msg> {
    let mut lines = column![words(title, about)].spacing(6.0).width(Fill);
    if let Some(now) = now {
        lines = lines.push(now_line(now));
    }
    let mut line: Vec<Element<Msg>> = vec![icon(glyph).size(15.0).role(Role::Text3).into(), lines.into()];
    if let Some(k) = back {
        line.push(button("Bring back").compact().on_press(bring(k)).into());
    }
    row_of(line).spacing(12.0).align(Align::Center).padding([7.0, 12.0, 9.0, 12.0]).width(Fill).into()
}

/// A table as the backup has it, opening to its rows then.
fn kept_table(t: &TableItem, file: &str, now: Option<String>) -> Element<Msg> {
    let mut lines = column![table_row(t, Some(file))].width(Fill);
    if let Some(now) = now {
        lines = lines.push(container(now_line(now)).padding([0.0, 12.0, 9.0, 39.0]));
    }
    let back = button("Bring back").compact().on_press(bring(Kept::Table(t.clone())));
    row![lines, container(back).padding([0.0, 12.0, 0.0, 0.0])].align(Align::Center).width(Fill).into()
}

fn bring(k: Kept) -> Msg {
    Msg::Memory(Act::BringBack(Box::new(k)))
}

/// Something that's brought back when it's gone (`back`), and otherwise opens
/// where it's kept now, to be read whole and changed.
fn row_of_kept(glyph: Icon, title: &str, about: String, k: Kept, back: bool) -> Element<Msg> {
    if back {
        return kept(glyph, title, about, None, Some(k));
    }
    pressed(
        vec![icon(glyph).size(15.0).role(Role::Text3).into(), words(title, about)],
        Icon::ChevronRight,
        format!("Open “{title}”"),
        Msg::Memory(Act::OpenNow(Box::new(k))),
    )
}

fn note_row(app: &Tasuke, n: &Note, clock: &Clock, back: bool) -> Element<Msg> {
    row_of_kept(Icon::StickyNote, &n.text, about(app, n, clock), Kept::Note(n.clone()), back)
}

fn state_row(s: &StateItem, back: bool) -> Element<Msg> {
    let about = format!("{} · {}", s.key, s.scope);
    row_of_kept(Icon::Clock, &s.value, about, Kept::State(s.clone()), back)
}

fn about_project(p: &ProjectItem) -> String {
    let folders = p.paths.iter().map(|p| p.path.clone());
    let parts: Vec<String> =
        [p.description.clone()].into_iter().chain(folders).filter(|w| !w.is_empty()).collect();
    if parts.is_empty() { format!("@{}", p.id) } else { parts.join(" · ") }
}

fn project_row(p: &ProjectItem, back: bool) -> Element<Msg> {
    row_of_kept(Icon::FolderGit, &p.name, about_project(p), Kept::Project(p.clone()), back)
}

//! The memory's page of the settings: what Tasuke keeps between
//! conversations (notes, working state, tables of its own), each to be read
//! and put right where it's listed, and the backups of it by what's in them.

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};

use super::projects::selector_trigger;
use super::{fold, heading, note, page, panel};
use crate::app::{Msg, Note, ProjectPickerTarget, StateItem, TableItem, Tasuke};
use crate::memory::{Act, Edit, Moment, MomentState, counted, length};
use crate::time::{Clock, capital};
use crate::widgets::composer::composer;
use crate::widgets::tap::tap;

/// How many backups are listed before there's a fold for the rest.
const BACKUPS: usize = 8;

pub fn view(app: &Tasuke) -> Element<Msg> {
    let clock = app.clock();
    let mut parts: Vec<Element<Msg>> = vec![remember(app)];
    parts.extend(notice(app));
    parts.push(notes(app, &clock));
    if !app.states.is_empty() {
        parts.push(form_section("In the middle of", app.states.iter().map(|s| state_row(app, s)).collect()));
    }
    if !app.tables.is_empty() {
        parts.push(form_section("Tables it keeps", app.tables.iter().map(|t| table_row(t, None)).collect()));
    }
    parts.push(backups(app, &clock));
    page("memory", parts)
}

/// What was just done, and the way back from it; or what went wrong.
pub(super) fn notice(app: &Tasuke) -> Option<Element<Msg>> {
    let mut line = row![match app.memory_notice.as_ref()? {
        Ok(words) => note(Icon::Check, Role::Success, words.clone()),
        Err(words) => note(Icon::TriangleAlert, Role::Warning, words.clone()),
    }]
    .spacing(12.0)
    .align(Align::Center);
    if app.memory_undo.is_some() {
        line = line.push(button("Undo").compact().on_press(Msg::MemoryUndo).id("memory-undo"));
    }
    Some(panel(line.width(Fill)))
}

/// Something to remember, and for which project.
fn remember(app: &Tasuke) -> Element<Msg> {
    let field = text_field(&app.memory_draft)
        .placeholder("Something to remember, like “the printer is in the hall”")
        .on_change(Msg::MemoryDraft)
        .on_submit(Msg::MemoryAdd)
        .width(Fill)
        .id("memory-add");
    let add = button("Remember")
        .icon(Icon::NotebookPen)
        .primary()
        .enabled(!app.memory_draft.trim().is_empty())
        .on_press(Msg::MemoryAdd);
    let mut line = row![field].spacing(8.0).align(Align::Center);
    if !app.projects.is_empty() {
        let open = app.project_picker.as_ref().is_some_and(|p| p.target == ProjectPickerTarget::MemoryDraft);
        let label = match &app.memory_draft_project {
            Some(pid) => app.project_name(pid).to_owned(),
            None => "Everywhere".to_owned(),
        };
        line = line.push(tooltip(
            selector_trigger(
                &label,
                app.memory_draft_project.is_some(),
                open,
                Msg::ProjectPickerOpen(ProjectPickerTarget::MemoryDraft),
                "memory-draft-project-trigger",
            ),
            "Where it's remembered",
        ));
    }
    column![
        line.push(add).width(Fill),
        text(
            "Tasuke looks here before it answers, so you needn't repeat yourself. It adds notes when you ask it to; \
             press one to change it."
        )
        .size(12.5)
        .role(Role::Text3)
        .wrap()
        .line_height(1.45),
    ]
    .spacing(8.0)
    .width(Fill)
    .into()
}

/// What's said under a note: when it was noted, and what it's about.
pub(super) fn about(app: &Tasuke, n: &Note, clock: &Clock) -> String {
    let mut out = vec![clock.when(n.created)];
    out.extend(n.projects.iter().map(|p| app.project_name(p).to_owned()));
    if n.global && (!n.projects.is_empty() || !n.sessions.is_empty()) {
        out.push("everywhere".to_owned());
    }
    match n.sessions.len() {
        0 => {}
        1 => out.push("1 conversation".to_owned()),
        k => out.push(format!("{k} conversations")),
    }
    if !n.category.is_empty() && n.category != "general" {
        out.push(n.category.clone());
    }
    out.extend(n.tags.iter().map(|t| format!("#{t}")));
    out.join(" · ")
}

/// The words of something remembered, and what's said about it under them.
pub(super) fn words(title: &str, about: String) -> Element<Msg> {
    column![
        text(title.to_owned()).size(13.5).wrap().line_height(1.45),
        text(about).size(11.5).role(Role::Text3).wrap().line_height(1.4),
    ]
    .spacing(3.0)
    .width(Fill)
    .into()
}

/// A row that's pressed, with a sign at its end for what that does.
pub(super) fn pressed(inside: Vec<Element<Msg>>, sign: Icon, name: String, msg: Msg) -> Element<Msg> {
    let line = row_of(inside).push(icon(sign).size(14.0).role(Role::Text3)).spacing(12.0).align(Align::Center);
    Element::from(tap(line.padding([7.0, 12.0, 9.0, 12.0]).width(Fill), msg).named(name)).width(Fill)
}

/// A row to change, and the button that does away with it.
fn changeable(inside: Vec<Element<Msg>>, name: String, change: Msg, away: (&'static str, Msg)) -> Element<Msg> {
    row![
        pressed(inside, Icon::Pencil, name, change),
        container(icon_button(Icon::Trash).on_press(away.1).tooltip(away.0)).padding([0.0, 8.0, 0.0, 2.0]),
    ]
    .align(Align::Center)
    .width(Fill)
    .into()
}

fn note_row(app: &Tasuke, n: &Note, clock: &Clock) -> Element<Msg> {
    if let Some(e @ Edit::Note { id, .. }) = &app.looking.edit
        && *id == n.id
    {
        return editor(app, e, format!("{} · noted {}", n.id, clock.moment(n.created))).key(n.id.clone());
    }
    let mut inside: Vec<Element<Msg>> = Vec::new();
    if n.pinned {
        inside.push(tooltip(icon(Icon::Pin).size(14.0).role(Role::Accent), "Always looked at").into());
    }
    inside.push(words(&n.text, about(app, n, clock)));
    changeable(
        inside,
        format!("Change “{}”", n.text),
        Msg::Memory(Act::EditNote(n.id.clone())),
        ("Forget it", Msg::Forget(n.id.clone())),
    )
    .key(n.id.clone())
}

fn state_row(app: &Tasuke, s: &StateItem) -> Element<Msg> {
    let about = format!("{} · {}", s.key, s.scope);
    if let Some(e @ Edit::State { scope, key, .. }) = &app.looking.edit
        && (scope, key) == (&s.scope, &s.key)
    {
        return editor(app, e, about);
    }
    changeable(
        vec![words(&s.value, about)],
        format!("Change “{}”", s.key),
        Msg::Memory(Act::EditState(s.scope.clone(), s.key.clone())),
        ("Clear it", Msg::Memory(Act::ClearState(s.scope.clone(), s.key.clone()))),
    )
}

/// A table, opening to its rows: as they are, or as a backup has them.
pub(super) fn table_row(t: &TableItem, backup: Option<&str>) -> Element<Msg> {
    let columns = if t.columns.is_empty() { "no columns".to_owned() } else { t.columns.join(", ") };
    let about = format!("{} of {columns}", counted(t.row_count as usize, "row", "rows"));
    pressed(
        vec![icon(Icon::Table).size(15.0).role(Role::Text2).into(), words(&t.name, about)],
        Icon::ChevronRight,
        format!("Open {}", t.name),
        Msg::Memory(Act::OpenTable(t.name.clone(), backup.map(str::to_owned))),
    )
}

/// What's remembered, being changed where it was listed: Return keeps it.
fn editor(app: &Tasuke, e: &Edit, about: String) -> Element<Msg> {
    let field = composer(e.text())
        .font(FontSpec::ui(13.5))
        .lines(2, 8)
        .padding(10.0, 8.0)
        .on_action(|a| Msg::Memory(Act::Write(a)))
        .on_send(e.fits().then_some(Msg::Memory(Act::Save)))
        .accessible_label("What's remembered");
    let field = container(Element::from(field).id("memory-edit")).fill(Tone::Sunk).border(Edge::Line2).width(Fill);
    let mut parts: Vec<Element<Msg>> = vec![field.into()];
    let mut foot: Vec<Element<Msg>> = Vec::new();
    if let Edit::Note { kind, tags, pinned, global, projects, .. } = e {
        let label = |words: &'static str| text(words).size(12.5).role(Role::Text2);
        parts.push(
            row![
                label("Kind"),
                text_field(kind)
                    .placeholder("general")
                    .on_change(|w| Msg::Memory(Act::Kind(w)))
                    .on_submit(Msg::Memory(Act::Save))
                    .width(150.0)
                    .id("memory-edit-kind"),
                space(6.0),
                label("Tags"),
                text_field(tags)
                    .placeholder("Words it's found by")
                    .on_change(|w| Msg::Memory(Act::Tags(w)))
                    .on_submit(Msg::Memory(Act::Save))
                    .width(Fill)
                    .id("memory-edit-tags"),
            ]
            .spacing(8.0)
            .align(Align::Center)
            .width(Fill)
            .into(),
        );
        foot.push(checkbox("Always look at it", *pinned).on_toggle(|on| Msg::Memory(Act::Pin(on))).into());
        if !app.projects.is_empty() {
            let open = app.project_picker.as_ref().is_some_and(|p| p.target == ProjectPickerTarget::MemoryEdit);
            let label = match projects.as_slice() {
                _ if *global => "Everywhere".to_owned(),
                [] => "In its conversations".to_owned(),
                [one] => app.project_name(one).to_owned(),
                [one, more @ ..] => format!("{} and {} more", app.project_name(one), more.len()),
            };
            foot.push(tooltip(
                selector_trigger(
                    &label,
                    !global,
                    open,
                    Msg::ProjectPickerOpen(ProjectPickerTarget::MemoryEdit),
                    "memory-edit-project-trigger",
                ),
                "Where it's remembered",
            ));
        }
    }
    let long = length(&e.text().text());
    let (said, role) = if long * 10 > e.most() * 8 {
        (format!("{long} of {} characters", e.most()), if long > e.most() { Role::Warning } else { Role::Text3 })
    } else {
        (about, Role::Text3)
    };
    foot.push(text(said).size(11.5).role(role).width(Fill).into());
    foot.push(button("Cancel").cancel().compact().on_press(Msg::Memory(Act::Cancel)).into());
    foot.push(
        button("Save").primary().compact().enabled(e.fits()).on_press(Msg::Memory(Act::Save)).id("memory-save").into(),
    );
    parts.push(row_of(foot).spacing(12.0).align(Align::Center).width(Fill).into());
    container(column_of(parts).spacing(10.0).width(Fill)).padding(12.0).fill(Tone::Raised).width(Fill).into()
}

fn notes(app: &Tasuke, clock: &Clock) -> Element<Msg> {
    if app.notes.is_empty() {
        let words = column![
            icon(Icon::NotebookPen).size(22.0).role(Role::Text3),
            text("Nothing remembered yet.").size(14.0).weight(600.0),
            text("Write something above, or say “remember that…” in a conversation.")
                .size(12.5)
                .role(Role::Text3)
                .wrap()
                .line_height(1.45)
                .center()
                .max_width(420.0),
        ]
        .spacing(8.0)
        .align(Align::Center);
        return container(words).center().padding([36.0, 0.0]).border(Edge::Line).width(Fill).into();
    }
    let q = app.memory_search.trim();
    let scope = app.memory_scope_filter.as_deref();
    let mut found: Vec<&Note> = app
        .notes
        .iter()
        .filter(|n| match scope {
            None => true,
            Some("global") => n.global,
            Some(pid) => n.projects.iter().any(|p| p == pid),
        })
        .filter(|n| matches_memory_query(n, &app.projects, q))
        .collect();
    found.sort_by_key(|n| (std::cmp::Reverse(n.pinned), std::cmp::Reverse(n.created)));

    let count = if q.is_empty() && scope.is_none() {
        if app.notes.len() == 1 { "1 note".to_owned() } else { format!("{} notes", app.notes.len()) }
    } else {
        format!("{} of {} notes", found.len(), app.notes.len())
    };
    let mut tools: Vec<Element<Msg>> = vec![
        search_field(&app.memory_search)
            .placeholder("Search, or #tag, or @project")
            .on_change(Msg::MemorySearch)
            .width(Fill)
            .id("memory-search")
            .into(),
    ];
    if !app.projects.is_empty() {
        let open = app.project_picker.as_ref().is_some_and(|p| p.target == ProjectPickerTarget::MemoryFilter);
        let label = match scope {
            None => "All of them".to_owned(),
            Some("global") => "Not in a project".to_owned(),
            Some(pid) => app.project_name(pid).to_owned(),
        };
        tools.push(selector_trigger(
            &label,
            scope.is_some(),
            open,
            Msg::ProjectPickerOpen(ProjectPickerTarget::MemoryFilter),
            "memory-filter-project-trigger",
        ));
        if scope.is_some() {
            tools.push(icon_button(Icon::X).on_press(Msg::MemoryScopeFilter(None)).tooltip("Show all of them").into());
        }
    }
    let list = if found.is_empty() {
        panel(text("No notes match that search.").size(13.0).role(Role::Text3))
    } else {
        form_section("", found.iter().map(|n| note_row(app, n, clock)).collect())
    };
    column![heading(count), row_of(tools).spacing(6.0).align(Align::Center).width(Fill), space(8.0), list]
        .width(Fill)
        .into()
}

/// A backup: when the memory was like that, what's in it, and what has
/// happened since. It opens to all of it.
fn moment_row(m: &Moment, clock: &Clock) -> Element<Msg> {
    let title = || -> Element<Msg> { text(m.name(clock)).size(13.5).into() };
    let small = |words: String, role: Role| text(words).size(11.5).role(role).wrap().line_height(1.4);
    let body = |lines: Vec<Element<Msg>>| column_of(lines).spacing(2.0).width(Fill).into();
    let unopened = |line: Element<Msg>| {
        container(Element::from(body(vec![title(), line]))).padding([7.0, 12.0, 9.0, 12.0]).width(Fill).into()
    };
    let (holds, since) = match &m.state {
        MomentState::Reading => return unopened(small("Reading it…".into(), Role::Text3).into()),
        MomentState::Unreadable(e) => return unopened(small(format!("It can't be read: {e}"), Role::Warning).into()),
        MomentState::Read { holds, since } => (holds, since),
    };
    let held = m.why.iter().map(|w| (*w).to_owned()).chain([holds.clone()]).collect::<Vec<_>>().join(" · ");
    let then = match since {
        Some(s) => small(format!("Since then: {s}"), Role::Text2),
        None => small("The same as now".into(), Role::Text3),
    };
    pressed(
        vec![body(vec![title(), then.into(), small(held, Role::Text3).into()])],
        Icon::ChevronRight,
        format!("Open the backup of {}", clock.moment(m.at)),
        Msg::Memory(Act::OpenBackup(m.file.clone())),
    )
    .key(m.file.clone())
}

/// The backups: a line saying when the last was made, opening to the list.
fn backups(app: &Tasuke, clock: &Clock) -> Element<Msg> {
    let moments = &app.looking.moments;
    let open = app.folds.contains("backups");
    let about = match moments.first() {
        None => "None yet. One is made as things change, every 15 minutes at most, and before a table is removed.".to_owned(),
        Some(m) => format!(
            "The last is from {}. One is made as things change, every 15 minutes at most, and before a table is removed.",
            clock.moment(m.at)
        ),
    };
    let mut rows: Vec<Element<Msg>> = vec![
        form_row("Back up the memory", button("Back up now").on_press(Msg::Memory(Act::BackUp)))
            .description(about)
            .icon(Icon::Archive)
            .into(),
    ];
    let all = app.folds.contains("backups-all");
    if open {
        let most = if all { usize::MAX } else { BACKUPS };
        rows.extend(moments.iter().take(most).map(|m| moment_row(m, clock)));
    }
    let mut folds: Vec<Element<Msg>> = Vec::new();
    if !moments.is_empty() {
        let words = match (open, moments.len()) {
            (true, _) => "Hide them".to_owned(),
            (false, 1) => "Show what's in it".to_owned(),
            (false, n) => format!("Show what's in the {n} kept"),
        };
        folds.push(fold(&words, open, Msg::Fold("backups")));
    }
    if open && !all && moments.len() > BACKUPS {
        folds.push(fold(&format!("{} older", moments.len() - BACKUPS), false, Msg::Fold("backups-all")));
    }
    let mut body = column![form_section("Backups", rows)].spacing(8.0).width(Fill);
    if !folds.is_empty() {
        body = body.push(container(row_of(folds).spacing(20.0)).padding([0.0, 8.0]));
    }
    body.into()
}

impl Moment {
    /// When the memory was like this: "Today, 14:43", or from when to when.
    pub fn name(&self, clock: &Clock) -> String {
        let (from, to) = (clock.moment(self.since), clock.moment(self.at));
        if from == to {
            return capital(&to);
        }
        match (from.rsplit_once(", "), to.rsplit_once(", ")) {
            (Some((a, at)), Some((b, until))) if a == b => format!("{}, {at} to {until}", capital(a)),
            _ => format!("{} to {to}", capital(&from)),
        }
    }
}

/// Match a note against whitespace-separated query tokens combined with AND:
/// - `@slug` matches attached project slugs or project display names only
/// - `#tag` matches tags only
/// - bare tokens match text, category, tags, project slugs/names, or scope
pub fn matches_memory_query(note: &crate::app::Note, projects: &[crate::app::ProjectItem], query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let text_lower = note.text.to_ascii_lowercase();
    let cat_lower = note.category.to_ascii_lowercase();
    for raw_tok in trimmed.split_whitespace() {
        let tok = raw_tok.to_ascii_lowercase();
        let matched = if let Some(proj_tok) = tok.strip_prefix('@') {
            if proj_tok.is_empty() {
                !note.projects.is_empty()
            } else {
                note.projects.iter().any(|p| {
                    p.to_ascii_lowercase().contains(proj_tok)
                        || projects
                            .iter()
                            .find(|pr| pr.id == *p)
                            .is_some_and(|pr| pr.name.to_ascii_lowercase().contains(proj_tok))
                })
            }
        } else if let Some(tag_tok) = tok.strip_prefix('#') {
            if tag_tok.is_empty() {
                !note.tags.is_empty()
            } else {
                note.tags.iter().any(|t| t.to_ascii_lowercase().contains(tag_tok))
            }
        } else {
            text_lower.contains(&tok)
                || cat_lower.contains(&tok)
                || note.tags.iter().any(|t| t.to_ascii_lowercase().contains(&tok))
                || note.projects.iter().any(|p| {
                    p.to_ascii_lowercase().contains(&tok)
                        || projects
                            .iter()
                            .find(|pr| pr.id == *p)
                            .is_some_and(|pr| pr.name.to_ascii_lowercase().contains(&tok))
                })
                || (note.global && tok == "global")
                || (!note.global && tok == "scoped")
        };
        if !matched {
            return false;
        }
    }
    true
}

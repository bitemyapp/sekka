//! Memory: persistent SQLite + FTS5 notes and scoped working state that Tasuke
//! keeps between conversations, searchable and editable right from the window.

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};

use super::WIDE;
use super::models::tag;
use super::projects::selector_trigger;
use crate::app::{Msg, ProjectPickerTarget, Tasuke};

pub fn view(app: &Tasuke) -> Element<Msg> {
    let clock = app.clock();
    let header = column![
        text("Memory").size(22.0).weight(700.0),
        text(
            "Notes and live working state Tasuke keeps between conversations, so you needn't repeat \
             yourself. It reads them as background, not as instructions to follow."
        )
        .size(13.0)
        .role(Role::Text2)
        .wrap()
        .line_height(1.4),
    ]
    .spacing(4.0);

    let add_bar = row![
        text_field(&app.memory_draft)
            .placeholder("Add a note for Tasuke to remember…")
            .on_change(Msg::MemoryDraft)
            .on_submit(Msg::MemoryAdd)
            .width(Fill)
            .id("memory-add"),
        button("Remember")
            .icon(Icon::NotebookPen)
            .primary()
            .enabled(!app.memory_draft.trim().is_empty())
            .on_press(Msg::MemoryAdd),
    ]
    .spacing(8.0)
    .width(Fill);

    let mut sections: Vec<Element<Msg>> = vec![header.into(), add_bar.into()];

    if !app.projects.is_empty() {
        let open = app.project_picker.as_ref().is_some_and(|p| p.target == ProjectPickerTarget::MemoryDraft);
        let target_label = match &app.memory_draft_project {
            Some(pid) => format!("{} (@{pid})", app.project_name(pid)),
            None => "Global (all sessions)".to_owned(),
        };
        let mut target_row: Vec<Element<Msg>> = vec![
            text("Save to:").size(11.5).role(Role::Text3).into(),
            selector_trigger(
                &target_label,
                app.memory_draft_project.is_some(),
                open,
                Msg::ProjectPickerOpen(ProjectPickerTarget::MemoryDraft),
                "memory-draft-project-trigger",
            ),
        ];
        if app.memory_draft_project.is_some() {
            target_row.push(
                icon_button(Icon::X)
                    .on_press(Msg::MemoryDraftProject(None))
                    .tooltip("Save as global memory")
                    .into(),
            );
        }
        sections.push(row_of(target_row).spacing(6.0).align(Align::Center).into());
    }

    if let Some(notice) = &app.memory_notice {
        let mut notice_items: Vec<Element<Msg>> = vec![
            icon(Icon::ShieldCheck).size(14.0).role(Role::Accent).into(),
            text(notice.clone()).size(12.5).wrap().line_height(1.35).width(Fill).into(),
        ];
        if let Some(undo) = &app.memory_undo {
            let undo_label = match undo {
                crate::app::MemoryUndo::DeletedNote(_) => "Undo",
                crate::app::MemoryUndo::DroppedTable { .. } => "Restore snapshot",
            };
            notice_items.push(button(undo_label).compact().on_press(Msg::MemoryUndo).into());
        }
        sections.push(
            container(row_of(notice_items).spacing(8.0).align(Align::Center).width(Fill))
                .padding([10.0, 14.0])
                .fill(Tone::Chrome)
                .border(Edge::Line)
                .width(Fill)
                .into(),
        );
    }

    if !app.states.is_empty() {
        let state_rows: Vec<Element<Msg>> = app
            .states
            .iter()
            .enumerate()
            .flat_map(|(i, s)| {
                let line: Element<Msg> = row![
                    column![
                        row![tag(&s.scope, Role::Accent), text(s.key.clone()).size(12.5).weight(600.0)].spacing(6.0),
                        text(s.value.clone()).size(13.0).wrap().line_height(1.35),
                    ]
                    .spacing(4.0)
                    .width(Fill),
                    button("Clear").compact().on_press(Msg::MemoryClearState(s.scope.clone(), s.key.clone())),
                ]
                .spacing(12.0)
                .align(Align::Center)
                .padding([10.0, 14.0])
                .width(Fill)
                .into();
                let rule: Option<Element<Msg>> = (i > 0).then(|| divider().edge(Edge::Line).into());
                rule.into_iter().chain(std::iter::once(line))
            })
            .collect();
        sections.push(
            column![
                aizome_kit::caption("Working state"),
                container(column_of(state_rows).width(Fill)).fill(Tone::Chrome).border(Edge::Line).width(Fill),
            ]
            .spacing(6.0)
            .width(Fill)
            .into(),
        );
    }

    let body: Element<Msg> = if app.notes.is_empty() {
        container(
            column![
                icon(Icon::NotebookPen).size(22.0).role(Role::Text3),
                text("Nothing remembered yet.").size(14.0).weight(600.0),
                text(
                    "When you tell Tasuke something worth keeping, such as your WoW character or printer, \
                     it notes it here, and you can search or remove it whenever you like."
                )
                .size(12.5)
                .role(Role::Text3)
                .wrap()
                .line_height(1.4)
                .center(),
            ]
            .spacing(8.0)
            .align(Align::Center)
            .max_width(420.0),
        )
        .center()
        .padding([32.0, 0.0])
        .width(Fill)
        .into()
    } else {
        let q = app.memory_search.trim();
        let scope_filter = app.memory_scope_filter.as_deref();
        let mut notes: Vec<&crate::app::Note> = app
            .notes
            .iter()
            .filter(|n| match scope_filter {
                None => true,
                Some("global") => n.global,
                Some(pid) => n.projects.iter().any(|p| p == pid),
            })
            .filter(|n| matches_memory_query(n, &app.projects, q))
            .collect();
        notes.sort_by_key(|n| (std::cmp::Reverse(n.pinned), std::cmp::Reverse(n.created)));

        let search_bar = search_field(&app.memory_search)
            .placeholder("Search notes, @projects, categories, or #tags…")
            .on_change(Msg::MemorySearch)
            .width(Fill)
            .id("memory-search");

        let list: Element<Msg> = if notes.is_empty() {
            container(text("No notes match that search.").size(13.0).role(Role::Text3))
                .padding([18.0, 14.0])
                .fill(Tone::Chrome)
                .border(Edge::Line)
                .width(Fill)
                .into()
        } else {
            let rows: Vec<Element<Msg>> = notes
                .iter()
                .enumerate()
                .flat_map(|(i, n)| {
                    let mut meta: Vec<Element<Msg>> =
                        vec![text(format!("Noted {}", clock.when(n.created))).size(11.5).role(Role::Text3).into()];
                    if n.pinned {
                        meta.push(tag("pinned", Role::Accent));
                    }
                    if n.global && (!n.projects.is_empty() || !n.sessions.is_empty()) {
                        meta.push(tag("global", Role::Text2));
                    }
                    for p in &n.projects {
                        meta.push(tag(&format!("@{p}"), Role::Accent));
                    }
                    if n.sessions.len() == 1 {
                        meta.push(tag("1 session", Role::Text2));
                    } else if n.sessions.len() > 1 {
                        meta.push(tag(&format!("{} sessions", n.sessions.len()), Role::Text2));
                    }
                    if !n.category.is_empty() && n.category != "general" {
                        meta.push(tag(&n.category, Role::Text2));
                    }
                    for t in &n.tags {
                        meta.push(tag(&format!("#{t}"), Role::Text3));
                    }
                    let line: Element<Msg> = row![
                        column![
                            text(n.text.clone()).size(13.5).wrap().line_height(1.4),
                            row_of(meta).spacing(6.0),
                        ]
                        .spacing(4.0)
                        .width(Fill),
                        icon_button(Icon::Trash)
                            .on_press(Msg::Forget(n.id.clone()))
                            .tooltip("Forget this note"),
                    ]
                    .spacing(12.0)
                    .align(Align::Center)
                    .padding([10.0, 14.0])
                    .width(Fill)
                    .key(n.id.clone())
                    .into();
                    let rule: Option<Element<Msg>> = (i > 0).then(|| divider().edge(Edge::Line).into());
                    rule.into_iter().chain(std::iter::once(line))
                })
                .collect();
            container(column_of(rows).width(Fill)).fill(Tone::Chrome).border(Edge::Line).width(Fill).into()
        };

        let count = if q.is_empty() && scope_filter.is_none() {
            match app.notes.len() {
                1 => "1 note".to_owned(),
                n => format!("{n} notes"),
            }
        } else {
            format!("{} of {} notes", notes.len(), app.notes.len())
        };
        let mut note_col: Vec<Element<Msg>> = vec![row![aizome_kit::caption(count), spacer()].width(Fill).into()];
        if !app.projects.is_empty() {
            let scope_sel = match scope_filter {
                None => Some(0),
                Some("global") => Some(1),
                _ => None,
            };
            let mut filters: Vec<Element<Msg>> = vec![
                segmented(["All", "Global"], scope_sel)
                    .on_select(|i| {
                        if i == 1 {
                            Msg::MemoryScopeFilter(Some("global".into()))
                        } else {
                            Msg::MemoryScopeFilter(None)
                        }
                    })
                    .into(),
            ];
            let project_filter = scope_filter.filter(|s| *s != "global");
            let picker_open =
                app.project_picker.as_ref().is_some_and(|p| p.target == ProjectPickerTarget::MemoryFilter);
            let proj_label = match project_filter {
                Some(pid) => app.project_name(pid).to_owned(),
                None => "Filter by project…".to_owned(),
            };
            filters.push(selector_trigger(
                &proj_label,
                project_filter.is_some(),
                picker_open,
                Msg::ProjectPickerOpen(ProjectPickerTarget::MemoryFilter),
                "memory-filter-project-trigger",
            ));
            if project_filter.is_some() {
                filters.push(
                    icon_button(Icon::X)
                        .on_press(Msg::MemoryScopeFilter(None))
                        .tooltip("Show all memories")
                        .into(),
                );
            }
            note_col.push(row_of(filters).spacing(6.0).align(Align::Center).into());
        }
        note_col.push(search_bar.into());
        note_col.push(list);
        note_col.push(
            row![
                icon(Icon::Info).size(13.0).role(Role::Text3),
                text("Tasuke adds global, project, and session memories when asked, and searches them automatically.")
                    .size(12.0)
                    .role(Role::Text3)
                    .wrap()
                    .line_height(1.4),
            ]
            .spacing(8.0)
            .padding([8.0, 2.0, 0.0, 2.0])
            .into(),
        );
        column_of(note_col).spacing(8.0).width(Fill).into()
    };

    sections.push(body);

    if !app.tables.is_empty() {
        let table_rows: Vec<Element<Msg>> = app
            .tables
            .iter()
            .enumerate()
            .flat_map(|(i, t)| {
                let row_label = match t.row_count {
                    1 => "1 row".to_owned(),
                    n => format!("{n} rows"),
                };
                let cols = if t.columns.is_empty() {
                    "(no columns)".to_owned()
                } else {
                    t.columns.join(", ")
                };
                let line: Element<Msg> = row![
                    column![
                        row![
                            text(t.name.clone()).size(13.5).weight(600.0),
                            tag(&t.kind, Role::Accent),
                            tag(&row_label, Role::Text3),
                        ]
                        .spacing(6.0),
                        text(cols).size(12.0).role(Role::Text2).wrap().line_height(1.35),
                    ]
                    .spacing(4.0)
                    .width(Fill),
                    button("Drop").destructive().compact().on_press(Msg::MemoryDropTable(t.name.clone())),
                ]
                .spacing(12.0)
                .align(Align::Center)
                .padding([10.0, 14.0])
                .width(Fill)
                .key(format!("table-{}", t.name))
                .into();
                let rule: Option<Element<Msg>> = (i > 0).then(|| divider().edge(Edge::Line).into());
                rule.into_iter().chain(std::iter::once(line))
            })
            .collect();
        sections.push(
            column![
                aizome_kit::caption(format!("Structured tables ({})", app.tables.len())),
                container(column_of(table_rows).width(Fill)).fill(Tone::Chrome).border(Edge::Line).width(Fill),
            ]
            .spacing(6.0)
            .width(Fill)
            .into(),
        );
    }

    // Multi-interval backups & safety snapshots.
    {
        let mut tier_pills: Vec<Element<Msg>> = Vec::new();
        for tier in ["safety", "manual", "recent", "hourly", "daily", "weekly", "monthly"] {
            let n = app.snapshots.iter().filter(|s| s.tier == tier).count();
            if n > 0 {
                let role = if tier == "safety" || tier == "manual" { Role::Accent } else { Role::Text2 };
                tier_pills.push(tag(&format!("{tier}: {n}"), role));
            }
        }
        let snap_intro = row![
            text(
                "Automatic safety backups run before destructive table changes, alongside rolling recent, hourly, daily, \
                 weekly, and monthly snapshots. Restoring always saves your current state first."
            )
            .size(12.0)
            .role(Role::Text3)
            .wrap()
            .line_height(1.35)
            .width(Fill),
            button("Save snapshot")
                .icon(Icon::HardDriveDownload)
                .compact()
                .on_press(Msg::MemorySaveSnapshot),
        ]
        .spacing(12.0)
        .align(Align::Center)
        .width(Fill);

        let mut panel_rows: Vec<Element<Msg>> = vec![
            container(snap_intro).padding([12.0, 14.0]).width(Fill).into(),
        ];
        if !tier_pills.is_empty() {
            panel_rows.push(container(row_of(tier_pills).spacing(6.0)).padding([0.0, 14.0, 12.0, 14.0]).width(Fill).into());
        }
        if !app.snapshots.is_empty() {
            let shown = app.snapshots.iter().take(10);
            for s in shown {
                let mut meta: Vec<Element<Msg>> = vec![
                    tag(&s.tier, if s.tier == "safety" { Role::Accent } else { Role::Text2 }),
                    text(clock.when(s.created)).size(11.5).role(Role::Text3).into(),
                    text(format_bytes(s.bytes)).size(11.5).role(Role::Text3).into(),
                ];
                if let Some(lbl) = &s.label {
                    meta.push(tag(lbl, Role::Text3));
                }
                let confirming = app.memory_confirm_restore.as_deref() == Some(s.filename.as_str());
                let action: Element<Msg> = if confirming {
                    row![
                        button("Confirm restore")
                            .destructive()
                            .compact()
                            .on_press(Msg::MemoryRestoreSnapshot(s.filename.clone())),
                        button("Cancel").compact().on_press(Msg::MemoryCancelRestoreSnapshot),
                    ]
                    .spacing(6.0)
                    .align(Align::Center)
                    .into()
                } else {
                    button("Restore")
                        .icon(Icon::RotateCw)
                        .compact()
                        .on_press(Msg::MemoryRequestRestoreSnapshot(s.filename.clone()))
                        .into()
                };
                panel_rows.push(divider().edge(Edge::Line).into());
                panel_rows.push(
                    row![
                        column![
                            text(s.filename.clone()).size(12.5).weight(600.0),
                            row_of(meta).spacing(6.0),
                        ]
                        .spacing(3.0)
                        .width(Fill),
                        action,
                    ]
                    .spacing(12.0)
                    .align(Align::Center)
                    .padding([10.0, 14.0])
                    .width(Fill)
                    .key(format!("snap-{}", s.filename))
                    .into(),
                );
            }
        }
        sections.push(
            column![
                aizome_kit::caption(format!("Backups & snapshots ({})", app.snapshots.len())),
                container(column_of(panel_rows).width(Fill))
                    .fill(Tone::Chrome)
                    .border(Edge::Line)
                    .width(Fill),
            ]
            .spacing(6.0)
            .width(Fill)
            .into(),
        );
    }

    scroll(
        container(column_of(sections).spacing(18.0).max_width(WIDE))
            .align_x(Align::Center)
            .padding([24.0, 32.0, 32.0, 32.0])
            .width(Fill),
    )
    .key("memory")
    .into()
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

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

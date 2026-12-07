//! Projects: named workspaces grouping code directories and repositories
//! picked through Hako so conversations automatically know the right working
//! directory, git branch, top-level files, and project-scoped SQLite memories.

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, row as row_of, stack as stack_of};
use aizome_kit::{column, row};

use super::WIDE;
use super::models::tag;
use crate::app::{
    Msg, Page, PickFolderTarget, ProjectItem, ProjectPathItem, ProjectPickerState, ProjectPickerTarget, Tasuke,
};

pub fn view(app: &Tasuke) -> Element<Msg> {
    let pick_label = if app.project_picking { "Choosing in Hako…" } else { "Add Project from Folder…" };

    let mut header_row = row![
        column![
            text("Projects").size(22.0).weight(700.0),
            text(
                "Attach repositories and folders so conversations know your working directory, git branch, and \
                 project memories."
            )
            .size(13.0)
            .role(Role::Text2)
            .wrap()
            .line_height(1.4),
        ]
        .spacing(4.0)
        .width(Fill),
    ]
    .spacing(12.0)
    .align(Align::Start)
    .width(Fill);

    if !app.projects.is_empty() && !app.project_editor_open {
        header_row = header_row.push(
            button("Create Manually")
                .icon(Icon::Plus)
                .on_press(Msg::ProjectOpenNew)
                .id("projects-header-manual"),
        );
        header_row = header_row.push(
            button(pick_label)
                .icon(Icon::FolderPlus)
                .primary()
                .enabled(!app.project_picking)
                .on_press(Msg::ProjectPickFolders(PickFolderTarget::Draft))
                .id("projects-header-pick"),
        );
    }

    let mut sections: Vec<Element<Msg>> = vec![header_row.into()];

    if let Some(notice) = &app.project_notice {
        sections.push(
            container(
                row![
                    icon(Icon::Info).size(14.0).role(Role::Accent),
                    text(notice.clone()).size(12.5).wrap().line_height(1.35).width(Fill),
                ]
                .spacing(8.0)
                .align(Align::Center)
                .width(Fill),
            )
            .padding([9.0, 14.0])
            .fill(Tone::Chrome)
            .border(Edge::Line)
            .width(Fill)
            .into(),
        );
    }

    if app.project_editor_open {
        sections.push(editor_card(app));
    }

    if app.projects.is_empty() {
        if !app.project_editor_open {
            sections.push(empty_hero(app));
        }
    } else {
        let visible = app.projects_mru(&app.project_filter);
        let filter_trimmed = app.project_filter.trim();
        let count_text = if filter_trimmed.is_empty() {
            match app.projects.len() {
                1 => "1 project · recent first".to_owned(),
                n => format!("{n} projects · recent first"),
            }
        } else {
            format!("{} of {} projects", visible.len(), app.projects.len())
        };
        sections.push(
            row![
                search_field(&app.project_filter)
                    .placeholder("Filter projects by name, @slug, or folder…")
                    .on_change(Msg::ProjectListFilter)
                    .width(Fill)
                    .id("projects-list-filter"),
                text(count_text).size(12.0).role(Role::Text3),
            ]
            .spacing(12.0)
            .align(Align::Center)
            .width(Fill)
            .into(),
        );
        if visible.is_empty() {
            sections.push(
                container(
                    row![
                        icon(Icon::Search).size(15.0).role(Role::Text3),
                        text(format!("No projects match \"{filter_trimmed}\"."))
                            .size(13.0)
                            .role(Role::Text2)
                            .width(Fill),
                        button("Clear filter")
                            .compact()
                            .on_press(Msg::ProjectListFilter(String::new())),
                    ]
                    .spacing(10.0)
                    .align(Align::Center)
                    .width(Fill),
                )
                .padding([16.0, 16.0])
                .fill(Tone::Chrome)
                .border(Edge::Line)
                .width(Fill)
                .into(),
            );
        } else {
            let cards: Vec<Element<Msg>> = visible.into_iter().map(|p| project_card(app, p)).collect();
            sections.push(column_of(cards).spacing(14.0).width(Fill).into());
        }
    }

    scroll(
        container(column_of(sections).spacing(20.0).max_width(WIDE))
            .align_x(Align::Center)
            .padding([24.0, 32.0, 32.0, 32.0])
            .width(Fill),
    )
    .key("projects")
    .into()
}

fn empty_hero(app: &Tasuke) -> Element<Msg> {
    let pick_label = if app.project_picking { "Choosing folder…" } else { "Choose Folder…" };
    container(
        column![
            container(icon(Icon::FolderGit).size(26.0).role(Role::Accent))
                .padding(12.0)
                .fill(Tone::Raised)
                .border(Edge::Line),
            text("Add your first project").size(16.0).weight(700.0),
            text(
                "Pick one or more code or repository folders using the file manager (Hako). Tasuke detects git \
                 branches and key files automatically, sets the working directory for commands, and keeps project \
                 memories organized."
            )
            .size(13.0)
            .role(Role::Text2)
            .wrap()
            .line_height(1.45)
            .center(),
            row![
                button(pick_label)
                    .icon(Icon::FolderPlus)
                    .primary()
                    .enabled(!app.project_picking)
                    .on_press(Msg::ProjectPickFolders(PickFolderTarget::Draft))
                    .id("project-empty-pick"),
                button("Create Manually")
                    .icon(Icon::Plus)
                    .on_press(Msg::ProjectOpenNew)
                    .id("project-empty-manual"),
            ]
            .spacing(10.0)
            .align(Align::Center),
        ]
        .spacing(12.0)
        .align(Align::Center)
        .max_width(480.0),
    )
    .center()
    .padding([40.0, 28.0])
    .fill(Tone::Chrome)
    .border(Edge::Line)
    .width(Fill)
    .into()
}

fn editor_card(app: &Tasuke) -> Element<Msg> {
    let heading = match &app.project_editing_id {
        Some(id) => format!("Edit project @{id}"),
        None => "New project".to_owned(),
    };
    let can_save = !app.project_draft_name.trim().is_empty();
    let pick_label = if app.project_picking {
        "Choosing in Hako…"
    } else if app.project_draft_folders.is_empty() {
        "Choose Folder…"
    } else {
        "Add Folder…"
    };

    let mut choose_btn = button(pick_label)
        .icon(Icon::FolderPlus)
        .compact()
        .enabled(!app.project_picking)
        .on_press(Msg::ProjectPickFolders(PickFolderTarget::Draft))
        .id("project-draft-pick");
    if app.project_draft_folders.is_empty() {
        choose_btn = choose_btn.primary();
    }

    let folder_list: Element<Msg> = if app.project_draft_folders.is_empty() {
        container(
            row![
                icon(Icon::Folder).size(14.0).role(Role::Text3),
                text("No folders attached yet. Choose one or more directories using the file manager (Hako).")
                    .size(12.5)
                    .role(Role::Text3)
                    .wrap()
                    .width(Fill),
            ]
            .spacing(8.0)
            .align(Align::Center)
            .width(Fill),
        )
        .padding([12.0, 14.0])
        .fill(Tone::Surface)
        .border(Edge::Line)
        .width(Fill)
        .into()
    } else {
        let multi = app.project_draft_folders.len() > 1;
        let mut rows: Vec<Element<Msg>> = Vec::new();
        for (idx, item) in app.project_draft_folders.iter().enumerate() {
            if idx > 0 {
                rows.push(divider().edge(Edge::Line).into());
            }
            rows.push(draft_folder_row(idx, item, multi));
        }
        container(column_of(rows).spacing(8.0).width(Fill))
            .padding([10.0, 12.0])
            .fill(Tone::Surface)
            .border(Edge::Line)
            .width(Fill)
            .into()
    };

    let folder_overlaps: Vec<(String, String)> = app
        .project_draft_folders
        .iter()
        .filter_map(|df| {
            app.projects
                .iter()
                .find(|p| {
                    app.project_editing_id.as_deref() != Some(p.id.as_str())
                        && p.paths.iter().any(|ep| ep.path == df.path)
                })
                .map(|p| (shorten_home(&df.path), format!("{} (@{})", p.name, p.id)))
        })
        .collect();

    let mut folder_section_items: Vec<Element<Msg>> = vec![
        row![
            column![
                field_label("Folders"),
                text("First folder sets the default working directory for commands.")
                    .size(11.5)
                    .role(Role::Text3),
            ]
            .spacing(2.0)
            .width(Fill),
            choose_btn,
        ]
        .spacing(10.0)
        .align(Align::Center)
        .width(Fill)
        .into(),
        folder_list,
    ];
    for (folder_disp, owner) in folder_overlaps {
        folder_section_items.push(
            container(
                row![
                    icon(Icon::TriangleAlert).size(14.0).role(Role::Warning),
                    text(format!("{folder_disp} already belongs to {owner}."))
                        .size(12.0)
                        .wrap()
                        .width(Fill),
                ]
                .spacing(8.0)
                .align(Align::Center)
                .width(Fill),
            )
            .padding([8.0, 10.0])
            .fill(Tone::Sunk)
            .border(Edge::Line)
            .width(Fill)
            .into(),
        );
    }

    let save_btn = button(if app.project_editing_id.is_some() { "Save Changes" } else { "Create Project" })
        .icon(Icon::Check)
        .primary()
        .enabled(can_save)
        .on_press(Msg::ProjectCreate)
        .id("project-save");

    container(
        column![
            row![
                icon(Icon::FolderGit).size(15.0).role(Role::Accent),
                text(heading).size(15.0).weight(700.0),
                spacer(),
                icon_button(Icon::X)
                    .on_press(Msg::ProjectCancelEdit)
                    .tooltip("Close editor")
                    .id("project-cancel"),
            ]
            .spacing(8.0)
            .align(Align::Center)
            .width(Fill),
            divider().edge(Edge::Line),
            column![
                field_label("Name"),
                text_field(&app.project_draft_name)
                    .placeholder("e.g. WoW Quest Pilot")
                    .on_change(Msg::ProjectDraftName)
                    .on_submit(Msg::ProjectCreate)
                    .width(Fill)
                    .id("project-name"),
            ]
            .spacing(5.0)
            .width(Fill),
            column![
                field_label("Description (optional)"),
                text_field(&app.project_draft_desc)
                    .placeholder("What this project contains or how Tasuke should think about it")
                    .on_change(Msg::ProjectDraftDesc)
                    .on_submit(Msg::ProjectCreate)
                    .width(Fill)
                    .id("project-desc"),
            ]
            .spacing(5.0)
            .width(Fill),
            column_of(folder_section_items).spacing(6.0).width(Fill),
            row![spacer(), button("Cancel").on_press(Msg::ProjectCancelEdit), save_btn]
                .spacing(8.0)
                .align(Align::Center)
                .width(Fill),
        ]
        .spacing(14.0)
        .width(Fill),
    )
    .padding([16.0, 18.0])
    .fill(Tone::Chrome)
    .border(Edge::Line2)
    .width(Fill)
    .into()
}

fn draft_folder_row(idx: usize, item: &ProjectPathItem, multi: bool) -> Element<Msg> {
    let icon_kind = if item.git_branch.is_some() { Icon::FolderGit } else { Icon::Folder };
    let icon_role = if item.exists { Role::Accent } else { Role::Warning };
    let display = shorten_home(&item.path);

    let mut cols: Vec<Element<Msg>> = vec![
        icon(icon_kind).size(14.0).role(icon_role).into(),
        text(display).size(12.5).weight(500.0).into(),
    ];
    if let Some(br) = &item.git_branch {
        cols.push(branch_badge(br));
    }
    if !item.exists {
        cols.push(tag("missing", Role::Warning));
    }
    if multi && idx == 0 {
        cols.push(tag("Primary", Role::Accent));
    }
    cols.push(spacer().into());
    if multi && idx > 0 {
        cols.push(
            button("Make primary")
                .compact()
                .on_press(Msg::ProjectDraftMakePrimary(idx))
                .into(),
        );
    }
    cols.push(
        icon_button(Icon::X)
            .on_press(Msg::ProjectDraftRemoveFolder(idx))
            .tooltip("Remove folder")
            .into(),
    );
    row_of(cols).spacing(8.0).align(Align::Center).width(Fill).into()
}

fn project_card(app: &Tasuke, p: &ProjectItem) -> Element<Msg> {
    let conv_count = app.conversations.iter().filter(|c| c.project.as_deref() == Some(&p.id)).count();
    let mem_count = app.notes.iter().filter(|n| n.projects.iter().any(|np| np == &p.id)).count();

    let mut meta: Vec<Element<Msg>> = vec![tag(&format!("@{}", p.id), Role::Accent)];
    if conv_count > 0 {
        meta.push(tag(&format!("{conv_count} chat{}", if conv_count == 1 { "" } else { "s" }), Role::Text2));
    }
    if mem_count > 0 {
        meta.push(tag(&format!("{mem_count} note{}", if mem_count == 1 { "" } else { "s" }), Role::Text2));
    }

    let mut body: Vec<Element<Msg>> = vec![
        row![
            container(icon(Icon::FolderGit).size(16.0).role(Role::Accent))
                .padding(7.0)
                .fill(Tone::Raised)
                .border(Edge::Line),
            column![
                text(p.name.clone()).size(15.0).weight(700.0),
                row_of(meta).spacing(6.0).align(Align::Center),
            ]
            .spacing(4.0)
            .width(Fill),
            button("New chat")
                .icon(Icon::MessageSquare)
                .compact()
                .on_press(Msg::NewProjectConversation(p.id.clone())),
            button("Edit").icon(Icon::Pencil).compact().on_press(Msg::ProjectEdit(p.id.clone())),
            icon_button(Icon::Trash)
                .on_press(Msg::ProjectDelete(p.id.clone()))
                .tooltip("Remove project"),
        ]
        .spacing(8.0)
        .align(Align::Center)
        .width(Fill)
        .into(),
    ];

    if app.project_pending_delete.as_deref() == Some(p.id.as_str()) {
        let impact = match (conv_count, mem_count) {
            (0, 0) => format!("Remove “{}”?", p.name),
            (c, 0) => format!(
                "Remove “{}”? {c} chat{} will be detached.",
                p.name,
                if c == 1 { "" } else { "s" }
            ),
            (0, m) => format!(
                "Remove “{}”? {m} note{} will become global.",
                p.name,
                if m == 1 { "" } else { "s" }
            ),
            (c, m) => format!(
                "Remove “{}”? {c} chat{} will be detached; {m} note{} will become global.",
                p.name,
                if c == 1 { "" } else { "s" },
                if m == 1 { "" } else { "s" }
            ),
        };
        body.push(
            container(
                row![
                    icon(Icon::TriangleAlert).size(14.0).role(Role::Warning),
                    text(impact).size(12.5).wrap().width(Fill),
                    button("Remove project")
                        .primary()
                        .compact()
                        .on_press(Msg::ProjectDeleteConfirm(p.id.clone()))
                        .id("project-delete-confirm"),
                    button("Cancel")
                        .compact()
                        .on_press(Msg::ProjectDeleteCancel)
                        .id("project-delete-cancel"),
                ]
                .spacing(8.0)
                .align(Align::Center)
                .width(Fill),
            )
            .padding([9.0, 12.0])
            .fill(Tone::Sunk)
            .border(Edge::Line2)
            .width(Fill)
            .into(),
        );
    }

    if !p.description.is_empty() {
        body.push(text(p.description.clone()).size(12.5).role(Role::Text2).wrap().line_height(1.4).into());
    }

    let multi = p.paths.len() > 1;
    let mut folder_rows: Vec<Element<Msg>> = Vec::new();
    if p.paths.is_empty() {
        folder_rows.push(
            row![
                icon(Icon::Folder).size(13.5).role(Role::Text3),
                text("No folders attached yet.").size(12.0).role(Role::Text3),
            ]
            .spacing(8.0)
            .align(Align::Center)
            .into(),
        );
    } else {
        for (idx, item) in p.paths.iter().enumerate() {
            if idx > 0 {
                folder_rows.push(divider().edge(Edge::Line).into());
            }
            let icon_kind = if item.git_branch.is_some() { Icon::FolderGit } else { Icon::Folder };
            let icon_role = if item.exists { Role::Accent } else { Role::Warning };
            let mut r: Vec<Element<Msg>> = vec![
                icon(icon_kind).size(14.0).role(icon_role).into(),
                text(shorten_home(&item.path)).size(12.5).into(),
            ];
            if let Some(br) = &item.git_branch {
                r.push(branch_badge(br));
            }
            if !item.exists {
                r.push(tag("missing", Role::Warning));
            }
            if multi && idx == 0 {
                r.push(tag("Primary", Role::Text2));
            }
            r.push(spacer().into());
            r.push(
                icon_button(Icon::FolderOpen)
                    .on_press(Msg::ProjectOpenInHako(item.path.clone()))
                    .tooltip("Open folder in Hako")
                    .into(),
            );
            if multi {
                r.push(
                    icon_button(Icon::X)
                        .on_press(Msg::ProjectRemoveFolder(p.id.clone(), item.path.clone()))
                        .tooltip("Remove folder from project")
                        .into(),
                );
            }
            folder_rows.push(row_of(r).spacing(8.0).align(Align::Center).width(Fill).into());
        }
    }

    let add_label = if app.project_picking { "Choosing in Hako…" } else { "Add folder in Hako…" };
    body.push(
        container(column_of(folder_rows).spacing(8.0).width(Fill))
            .padding([10.0, 12.0])
            .fill(Tone::Surface)
            .border(Edge::Line)
            .width(Fill)
            .into(),
    );
    body.push(
        row![
            button(add_label)
                .icon(Icon::FolderPlus)
                .compact()
                .enabled(!app.project_picking)
                .on_press(Msg::ProjectPickFolders(PickFolderTarget::Project(p.id.clone()))),
            spacer(),
        ]
        .width(Fill)
        .into(),
    );

    container(column_of(body).spacing(12.0).width(Fill))
        .padding([16.0, 18.0])
        .fill(Tone::Chrome)
        .border(Edge::Line)
        .width(Fill)
        .key(p.id.as_str())
        .into()
}

/// Compact pop-up trigger button that opens the searchable MRU project picker.
/// Constant width regardless of how many projects exist.
pub(crate) fn selector_trigger(
    label: &str,
    active: bool,
    open: bool,
    on_press: Msg,
    id: &'static str,
) -> Element<Msg> {
    let lead_role = if active || open { Role::Accent } else { Role::Text3 };
    let text_role = if active { Role::Text } else { Role::Text2 };
    let border = if open {
        Edge::Focus
    } else if active {
        Edge::Line2
    } else {
        Edge::Line
    };
    let chip = container(
        row![
            icon(Icon::FolderGit).size(13.5).role(lead_role),
            text(label.to_owned()).size(12.5).weight(if active { 600.0 } else { 500.0 }).role(text_role),
            icon(Icon::ChevronsUpDown).size(13.0).role(Role::Text3),
        ]
        .spacing(6.0)
        .align(Align::Center),
    )
    .padding([4.0, 9.0])
    .fill(Tone::Raised)
    .border(border)
    .bevel();
    mouse_area(chip)
        .on_press(on_press)
        .cursor(aizome_kit::sidestep_ui::Cursor::Pointer)
        .id(id)
        .into()
}

/// Floating searchable MRU project picker overlay mounted in `ui/mod.rs`.
pub(crate) fn picker_overlay(app: &Tasuke, picker: &ProjectPickerState) -> Element<Msg> {
    let clock = app.clock();
    let q_trim = picker.query.trim();
    let q_lo = q_trim.to_ascii_lowercase();
    let matches = app.projects_mru(&picker.query);

    let (title, current_id, anchor_align, top_pad, left_pad) = match picker.target {
        ProjectPickerTarget::Conversation(cid) => {
            let cur = app.conversation(cid).and_then(|c| c.project.as_deref());
            ("Switch project", cur, Align::Start, 48.0, 28.0)
        }
        ProjectPickerTarget::MemoryDraft => {
            ("Save note to", app.memory_draft_project.as_deref(), Align::Center, 132.0, 20.0)
        }
        ProjectPickerTarget::MemoryFilter => {
            ("Filter memory by project", app.memory_scope_filter.as_deref(), Align::Center, 132.0, 20.0)
        }
    };

    let choices = app.picker_choices(picker);
    let active_key = choices.get(picker.highlighted).map(|(k, _)| k.as_str());

    let mut rows: Vec<Element<Msg>> = Vec::new();
    let mut special_added = false;
    let matches_kw = |kws: &[&str]| q_lo.is_empty() || kws.iter().any(|k| k.contains(&q_lo));

    match picker.target {
        ProjectPickerTarget::Conversation(_) => {
            if matches_kw(&["none", "no project", "clear", "detach", "general"]) {
                rows.push(special_picker_row(
                    "__none__",
                    "No project",
                    "General conversation without repository context",
                    current_id.is_none(),
                    picker.hovered.as_deref() == Some("__none__") || active_key == Some("__none__"),
                    None,
                ));
                special_added = true;
            }
        }
        ProjectPickerTarget::MemoryDraft => {
            if matches_kw(&["global", "all sessions", "shared", "none"]) {
                rows.push(special_picker_row(
                    "__global__",
                    "Global (all sessions)",
                    "Shared across every conversation and project",
                    current_id.is_none(),
                    picker.hovered.as_deref() == Some("__global__") || active_key == Some("__global__"),
                    None,
                ));
                special_added = true;
            }
        }
        ProjectPickerTarget::MemoryFilter => {
            if matches_kw(&["all", "all memories", "everything"]) {
                rows.push(special_picker_row(
                    "__all__",
                    "All memories",
                    "Global, project, and session notes",
                    current_id.is_none(),
                    picker.hovered.as_deref() == Some("__all__") || active_key == Some("__all__"),
                    None,
                ));
                special_added = true;
            }
            if matches_kw(&["global", "global only", "shared"]) {
                rows.push(special_picker_row(
                    "__global__",
                    "Global only",
                    "Notes shared across all sessions",
                    current_id == Some("global"),
                    picker.hovered.as_deref() == Some("__global__") || active_key == Some("__global__"),
                    Some("global".to_owned()),
                ));
                special_added = true;
            }
        }
    }

    if !matches.is_empty() {
        if special_added {
            rows.push(container(divider().edge(Edge::Line)).padding([4.0, 4.0]).width(Fill).into());
        }
        let section_title = if q_trim.is_empty() {
            "PROJECTS".to_owned()
        } else {
            format!("MATCHING PROJECTS ({})", matches.len())
        };
        rows.push(
            container(text(section_title).size(10.5).weight(600.0).role(Role::Text3))
                .padding([2.0, 10.0, 4.0, 10.0])
                .width(Fill)
                .into(),
        );
        for proj in &matches {
            let selected = current_id == Some(proj.id.as_str());
            let is_active = active_key == Some(proj.id.as_str());
            let hovered = picker.hovered.as_deref() == Some(proj.id.as_str()) || is_active;
            let recency = app.project_recency(proj);
            let when = (recency > 0).then(|| clock.brief(recency));
            let enter_hint = is_active;
            rows.push(project_picker_row(proj, selected, hovered, enter_hint, when));
        }
    } else if !special_added {
        rows.push(
            container(
                column![
                    icon(Icon::Search).size(16.0).role(Role::Text3),
                    text(format!("No projects match \"{q_trim}\".")).size(12.5).role(Role::Text2),
                    text("Try a project name, @slug, folder path, or git branch.")
                        .size(11.5)
                        .role(Role::Text3),
                ]
                .spacing(4.0)
                .align(Align::Center),
            )
            .center()
            .padding([22.0, 12.0])
            .width(Fill)
            .into(),
        );
    }

    let list_body = scroll(column_of(rows).spacing(2.0).width(Fill))
        .height(Shrink)
        .max_height(320.0)
        .width(Fill)
        .key("project-picker-list");

    let footer_summary = if q_trim.is_empty() {
        let base = match app.projects.len() {
            1 => "1 project".to_owned(),
            n => format!("{n} projects"),
        };
        if matches.len() > 5 { format!("{base} · scroll or ↑↓") } else { base }
    } else {
        format!("{} of {} projects", matches.len(), app.projects.len())
    };

    let panel = container(
        column![
            row![
                icon(Icon::FolderGit).size(14.5).role(Role::Accent),
                text(title).size(13.5).weight(700.0),
                spacer(),
                text("Recent first").size(11.0).role(Role::Text3),
                icon_button(Icon::X)
                    .cancel()
                    .on_press(Msg::ProjectPickerClose)
                    .tooltip("Close (Esc)")
                    .id("project-picker-close"),
            ]
            .spacing(8.0)
            .align(Align::Center)
            .width(Fill),
            search_field(&picker.query)
                .placeholder("Filter by project name, @slug, or folder…")
                .on_change(Msg::ProjectPickerQuery)
                .on_arrow(Msg::ProjectPickerMove)
                .on_submit(Msg::ProjectPickerSubmit)
                .width(Fill)
                .id("project-picker-search"),
            list_body,
            divider().edge(Edge::Line),
            row![
                text(footer_summary).size(11.5).role(Role::Text3),
                spacer(),
                button("Manage projects…")
                    .icon(Icon::FolderGit)
                    .compact()
                    .on_press(Msg::Show(Page::Projects)),
            ]
            .spacing(8.0)
            .align(Align::Center)
            .width(Fill),
        ]
        .spacing(9.0)
        .padding([12.0, 12.0, 10.0, 12.0])
        .width(Fill),
    )
    .floating()
    .width(440.0);

    let backdrop = mouse_area(
        container(space(0.0))
            .fill(Tone::Color(Color::BLACK.with_alpha(0.14)))
            .width(Fill)
            .height(Fill),
    )
    .on_press(Msg::ProjectPickerClose)
    .width(Fill)
    .height(Fill);

    let positioned = container(panel)
        .padding([top_pad, 20.0, 20.0, left_pad])
        .align_x(anchor_align)
        .align_y(Align::Start)
        .width(Fill)
        .height(Fill);

    stack_of(vec![backdrop.into(), positioned.into()]).width(Fill).height(Fill).into()
}

fn special_picker_row(
    key: &'static str,
    label: &str,
    detail: &str,
    selected: bool,
    hovered: bool,
    choice: Option<String>,
) -> Element<Msg> {
    let lead_icon = if selected { Icon::Check } else { Icon::CircleMinus };
    let lead_role = if selected { Role::Accent } else { Role::Text3 };
    let mut row_box = container(
        row![
            icon(lead_icon).size(14.0).role(lead_role),
            column![
                text(label.to_owned()).size(13.0).weight(if selected { 600.0 } else { 500.0 }),
                text(detail.to_owned()).size(11.5).role(Role::Text3),
            ]
            .spacing(1.5)
            .width(Fill),
        ]
        .spacing(10.0)
        .align(Align::Center)
        .width(Fill),
    )
    .padding([7.0, 10.0])
    .width(Fill);

    if selected {
        row_box = row_box.fill(Tone::Chrome).border(Edge::Line2);
    } else if hovered {
        row_box = row_box.fill(Tone::Surface);
    }

    mouse_area(row_box)
        .on_press(Msg::ProjectPickerSelect(choice))
        .on_hover(move |inside| Msg::ProjectPickerHover(inside.then(|| key.to_owned())))
        .cursor(aizome_kit::sidestep_ui::Cursor::Pointer)
        .width(Fill)
        .key(key)
        .into()
}

fn project_picker_row(
    proj: &ProjectItem,
    selected: bool,
    hovered: bool,
    enter_hint: bool,
    when: Option<String>,
) -> Element<Msg> {
    let lead_icon = if selected { Icon::Check } else { Icon::FolderGit };
    let lead_role = if selected { Role::Accent } else { Role::Text2 };

    let mut title_line: Vec<Element<Msg>> = vec![
        text(proj.name.clone()).size(13.0).weight(600.0).into(),
        text(format!("@{}", proj.id)).size(11.5).role(Role::Text3).into(),
    ];
    if enter_hint {
        title_line.push(tag("↵", Role::Accent));
    }
    title_line.push(spacer().into());
    if let Some(w) = when {
        title_line.push(text(w).size(11.0).role(Role::Text3).into());
    }

    let mut sub_line: Vec<Element<Msg>> = Vec::new();
    if let Some(first) = proj.paths.first() {
        sub_line.push(text(compact_path(&first.path, 38)).size(11.5).role(Role::Text3).into());
        if let Some(br) = &first.git_branch {
            sub_line.push(branch_badge(br));
        }
        if proj.paths.len() > 1 {
            sub_line.push(text(format!("+{}", proj.paths.len() - 1)).size(11.0).role(Role::Text3).into());
        }
    } else if !proj.description.is_empty() {
        sub_line.push(text(proj.description.clone()).size(11.5).role(Role::Text3).into());
    }

    let mut text_col: Vec<Element<Msg>> = vec![row_of(title_line).spacing(6.0).align(Align::Center).width(Fill).into()];
    if !sub_line.is_empty() {
        text_col.push(row_of(sub_line).spacing(6.0).align(Align::Center).width(Fill).into());
    }

    let mut row_box = container(
        row![
            icon(lead_icon).size(14.5).role(lead_role),
            column_of(text_col).spacing(2.5).width(Fill),
        ]
        .spacing(10.0)
        .align(Align::Center)
        .width(Fill),
    )
    .padding([7.0, 10.0])
    .width(Fill);

    if selected {
        row_box = row_box.fill(Tone::Chrome).border(Edge::Line2);
    } else if hovered {
        row_box = row_box.fill(Tone::Surface);
    }

    let hover_id = proj.id.clone();
    mouse_area(row_box)
        .on_press(Msg::ProjectPickerSelect(Some(proj.id.clone())))
        .on_hover(move |inside| Msg::ProjectPickerHover(inside.then(|| hover_id.clone())))
        .cursor(aizome_kit::sidestep_ui::Cursor::Pointer)
        .width(Fill)
        .key(format!("picker-{}", proj.id))
        .into()
}

fn field_label(label: &str) -> Element<Msg> {
    text(label.to_ascii_uppercase()).size(11.0).weight(600.0).role(Role::Text3).into()
}

pub(crate) fn branch_badge(branch: &str) -> Element<Msg> {
    container(
        row![
            icon(Icon::GitBranch).size(11.0).role(Role::Accent),
            text(branch.to_owned()).size(11.0).role(Role::Accent),
        ]
        .spacing(4.0)
        .align(Align::Center),
    )
    .padding([2.0, 7.0])
    .fill(Tone::Raised)
    .border(Edge::Line)
    .into()
}

pub(crate) fn shorten_home(path: &str) -> String {
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        if path == home {
            return "~".to_owned();
        }
        let prefix = format!("{home}/");
        if let Some(rest) = path.strip_prefix(&prefix) {
            return format!("~/{rest}");
        }
    }
    path.to_owned()
}

/// Shorten a long path while keeping the root (`~/` or `/`) and trailing
/// directory components visible so git branch badges never get crowded out.
pub(crate) fn compact_path(path: &str, max_chars: usize) -> String {
    let short = shorten_home(path);
    if short.chars().count() <= max_chars {
        return short;
    }
    let parts: Vec<&str> = short.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() >= 3 {
        let head = if short.starts_with("~/") { "~" } else { "" };
        let tail2 = format!("{head}/…/{}/{}", parts[parts.len() - 2], parts[parts.len() - 1]);
        if tail2.chars().count() <= max_chars {
            return tail2;
        }
        let tail1 = format!("{head}/…/{}", parts[parts.len() - 1]);
        if tail1.chars().count() <= max_chars {
            return tail1;
        }
    }
    let keep = max_chars.saturating_sub(1);
    let tail: String = short.chars().rev().take(keep).collect::<String>().chars().rev().collect();
    format!("…{tail}")
}

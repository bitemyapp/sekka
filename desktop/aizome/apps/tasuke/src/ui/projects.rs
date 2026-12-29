//! The projects' page of the settings (folders grouped under a name, so a
//! conversation runs its commands there and keeps its notes together), and
//! the palette that chooses one.

use aizome_kit::prelude::*;
use aizome_kit::widgets::controls::Button;
use aizome_kit::widgets::layout::{column as column_of, row as row_of, stack as stack_of};
use aizome_kit::{column, row};

use super::models::tag;
use super::{note, page, panel, para};
use crate::app::{
    ImportSourceChoice, Msg, Page, PickFolderTarget, ProjectItem, ProjectPathItem, ProjectPickerState,
    ProjectPickerTarget, T3ImportProject, T3ImportThreads, Tasuke,
};

/// The button that asks for a folder, and what it says meanwhile.
fn pick(app: &Tasuke, words: &'static str, target: PickFolderTarget) -> Button<Msg> {
    button(if app.project_picking { "Choosing…" } else { words })
        .icon(Icon::FolderPlus)
        .enabled(!app.project_picking)
        .on_press(Msg::ProjectPickFolders(target))
}

pub fn view(app: &Tasuke) -> Element<Msg> {
    let mut parts: Vec<Element<Msg>> = Vec::new();
    if let Some(words) = &app.project_notice {
        parts.push(panel(note(Icon::Info, Role::Accent, words.clone())));
    }
    if app.t3_import.open {
        parts.push(t3_import_panel(app));
    }
    if app.project_editor_open {
        parts.push(editor(app));
    }
    if app.projects.is_empty() {
        if !app.project_editor_open && !app.t3_import.open {
            parts.push(none_yet(app));
        }
        return page("projects", parts);
    }
    if !app.project_editor_open && !app.t3_import.open {
        let mut actions: Vec<Element<Msg>> = vec![
            para("A conversation in a project runs its commands there, and keeps its notes to it.").width(Fill).into(),
        ];
        let sources = app.import_sources();
        if !sources.is_empty() {
            let label = import_button_label(&sources);
            actions.push(
                button(label)
                    .icon(Icon::Download)
                    .on_press(Msg::T3ImportOpen)
                    .id("projects-import-t3code")
                    .into(),
            );
        }
        actions.push(button("New project…").on_press(Msg::ProjectOpenNew).id("projects-header-manual").into());
        actions.push(pick(app, "Add a folder…", PickFolderTarget::Draft).primary().id("projects-header-pick").into());
        parts.push(row_of(actions).spacing(8.0).align(Align::Center).width(Fill).into());
    }
    let found = app.projects_mru(&app.project_filter);
    let query = app.project_filter.trim();
    let count = match (query.is_empty(), app.projects.len()) {
        (true, 1) => "1 project".to_owned(),
        (true, n) => format!("{n} projects"),
        (false, n) => format!("{} of {n} projects", found.len()),
    };
    if app.projects.len() > 3 || !query.is_empty() {
        parts.push(
            row![
                search_field(&app.project_filter)
                    .placeholder("Search by name or folder")
                    .on_change(Msg::ProjectListFilter)
                    .width(Fill)
                    .id("projects-list-filter"),
                text(count).mono().size(11.5).role(Role::Text3),
            ]
            .spacing(12.0)
            .align(Align::Center)
            .width(Fill)
            .into(),
        );
    }
    if found.is_empty() {
        parts.push(panel(
            row![
                text(format!("No project matches “{query}”.")).size(13.0).role(Role::Text3).width(Fill),
                button("Clear").compact().on_press(Msg::ProjectListFilter(String::new())),
            ]
            .align(Align::Center)
            .width(Fill),
        ));
    }
    parts.extend(found.into_iter().map(|p| card(app, p)));
    page("projects", parts)
}

/// The page before there's a project.
fn none_yet(app: &Tasuke) -> Element<Msg> {
    container(
        column![
            icon(Icon::FolderGit).size(26.0).role(Role::Accent),
            text("Add your first project").size(18.0).weight(700.0),
            text(
                "Choose a folder you work in. Conversations about it run their commands there, know its branch, and \
                 keep their notes to it."
            )
            .size(13.0)
            .role(Role::Text2)
            .wrap()
            .line_height(1.5)
            .center()
            .max_width(420.0),
            {
                let mut btns: Vec<Element<Msg>> = vec![
                    pick(app, "Choose folder…", PickFolderTarget::Draft).primary().id("project-empty-pick").into(),
                    button("Without a folder").on_press(Msg::ProjectOpenNew).id("project-empty-manual").into(),
                ];
                let sources = app.import_sources();
                if !sources.is_empty() {
                    btns.push(
                        button(import_button_label(&sources))
                            .icon(Icon::Download)
                            .on_press(Msg::T3ImportOpen)
                            .id("projects-import-t3code")
                            .into(),
                    );
                }
                row_of(btns).spacing(8.0).padding([8.0, 0.0, 0.0, 0.0])
            },
        ]
        .spacing(10.0)
        .align(Align::Center),
    )
    .center()
    .padding([56.0, 28.0])
    .border(Edge::Line)
    .width(Fill)
    .into()
}

/// A row of a form as wide as it: a label over its field.
fn field(label: &'static str, control: impl Into<Element<Msg>>) -> Element<Msg> {
    column![text(label).size(12.5).role(Role::Text2), control.into()]
        .spacing(6.0)
        .padding([10.0, 12.0])
        .width(Fill)
        .into()
}

fn t3_thread_summary(p: &T3ImportProject, scope: T3ImportThreads) -> String {
    match scope {
        T3ImportThreads::None => {
            let total = p.active_threads + p.settled_threads;
            if total == 0 { "no threads".into() } else { counted(total, "thread", "threads") }
        }
        T3ImportThreads::ActiveOnly => {
            if p.active_threads == 0 {
                if p.settled_threads > 0 {
                    format!("0 active ({} settled)", p.settled_threads)
                } else {
                    "no threads".into()
                }
            } else if p.settled_threads > 0 {
                format!("{} active · {} settled", p.active_threads, p.settled_threads)
            } else {
                format!("{} active", p.active_threads)
            }
        }
        T3ImportThreads::All => {
            let total = p.active_threads + p.settled_threads;
            if total == 0 {
                "no threads".into()
            } else if p.active_threads > 0 && p.settled_threads > 0 {
                format!("{total} ({} active · {} settled)", p.active_threads, p.settled_threads)
            } else if p.active_threads > 0 {
                format!("{} active", p.active_threads)
            } else {
                format!("{} settled", p.settled_threads)
            }
        }
    }
}

fn import_button_label(sources: &[ImportSourceChoice]) -> String {
    match sources {
        [only] => format!("Import from {}…", only.label()),
        _ => "Import sessions…".into(),
    }
}

fn t3_import_panel(app: &Tasuke) -> Element<Msg> {
    let st = &app.t3_import;
    let sources = app.import_sources();
    let heading: &'static str = if sources.len() > 1 {
        "Import sessions"
    } else {
        match st.source {
            ImportSourceChoice::T3Code => "Import from T3 Code",
            ImportSourceChoice::ClaudeCode => "Import from Claude Code",
            ImportSourceChoice::Codex => "Import from Codex",
            ImportSourceChoice::Antigravity => "Import from Antigravity",
        }
    };

    let mut rows: Vec<Element<Msg>> = Vec::new();
    if sources.len() > 1 {
        let labels: Vec<&'static str> = sources.iter().map(|s| s.label()).collect();
        let active_idx = sources.iter().position(|&s| s == st.source).unwrap_or(0);
        let sources_for_cb = sources.clone();
        rows.push(field(
            "Source",
            column![
                segmented(labels, Some(active_idx))
                    .on_select(move |i| {
                        let chosen = sources_for_cb.get(i).copied().unwrap_or(ImportSourceChoice::T3Code);
                        Msg::T3ImportSetSource(chosen)
                    })
                    .id("t3-import-source"),
                text("Sessions are sorted automatically into matching Tasuke projects by folder, worktree, or repo.")
                    .size(11.5)
                    .role(Role::Text3)
                    .wrap(),
            ]
            .spacing(6.0)
            .width(Fill),
        ));
    }

    if st.loading {
        rows.push(
            container(
                row![
                    text(format!("Reading {} projects and conversations (read-only)…", st.source.label()))
                        .size(13.0)
                        .role(Role::Text2)
                        .width(Fill),
                    button("Cancel").cancel().on_press(Msg::T3ImportCancel).id("t3-import-cancel"),
                ]
                .spacing(8.0)
                .align(Align::Center)
                .width(Fill),
            )
            .padding([12.0, 12.0])
            .width(Fill)
            .into(),
        );
        return form_section(heading, rows);
    }

    if let Some(err) = &st.error {
        rows.push(
            container(note(Icon::TriangleAlert, Role::Warning, err.clone()))
                .padding([8.0, 12.0])
                .width(Fill)
                .into(),
        );
    }

    let scope_help = match st.threads {
        T3ImportThreads::None => "Only brings over the selected project folders; leaves conversation history out.",
        T3ImportThreads::ActiveOnly => {
            "Brings over selected projects and their active (unsettled) conversations. Already-imported threads are skipped."
        }
        T3ImportThreads::All => {
            "Brings over selected projects and all conversations. Settled or archived threads are marked Completed in Tasuke."
        }
    };
    rows.push(field(
        "Conversations to import",
        column![
            segmented(
                ["Projects only", "Active threads", "All threads"],
                Some(st.threads.index()),
            )
            .on_select(|i| Msg::T3ImportSetThreads(T3ImportThreads::from_index(i)))
            .id("t3-import-threads"),
            text(scope_help).size(11.5).role(Role::Text3).wrap(),
        ]
        .spacing(6.0)
        .width(Fill),
    ));

    if st.source.may_overlap_t3code() && (st.skipped_t3code_overlap > 0 || st.include_t3code_sessions) {
        let overlap_label = if st.include_t3code_sessions {
            "Include sessions launched by T3 Code".to_owned()
        } else {
            format!(
                "Include sessions launched by T3 Code ({} skipped to avoid duplicates)",
                st.skipped_t3code_overlap
            )
        };
        rows.push(
            container(
                checkbox(overlap_label, st.include_t3code_sessions)
                    .on_toggle(Msg::T3ImportToggleIncludeT3Code)
                    .id("t3-import-include-t3code"),
            )
            .padding([4.0, 12.0])
            .width(Fill)
            .into(),
        );
    }
    if st.skipped_native_tasuke > 0 {
        rows.push(
            container(
                text(format!(
                    "{} already owned natively by Tasuke skipped automatically.",
                    counted(st.skipped_native_tasuke, "session", "sessions")
                ))
                .size(11.5)
                .role(Role::Text3),
            )
            .padding([2.0, 12.0])
            .width(Fill)
            .into(),
        );
    }

    let mut proj_rows: Vec<Element<Msg>> = Vec::new();
    if st.projects.is_empty() {
        proj_rows.push(
            text(format!("No projects were found in {}.", st.source.label()))
                .size(12.5)
                .role(Role::Text3)
                .into(),
        );
    } else {
        let selected_count = st.projects.iter().filter(|p| p.selected).count();
        proj_rows.push(
            row![
                text(format!("{selected_count} of {} selected", st.projects.len()))
                    .size(11.5)
                    .role(Role::Text3)
                    .width(Fill),
                button("Select all")
                    .plain()
                    .compact()
                    .on_press(Msg::T3ImportSelectAll(true))
                    .id("t3-import-select-all"),
                button("Select none")
                    .plain()
                    .compact()
                    .on_press(Msg::T3ImportSelectAll(false))
                    .id("t3-import-select-none"),
            ]
            .spacing(8.0)
            .align(Align::Center)
            .width(Fill)
            .into(),
        );
        for p in &st.projects {
            let ext_id = p.external_id.clone();
            let mut line: Vec<Element<Msg>> = vec![
                checkbox(p.name.clone(), p.selected)
                    .on_toggle(move |_| Msg::T3ImportToggleProject(ext_id.clone()))
                    .id(format!("t3-import-proj-{}", p.slug))
                    .into(),
            ];
            if !p.primary_path.is_empty() {
                line.push(text(shorten_home(&p.primary_path)).mono().size(11.5).role(Role::Text3).into());
            }
            if p.already_in_tasuke {
                line.push(tag("In Tasuke", Role::Accent));
            }
            line.push(spacer().into());
            line.push(text(t3_thread_summary(p, st.threads)).size(11.5).role(Role::Text3).into());
            proj_rows.push(row_of(line).spacing(8.0).align(Align::Center).width(Fill).into());
        }
    }

    let scratch_total = st.scratch_active_threads + st.scratch_settled_threads;
    if scratch_total > 0 && st.threads != T3ImportThreads::None {
        let scratch_label = match st.threads {
            T3ImportThreads::ActiveOnly => {
                format!("Include unassigned / scratch threads ({} active)", st.scratch_active_threads)
            }
            _ => format!(
                "Include unassigned / scratch threads ({} active · {} settled)",
                st.scratch_active_threads, st.scratch_settled_threads
            ),
        };
        proj_rows.push(
            container(
                checkbox(scratch_label, st.include_scratch)
                    .on_toggle(Msg::T3ImportToggleScratch)
                    .id("t3-import-scratch"),
            )
            .padding([6.0, 0.0, 0.0, 0.0])
            .into(),
        );
    }

    rows.push(field("Projects", column_of(proj_rows).spacing(6.0).width(Fill)));

    let selected_projects = st.projects.iter().filter(|p| p.selected).count();
    let planned_threads: usize = match st.threads {
        T3ImportThreads::None => 0,
        T3ImportThreads::ActiveOnly => {
            st.projects.iter().filter(|p| p.selected).map(|p| p.active_threads).sum::<usize>()
                + if st.include_scratch { st.scratch_active_threads } else { 0 }
        }
        T3ImportThreads::All => {
            st.projects
                .iter()
                .filter(|p| p.selected)
                .map(|p| p.active_threads + p.settled_threads)
                .sum::<usize>()
                + if st.include_scratch {
                    st.scratch_active_threads + st.scratch_settled_threads
                } else {
                    0
                }
        }
    };
    let can_import = !st.running && (selected_projects > 0 || (st.include_scratch && st.threads != T3ImportThreads::None));
    let summary = if st.threads == T3ImportThreads::None {
        counted(selected_projects, "project", "projects")
    } else {
        format!(
            "{} · up to {}",
            counted(selected_projects, "project", "projects"),
            counted(planned_threads, "conversation", "conversations")
        )
    };
    rows.push(
        container(
            row![
                text(summary).size(12.0).role(Role::Text3).width(Fill),
                button("Cancel")
                    .cancel()
                    .enabled(!st.running)
                    .on_press(Msg::T3ImportCancel)
                    .id("t3-import-cancel"),
                button(if st.running { "Importing…" } else { "Import" })
                    .primary()
                    .enabled(can_import)
                    .on_press(Msg::T3ImportRun)
                    .id("t3-import-submit"),
            ]
            .spacing(8.0)
            .align(Align::Center)
            .width(Fill),
        )
        .padding([10.0, 12.0])
        .width(Fill)
        .into(),
    );

    form_section(heading, rows)
}

fn editor(app: &Tasuke) -> Element<Msg> {
    let editing = app.project_editing_id.is_some();
    let many = app.project_draft_folders.len() > 1;
    let mut folders: Vec<Element<Msg>> = app
        .project_draft_folders
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let mut end: Vec<Element<Msg>> = Vec::new();
            if many && i > 0 {
                end.push(
                    button("Put first")
                        .plain()
                        .compact()
                        .on_press(Msg::ProjectDraftMakePrimary(i))
                        .tooltip("Commands run in the first folder")
                        .into(),
                );
            }
            end.push(icon_button(Icon::X).on_press(Msg::ProjectDraftRemoveFolder(i)).tooltip("Take it out").into());
            folder_line(f, many && i == 0, end)
        })
        .collect();
    for f in &app.project_draft_folders {
        let owner = app
            .projects
            .iter()
            .find(|p| app.project_editing_id.as_deref() != Some(&p.id) && p.paths.iter().any(|e| e.path == f.path));
        if let Some(p) = owner {
            let words = format!("{} is already in {}.", shorten_home(&f.path), p.name);
            folders.push(container(note(Icon::TriangleAlert, Role::Warning, words)).padding([4.0, 0.0]).into());
        }
    }
    let add = if folders.is_empty() { "Choose folder…" } else { "Add another…" };
    folders.push(pick(app, add, PickFolderTarget::Draft).compact().id("project-draft-pick").into());
    let save = button(if editing { "Save" } else { "Create" })
        .primary()
        .enabled(!app.project_draft_name.trim().is_empty())
        .on_press(Msg::ProjectCreate)
        .id("project-save");
    form_section(
        if editing { "Edit the project" } else { "New project" },
        vec![
            field(
                "Name",
                text_field(&app.project_draft_name)
                    .placeholder("What you call it")
                    .on_change(Msg::ProjectDraftName)
                    .on_submit(Msg::ProjectCreate)
                    .width(Fill)
                    .id("project-name"),
            ),
            field(
                "What it is (optional)",
                text_field(&app.project_draft_desc)
                    .placeholder("Tasuke reads this before it answers")
                    .on_change(Msg::ProjectDraftDesc)
                    .on_submit(Msg::ProjectCreate)
                    .width(Fill)
                    .id("project-desc"),
            ),
            field(
                if many { "Folders (commands run in the first)" } else { "Folders" },
                column_of(folders).spacing(4.0).width(Fill),
            ),
            container(
                row![spacer(), button("Cancel").cancel().on_press(Msg::ProjectCancelEdit).id("project-cancel"), save]
                    .spacing(8.0)
                    .width(Fill),
            )
            .padding([10.0, 12.0])
            .width(Fill)
            .into(),
        ],
    )
}

/// A folder: where it is, its branch, whether it's gone.
fn folder_line(f: &ProjectPathItem, first: bool, end: Vec<Element<Msg>>) -> Element<Msg> {
    let glyph = if f.git_branch.is_some() { Icon::FolderGit } else { Icon::Folder };
    let mut line: Vec<Element<Msg>> = vec![
        icon(glyph).size(15.0).role(if f.exists { Role::Text2 } else { Role::Warning }).into(),
        text(shorten_home(&f.path)).mono().size(12.0).into(),
    ];
    line.extend(f.git_branch.as_deref().map(branch_badge));
    if !f.exists {
        line.push(tag("Not there now", Role::Warning));
    }
    if first {
        line.push(text("commands run here").size(11.5).role(Role::Text3).into());
    }
    line.push(spacer().into());
    line.extend(end);
    row_of(line).spacing(8.0).align(Align::Center).height(28.0).width(Fill).into()
}

fn counted(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

fn card(app: &Tasuke, p: &ProjectItem) -> Element<Msg> {
    let talks = app.conversations.iter().filter(|c| c.project.as_deref() == Some(&p.id)).count();
    let notes = app.notes.iter().filter(|n| n.projects.iter().any(|np| np == &p.id)).count();
    let mut about = vec![format!("@{}", p.id)];
    if talks > 0 {
        about.push(counted(talks, "conversation", "conversations"));
    }
    if notes > 0 {
        about.push(counted(notes, "note", "notes"));
    }
    let mut head =
        column![text(p.name.clone()).size(15.0).weight(650.0), text(about.join(" · ")).size(11.5).role(Role::Text3),]
            .spacing(2.0);
    if !p.description.is_empty() {
        head = head.push(container(para(p.description.clone())).padding([4.0, 0.0, 0.0, 0.0]));
    }
    let mut rows: Vec<Element<Msg>> = vec![
        row![
            head.width(Fill),
            button("New conversation").icon(Icon::SquarePen).on_press(Msg::NewProjectConversation(p.id.clone())),
            icon_button(Icon::Pencil).on_press(Msg::ProjectEdit(p.id.clone())).tooltip("Edit"),
            icon_button(Icon::Trash).on_press(Msg::ProjectDelete(p.id.clone())).tooltip("Remove it"),
        ]
        .spacing(6.0)
        .align(Align::Start)
        .padding([12.0, 10.0, 12.0, 12.0])
        .width(Fill)
        .into(),
    ];
    if app.project_pending_delete.as_deref() == Some(p.id.as_str()) {
        let mut words = format!("Remove “{}”? Its folders stay where they are.", p.name);
        if talks > 0 || notes > 0 {
            let mut kept = Vec::new();
            if talks > 0 {
                kept.push(counted(talks, "conversation", "conversations"));
            }
            if notes > 0 {
                kept.push(counted(notes, "note", "notes"));
            }
            words.push_str(&format!(" You keep the {}, outside any project.", kept.join(" and ")));
        }
        rows.push(
            container(
                row![
                    note(Icon::TriangleAlert, Role::Warning, words),
                    button("Remove")
                        .destructive()
                        .on_press(Msg::ProjectDeleteConfirm(p.id.clone()))
                        .id("project-delete-confirm"),
                    button("Cancel").on_press(Msg::ProjectDeleteCancel).id("project-delete-cancel"),
                ]
                .spacing(8.0)
                .align(Align::Center)
                .width(Fill),
            )
            .padding([10.0, 12.0])
            .fill(Tone::Raised)
            .width(Fill)
            .into(),
        );
    }
    let many = p.paths.len() > 1;
    let mut folders: Vec<Element<Msg>> = p
        .paths
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let mut end: Vec<Element<Msg>> = vec![
                icon_button(Icon::FolderOpen)
                    .on_press(Msg::ProjectOpenInHako(f.path.clone()))
                    .enabled(f.exists)
                    .tooltip("Open it in Hako")
                    .into(),
            ];
            if many {
                end.push(
                    icon_button(Icon::X)
                        .on_press(Msg::ProjectRemoveFolder(p.id.clone(), f.path.clone()))
                        .tooltip("Take it out of the project")
                        .into(),
                );
            }
            folder_line(f, many && i == 0, end)
        })
        .collect();
    folders.push(
        pick(
            app,
            if folders.is_empty() { "Choose a folder…" } else { "Add a folder…" },
            PickFolderTarget::Project(p.id.clone()),
        )
        .plain()
        .compact()
        .into(),
    );
    rows.push(column_of(folders).spacing(2.0).padding([8.0, 8.0, 8.0, 12.0]).width(Fill).into());
    form_section("", rows).key(p.id.as_str())
}

/// The button that opens the palette of projects: one width of words
/// however many there are.
pub(crate) fn selector_trigger(label: &str, active: bool, open: bool, on_press: Msg, id: &'static str) -> Element<Msg> {
    let role = if active { Role::Text } else { Role::Text2 };
    let chip = row![
        icon(Icon::FolderGit).size(13.0).role(if active { Role::Accent } else { Role::Text3 }),
        text(label.to_owned()).size(12.0).weight(550.0).role(role),
        icon(Icon::ChevronsUpDown).size(12.0).role(Role::Text3),
    ]
    .spacing(6.0)
    .align(Align::Center)
    .padding([0.0, 6.0])
    .height(24.0);
    Element::from(crate::widgets::tap::tap(chip, on_press).chosen(open).named(label)).id(id)
}

/// The palette of projects, over the page: near its top and in its middle
/// whatever asked for it, the best match ready for Return.
pub(crate) fn picker_overlay(app: &Tasuke, picker: &ProjectPickerState) -> Element<Msg> {
    let clock = app.clock();
    let query = picker.query.trim();
    let found = app.projects_mru(&picker.query);
    let (title, current) = match picker.target {
        ProjectPickerTarget::Conversation(id) => ("Work in", app.conversation(id).and_then(|c| c.project.as_deref())),
        ProjectPickerTarget::MemoryDraft => ("Remember it in", app.memory_draft_project.as_deref()),
        ProjectPickerTarget::MemoryEdit => (
            "Remember it in",
            match &app.looking.edit {
                Some(crate::memory::Edit::Note { global: false, projects, .. }) => projects.first().map(String::as_str),
                _ => None,
            },
        ),
        ProjectPickerTarget::MemoryFilter => ("Show the notes of", app.memory_scope_filter.as_deref()),
    };
    let choices = app.picker_choices(picker);
    let ready = choices.get(picker.highlighted).map(|(k, _)| k.as_str());
    // What isn't a project comes first, in the order the keys go through.
    let mut rows: Vec<Element<Msg>> = Vec::new();
    for (key, choice) in choices.iter().filter(|(k, _)| k.starts_with("__")) {
        let (label, about) = match (key.as_str(), picker.target) {
            ("__none__", _) => ("No project", "Commands run in your home folder"),
            ("__all__", _) => ("All of them", "Every note, wherever it belongs"),
            (_, ProjectPickerTarget::MemoryFilter) => ("Not in a project", "Notes for everywhere"),
            _ => ("Everywhere", "Every conversation has it"),
        };
        rows.push(choice_row(Choice {
            key,
            glyph: Icon::CircleMinus,
            label,
            about: about.to_owned(),
            branch: None,
            when: None,
            now: current == choice.as_deref(),
            ready: ready == Some(key),
            over: picker.hovered.as_deref() == Some(key),
            choice: choice.clone(),
        }));
    }
    if !found.is_empty() {
        rows.push(aizome_kit::caption("Projects"));
    }
    for p in &found {
        let used = app.project_recency(p);
        let about = match p.paths.first() {
            Some(f) => compact_path(&f.path, 44),
            None => p.description.clone(),
        };
        rows.push(choice_row(Choice {
            key: &p.id,
            glyph: Icon::FolderGit,
            label: &p.name,
            about,
            branch: p.paths.first().and_then(|f| f.git_branch.as_deref()),
            when: (used > 0).then(|| clock.brief(used)),
            now: current == Some(p.id.as_str()),
            ready: ready == Some(p.id.as_str()),
            over: picker.hovered.as_deref() == Some(p.id.as_str()),
            choice: Some(p.id.clone()),
        }));
    }
    if rows.is_empty() {
        rows.push(
            container(text(format!("No project matches “{query}”.")).size(13.0).role(Role::Text3))
                .center()
                .padding([24.0, 12.0])
                .width(Fill)
                .into(),
        );
    }
    let count = match (query.is_empty(), app.projects.len()) {
        (true, 1) => "1 project".to_owned(),
        (true, n) => format!("{n} projects"),
        (false, n) => format!("{} of {n} projects", found.len()),
    };
    let palette = container(
        column![
            row![
                text(title).size(13.5).weight(650.0).width(Fill),
                icon_button(Icon::X)
                    .cancel()
                    .on_press(Msg::ProjectPickerClose)
                    .tooltip("Close")
                    .id("project-picker-close"),
            ]
            .align(Align::Center)
            .padding([8.0, 8.0, 8.0, 14.0])
            .width(Fill),
            container(
                search_field(&picker.query)
                    .placeholder("Search by name, folder or branch")
                    .on_change(Msg::ProjectPickerQuery)
                    .on_arrow(Msg::ProjectPickerMove)
                    .on_submit(Msg::ProjectPickerSubmit)
                    .width(Fill)
                    .id("project-picker-search"),
            )
            .padding([0.0, 12.0, 10.0, 12.0])
            .width(Fill),
            divider().edge(Edge::Line),
            scroll(column_of(rows).padding([6.0, 0.0]).width(Fill))
                .height(Shrink)
                .max_height(336.0)
                .width(Fill)
                .key("project-picker-list"),
            divider().edge(Edge::Line),
            row![
                text(count).mono().size(11.0).role(Role::Text3).width(Fill),
                button("Edit projects").plain().compact().on_press(Msg::Show(Page::Projects)),
            ]
            .align(Align::Center)
            .padding([6.0, 8.0, 6.0, 14.0])
            .width(Fill),
        ]
        .width(Fill),
    )
    .floating()
    .width(480.0);
    let away = mouse_area(container(space(0.0)).width(Fill).height(Fill))
        .on_press(Msg::ProjectPickerClose)
        .width(Fill)
        .height(Fill);
    let placed = container(palette).padding([72.0, 24.0, 24.0, 24.0]).align_x(Align::Center).width(Fill).height(Fill);
    stack_of(vec![away.into(), placed.into()]).width(Fill).height(Fill).into()
}

/// A row of the palette.
struct Choice<'a> {
    key: &'a str,
    glyph: Icon,
    label: &'a str,
    about: String,
    branch: Option<&'a str>,
    when: Option<String>,
    /// What's chosen now.
    now: bool,
    /// What Return chooses.
    ready: bool,
    /// Under the pointer.
    over: bool,
    choice: Option<String>,
}

fn choice_row(c: Choice<'_>) -> Element<Msg> {
    // On the selection's indigo, every word is in its own ink.
    let ink = |role: Role| if c.ready { Role::OnSelection } else { role };
    let mut about = c.about;
    if let Some(b) = c.branch {
        about = if about.is_empty() { b.to_owned() } else { format!("{about} · {b}") };
    }
    let mut line = row![
        icon(if c.now { Icon::Check } else { c.glyph }).size(15.0).role(ink(if c.now {
            Role::Accent
        } else {
            Role::Text3
        })),
        column![
            text(c.label.to_owned()).size(13.5).weight(if c.now { 650.0 } else { 550.0 }).role(ink(Role::Text)),
            text(about).size(11.5).role(ink(Role::Text3)),
        ]
        .spacing(1.0)
        .width(Fill),
    ]
    .spacing(12.0)
    .align(Align::Center);
    if let Some(when) = c.when {
        line = line.push(text(when).mono().size(11.0).role(ink(Role::Text3)));
    }
    let mut boxed = container(line.width(Fill)).padding([6.0, 14.0]).width(Fill);
    if c.ready {
        boxed = boxed.fill(Tone::Selection);
    } else if c.over {
        boxed = boxed.fill(Tone::Chrome);
    }
    let key = c.key.to_owned();
    mouse_area(boxed)
        .on_press(Msg::ProjectPickerSelect(c.choice))
        .on_hover(move |inside| Msg::ProjectPickerHover(inside.then(|| key.clone())))
        .cursor(aizome_kit::sidestep_ui::Cursor::Pointer)
        .width(Fill)
        .key(c.key)
        .into()
}

/// Full paths and branch names for compact project labels.
pub(super) fn append_roots(tip: &mut String, project: &ProjectItem) {
    for root in &project.paths {
        tip.push('\n');
        tip.push_str(&root.path);
        if let Some(branch) = &root.git_branch {
            tip.push_str(" · ");
            tip.push_str(branch);
        }
        if !root.exists {
            tip.push_str(" · missing");
        }
    }
}

pub(crate) fn branch_badge(branch: &str) -> Element<Msg> {
    row![
        icon(Icon::GitBranch).size(12.0).role(Role::Text3),
        text(branch.to_owned()).mono().size(11.0).role(Role::Text2),
    ]
    .spacing(4.0)
    .align(Align::Center)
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

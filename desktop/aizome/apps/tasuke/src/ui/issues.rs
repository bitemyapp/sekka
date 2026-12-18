//! Full-pane Sekka-native GitHub Issues view (`Page::Issues`).
//!
//! Keeps `git_rail.rs` slim for local Git state while giving issue triage,
//! markdown reading, comments, and `Start conversation` / `Open thread`
//! actions a full master-detail center pane. Returning to the previous view
//! lives in the sidebar's bottom strip (`‹ Back` takes over the 4-icon bar).

use aizome_kit::element::MsgFn;
use aizome_kit::hash::PaintHasher;
use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::PointerButton;
use aizome_kit::widget::{Event, EventCx, Focusable, PaintCx, SemanticAction, SemanticRole, Semantics, Status, Widget};
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};

use super::conversation::{ANSWER, compact_name, look};
use super::models::tag;
use crate::app::{Msg, Page, PrState, ProjectItem, Tasuke};
use crate::git::{GitBranch, GitCiState, GitMergeability, GitPrDetail, GitRepoSnapshot};
use crate::issues::{
    IssueFilter, IssueItem, IssueState, RepoIssues, is_issue_mine, linked_branch_for_issue,
    linked_conversation_for_issue, visible_issues,
};
use crate::markdown;

fn git_projects(app: &Tasuke) -> Vec<&ProjectItem> {
    app.projects
        .iter()
        .filter(|p| {
            app.issues.repo_for_project(p).is_some()
                || app.git_rail.repo_for_project(p).is_some()
                || p.paths.iter().any(|r| r.git_repo.is_some() || r.git_branch.is_some())
        })
        .collect()
}

fn active_project<'a>(app: &'a Tasuke, projects: &[&'a ProjectItem]) -> Option<&'a ProjectItem> {
    if let Some(id) = app.issues.project.as_deref()
        && let Some(p) = projects.iter().copied().find(|p| p.id == id)
    {
        return Some(p);
    }
    projects.first().copied()
}

pub fn view(app: &Tasuke) -> Element<Msg> {
    let projects = git_projects(app);
    let Some(project) = active_project(app, &projects) else {
        return container(
            column![
                icon(Icon::CircleDot).size(24.0).role(Role::Text3),
                text("No Git repositories yet").size(15.0).weight(600.0),
                text("Add a repository folder in Projects to browse its GitHub issues here.")
                    .size(12.5)
                    .role(Role::Text2)
                    .center()
                    .wrap()
                    .max_width(360.0),
                button("Projects").compact().on_press(Msg::Show(Page::Projects)),
            ]
            .spacing(10.0)
            .align(Align::Center),
        )
        .center()
        .width(Fill)
        .height(Fill)
        .into();
    };

    let repo_issues = app.issues.repo_for_project(project);
    let repo_snap = app.git_rail.repo_for_project(project);
    let header = top_bar(app, project, &projects, repo_issues);
    let filters = filter_bar(app, repo_issues, repo_snap);

    let body: Element<Msg> = match repo_issues {
        None => {
            let notice = app.issues.gh_notice.as_deref().unwrap_or(if app.issues.loading {
                "Loading issues from GitHub…"
            } else {
                "No issues loaded for this repository yet."
            });
            let mut inner: Vec<Element<Msg>> = vec![
                super::panel(super::note(
                    if app.issues.loading { Icon::Info } else { Icon::CircleAlert },
                    if app.issues.loading { Role::Accent } else { Role::Warning },
                    notice,
                )),
            ];
            if !app.issues.loading {
                inner.push(
                    button("Refresh")
                        .icon(Icon::RefreshCw)
                        .compact()
                        .on_press(Msg::IssuesRefresh)
                        .id("issues-empty-refresh")
                        .into(),
                );
            }
            container(column_of(inner).spacing(12.0).max_width(480.0))
                .center()
                .padding(24.0)
                .width(Fill)
                .height(Fill)
                .into()
        }
        Some(ri) if ri.items.is_empty() && (ri.error.is_some() || app.issues.gh_notice.is_some()) => {
            let msg = ri
                .error
                .as_deref()
                .or(app.issues.gh_notice.as_deref())
                .unwrap_or("Couldn't load issues.");
            container(
                column![
                    super::panel(super::note(Icon::Info, Role::Warning, msg)),
                    button("Retry")
                        .icon(Icon::RefreshCw)
                        .compact()
                        .on_press(Msg::IssuesRefresh),
                ]
                .spacing(12.0)
                .max_width(480.0),
            )
            .center()
            .padding(24.0)
            .width(Fill)
            .height(Fill)
            .into()
        }
        Some(ri) => {
            let items = visible_issues(ri, repo_snap, app.issues.filter, &app.issues.query);
            let selected = app
                .issues
                .selected
                .and_then(|num| items.iter().copied().find(|i| i.number == num))
                .or_else(|| items.first().copied());
            let selected_num = selected.map(|i| i.number);
            let list = list_pane(app, project, ri, repo_snap, &items, selected_num);
            let reader = reader_pane(app, project, ri, repo_snap, selected);
            split(list, reader).first_size(300.0).min_sizes(220.0, 320.0).into()
        }
    };

    column![
        header,
        divider().edge(Edge::Line),
        filters,
        divider().edge(Edge::Line),
        body,
    ]
    .width(Fill)
    .height(Fill)
    .into()
}

fn top_bar(
    app: &Tasuke,
    project: &ProjectItem,
    projects: &[&ProjectItem],
    repo_issues: Option<&RepoIssues>,
) -> Element<Msg> {
    let mut left: Vec<Element<Msg>> = vec![
        icon(Icon::CircleDot).size(14.0).role(Role::Text2).into(),
        text("Issues").size(13.5).weight(650.0).into(),
    ];

    if projects.len() > 1 {
        let labels: Vec<String> = projects.iter().map(|p| p.name.clone()).collect();
        let ids: Vec<String> = projects.iter().map(|p| p.id.clone()).collect();
        let at = projects.iter().position(|p| p.id == project.id);
        left.push(
            dropdown(labels, at)
                .compact()
                .on_select(move |idx| Msg::IssuesSelectProject(ids[idx].clone()))
                .id("issues-project-picker")
                .into(),
        );
    } else if let Some(slug) = repo_issues
        .and_then(|r| r.repo_slug.as_deref())
        .or_else(|| project.paths.first().and_then(|p| p.git_repo.as_deref()))
    {
        left.push(text(slug.to_owned()).mono().size(11.0).role(Role::Text3).into());
    } else {
        left.push(text(project.name.clone()).size(11.5).role(Role::Text3).into());
    }

    let search = search_field(&app.issues.query)
        .placeholder("Filter issues…")
        .on_change(Msg::IssuesQuery)
        .width(190.0)
        .id("issues-search");
    let refresh = icon_button(Icon::RefreshCw)
        .compact()
        .enabled(!app.issues.loading)
        .on_press(Msg::IssuesRefresh)
        .id("issues-refresh")
        .label("Refresh issues")
        .tooltip("Refresh issues");
    let rail = icon_button(Icon::GitBranch)
        .compact()
        .selected(app.git_rail.open)
        .on_press(Msg::GitRailToggle)
        .id("issues-rail-toggle")
        .label("Toggle Git rail")
        .tooltip("Toggle Git rail (❖])");

    container(
        row![row_of(left).spacing(8.0).align(Align::Center), spacer(), search, refresh, rail]
            .spacing(6.0)
            .align(Align::Center)
            .width(Fill),
    )
    .fill(Tone::Surface)
    .padding([0.0, 12.0])
    .height(40.0)
    .width(Fill)
    .into()
}

fn filter_bar(
    app: &Tasuke,
    repo_issues: Option<&RepoIssues>,
    repo_snap: Option<&GitRepoSnapshot>,
) -> Element<Msg> {
    let (open_n, mine_n, linked_n) = match repo_issues {
        Some(ri) => {
            let viewer = ri.viewer_login.as_deref();
            let mut open = 0usize;
            let mut mine = 0usize;
            let mut linked = 0usize;
            for item in &ri.items {
                if item.state == IssueState::Open {
                    open += 1;
                    if is_issue_mine(item, viewer) {
                        mine += 1;
                    }
                    if repo_snap.is_some_and(|r| linked_branch_for_issue(r, item.number).is_some()) {
                        linked += 1;
                    }
                }
            }
            (open, mine, linked)
        }
        None => (0, 0, 0),
    };

    let tabs = segmented(
        [
            format!("Open ({open_n})"),
            format!("Mine ({mine_n})"),
            format!("Linked ({linked_n})"),
            "Closed".to_owned(),
        ],
        Some(app.issues.filter.index()),
    )
    .on_select(|i| Msg::IssuesFilter(IssueFilter::from_index(i)))
    .id("issues-filter");

    let status = if app.issues.loading {
        "Refreshing…"
    } else if app.issues.gh_notice.is_some() {
        "gh auth needed"
    } else {
        "Esc · Back"
    };

    container(
        row![tabs, spacer(), text(status).mono().size(10.0).role(Role::Text3)]
            .spacing(10.0)
            .align(Align::Center)
            .width(Fill),
    )
    .fill(Tone::Sunk)
    .padding([0.0, 12.0])
    .height(34.0)
    .width(Fill)
    .into()
}

fn section_head(title: &str, count: usize) -> Element<Msg> {
    row![
        caption(title.to_owned()),
        spacer(),
        container(text(count.to_string()).mono().tabular().size(9.5).role(Role::Text3))
            .padding([0.0, 10.0, 0.0, 0.0]),
    ]
    .align(Align::Center)
    .width(Fill)
    .into()
}

fn list_pane(
    app: &Tasuke,
    project: &ProjectItem,
    ri: &RepoIssues,
    repo_snap: Option<&GitRepoSnapshot>,
    items: &[&IssueItem],
    selected_num: Option<u64>,
) -> Element<Msg> {
    if items.is_empty() {
        return container(text("No matching issues.").size(11.5).role(Role::Text3))
            .center()
            .fill(Tone::Sunk)
            .padding(20.0)
            .width(Fill)
            .height(Fill)
            .into();
    }

    let mut rows: Vec<Element<Msg>> = Vec::new();
    if app.issues.filter == IssueFilter::Closed {
        rows.push(section_head("Closed", items.len()));
        for item in items {
            rows.push(issue_row(app, project, ri, repo_snap, item, selected_num == Some(item.number)));
        }
    } else {
        let mut linked: Vec<&IssueItem> = Vec::new();
        let mut backlog: Vec<&IssueItem> = Vec::new();
        for item in items {
            if repo_snap.is_some_and(|r| linked_branch_for_issue(r, item.number).is_some()) {
                linked.push(item);
            } else {
                backlog.push(item);
            }
        }
        if !linked.is_empty() {
            rows.push(section_head("Linked here", linked.len()));
            for item in &linked {
                rows.push(issue_row(app, project, ri, repo_snap, item, selected_num == Some(item.number)));
            }
        }
        if !backlog.is_empty() {
            if !linked.is_empty() {
                rows.push(space(6.0));
            }
            rows.push(section_head("Backlog", backlog.len()));
            for item in backlog {
                rows.push(issue_row(app, project, ri, repo_snap, item, selected_num == Some(item.number)));
            }
        }
    }

    container(
        scroll(column_of(rows).spacing(0.0).padding([4.0, 0.0, 12.0, 0.0]).width(Fill))
            .height(Fill)
            .key("issues-list-scroll"),
    )
    .fill(Tone::Sunk)
    .width(Fill)
    .height(Fill)
    .into()
}

fn pr_compact(pr: &GitPrDetail) -> (String, Role) {
    match pr.state {
        PrState::Merged => (format!("#{} merged", pr.number), Role::Violet),
        PrState::Closed => (format!("#{} closed", pr.number), Role::Text3),
        PrState::Draft => (format!("#{} draft", pr.number), Role::Text3),
        PrState::Open => {
            if pr.mergeable == GitMergeability::Conflicting {
                (format!("#{} !", pr.number), Role::Danger)
            } else {
                match pr.ci {
                    GitCiState::Failure => (format!("#{} ✕", pr.number), Role::Danger),
                    GitCiState::Pending => (format!("#{} …", pr.number), Role::Warning),
                    GitCiState::Success => (format!("#{} ✓", pr.number), Role::Success),
                    GitCiState::None => (format!("#{}", pr.number), Role::Success),
                }
            }
        }
    }
}

fn issue_row(
    app: &Tasuke,
    project: &ProjectItem,
    ri: &RepoIssues,
    repo_snap: Option<&GitRepoSnapshot>,
    item: &IssueItem,
    selected: bool,
) -> Element<Msg> {
    let linked = repo_snap.and_then(|r| linked_branch_for_issue(r, item.number));
    let linked_pr = linked.and_then(|(_, pr)| pr);
    let linked_conv = linked_conversation_for_issue(app, project, repo_snap, item.number);
    let pr_failing = linked_pr
        .is_some_and(|p| p.ci == GitCiState::Failure || p.mergeable == GitMergeability::Conflicting);
    let mine = item.state == IssueState::Open && is_issue_mine(item, ri.viewer_login.as_deref());

    let glyph = if item.state == IssueState::Closed { Icon::CircleCheck } else { Icon::CircleDot };
    let glyph_role = if selected {
        Role::OnSelection
    } else if item.state == IssueState::Closed {
        Role::Violet
    } else if pr_failing {
        Role::Danger
    } else {
        Role::Text3
    };
    let fg = if selected { Role::OnSelection } else { Role::Text };
    let quiet = if selected { Role::OnSelection } else { Role::Text3 };
    let sep_role = if selected { Role::OnSelection } else { Role::Faint };

    let mut top: Vec<Element<Msg>> = vec![text(format!("#{}", item.number)).mono().tabular().size(9.5).role(quiet).into()];
    if let Some(c) = linked_conv {
        let sq_role = if selected {
            Role::OnSelection
        } else if c.needs_you() {
            Role::Focus
        } else {
            Role::Accent
        };
        top.push(
            canvas(sq_role, |canvas, rect, &role, theme| {
                canvas.fill_rect(rect, theme.role(role));
            })
            .width(5.0)
            .height(5.0)
            .into(),
        );
    } else if mine {
        let sq_role = if selected { Role::OnSelection } else { Role::Focus };
        top.push(
            canvas(sq_role, |canvas, rect, &role, theme| {
                canvas.fill_rect(rect, theme.role(role));
            })
            .width(5.0)
            .height(5.0)
            .into(),
        );
    }
    let age = if item.updated_at_secs > 0 {
        app.clock().brief((item.updated_at_secs as i64).saturating_mul(1000))
    } else {
        String::new()
    };
    top.push(spacer().into());
    if !age.is_empty() {
        top.push(text(age).mono().tabular().size(9.0).role(quiet).into());
    }

    let mut meta: Vec<Element<Msg>> = Vec::new();
    for label in item.labels.iter().take(2) {
        if !meta.is_empty() {
            meta.push(text("·").mono().size(9.0).role(sep_role).into());
        }
        meta.push(text(compact_name(label, 14)).mono().size(9.5).role(quiet).into());
    }
    if let Some(pr) = linked_pr {
        if !meta.is_empty() {
            meta.push(text("·").mono().size(9.0).role(sep_role).into());
        }
        let (tok, role) = pr_compact(pr);
        meta.push(text(tok).mono().size(9.5).role(if selected { Role::OnSelection } else { role }).into());
    } else if let Some((br, _)) = linked {
        if !meta.is_empty() {
            meta.push(text("·").mono().size(9.0).role(sep_role).into());
        }
        meta.push(text(compact_name(&br.name, 16)).mono().size(9.5).role(quiet).into());
    }

    let mut col: Vec<Element<Msg>> = vec![
        row_of(top).spacing(5.0).align(Align::Center).width(Fill).into(),
        text(item.title.clone()).size(10.5).weight(500.0).role(fg).max_lines(2).width(Fill).into(),
    ];
    if !meta.is_empty() {
        col.push(row_of(meta).spacing(4.0).align(Align::Center).width(Fill).into());
    }

    let body = row![
        container(icon(glyph).size(11.0).role(glyph_role)).padding([2.0, 0.0, 0.0, 0.0]),
        column_of(col).spacing(2.0).width(Fill),
    ]
    .spacing(7.0)
    .padding([7.0, 10.0])
    .align(Align::Start)
    .width(Fill);

    let row_el = Element::new(
        IssueSelectRow {
            message: MsgFn::new(Msg::IssuesSelect(item.number)),
            label: format!("#{} {}", item.number, item.title),
            selected,
        },
        vec![body.into()],
    )
    .width(Fill)
    .id(format!("issue-row-{}", item.number));

    let mut menu = Menu::new(format!("Issue #{}", item.number));
    if let Some(c) = linked_conv {
        menu = menu.item(MenuItem::new("Open thread", Msg::Show(Page::Conversation(c.id))));
    } else {
        menu = menu.item(MenuItem::new("Start conversation", Msg::IssuesStartConversation(item.number)));
    }
    if let Some(url) = &item.url {
        menu = menu.item(MenuItem::new("Open on GitHub", Msg::OpenLink(url.clone())));
    }
    menu = menu
        .separator()
        .item(MenuItem::new(format!("Copy #{}", item.number), Msg::Copy(format!("#{}", item.number))))
        .item(MenuItem::new("Copy title", Msg::Copy(item.title.clone())));
    if let Some((br, _)) = linked {
        menu = menu.item(MenuItem::new("Copy branch name", Msg::Copy(br.name.clone())));
    }

    context_menu(row_el, menu).width(Fill).key(("iss-row", item.number)).into()
}

struct IssueSelectRow {
    message: MsgFn,
    label: String,
    selected: bool,
}

impl Widget for IssueSelectRow {
    fn name(&self) -> &'static str {
        "issue-select-row"
    }
    fn hit(&self) -> bool {
        true
    }
    fn focusable(&self) -> Focusable {
        Focusable::Tab
    }
    fn paint(&self, cx: &mut PaintCx) {
        let t = cx.theme();
        if self.selected {
            cx.canvas.fill_rect(cx.bounds(), t.selection());
        } else if cx.is_hovered() {
            cx.canvas.fill_rect(cx.bounds(), t.hover(t.sunk()));
        }
    }
    fn hash(&self, h: &mut PaintHasher) {
        h.add(&self.selected);
    }
    fn event(&mut self, cx: &mut EventCx, event: &Event) -> Status {
        if matches!(event, Event::PointerDown { button: PointerButton::Left, .. }) {
            cx.emit(&self.message);
            Status::Handled
        } else {
            Status::Ignored
        }
    }
    fn activate(&mut self, cx: &mut EventCx) -> bool {
        cx.emit(&self.message);
        true
    }
    fn semantics(&self) -> Option<Semantics> {
        Some(Semantics {
            role: SemanticRole::Tab,
            label: Some(self.label.clone()),
            selected: Some(self.selected),
            actions: vec![SemanticAction::Click],
            ..Default::default()
        })
    }
}

fn reader_pane(
    app: &Tasuke,
    project: &ProjectItem,
    ri: &RepoIssues,
    repo_snap: Option<&GitRepoSnapshot>,
    selected: Option<&IssueItem>,
) -> Element<Msg> {
    let Some(item) = selected else {
        return container(text("Select an issue to read.").size(12.0).role(Role::Text3))
            .center()
            .fill(Tone::Surface)
            .width(Fill)
            .height(Fill)
            .into();
    };

    let linked: Option<(&GitBranch, Option<&GitPrDetail>)> =
        repo_snap.and_then(|r| linked_branch_for_issue(r, item.number));
    let linked_conv = linked_conversation_for_issue(app, project, repo_snap, item.number);
    let clock = app.clock();
    let when = if item.created_at_secs > 0 {
        clock.when((item.created_at_secs as i64).saturating_mul(1000))
    } else {
        String::new()
    };
    let state_word = if item.state == IssueState::Closed { "closed" } else { "open" };
    let state_role = if item.state == IssueState::Closed { Role::Violet } else { Role::Success };
    let comment_word = if item.comment_count == 1 { "1 comment".to_owned() } else { format!("{} comments", item.comment_count) };

    let mut kicker: Vec<Element<Msg>> = vec![
        text(format!("#{}", item.number)).mono().tabular().size(11.0).role(Role::Text3).into(),
        text("·").mono().size(10.0).role(Role::Faint).into(),
        text(state_word).mono().size(10.5).role(state_role).into(),
        text("·").mono().size(10.0).role(Role::Faint).into(),
        text(format!("@{}", item.author)).mono().size(10.5).role(Role::Text3).into(),
    ];
    if !when.is_empty() {
        kicker.push(text("·").mono().size(10.0).role(Role::Faint).into());
        kicker.push(text(when).mono().size(10.5).role(Role::Text3).into());
    }
    kicker.push(text("·").mono().size(10.0).role(Role::Faint).into());
    kicker.push(text(comment_word).mono().tabular().size(10.5).role(Role::Text3).into());

    let mut header_parts: Vec<Element<Msg>> = vec![
        row_of(kicker).spacing(6.0).align(Align::Center).into(),
        text(item.title.clone()).size(16.0).weight(650.0).wrap().line_height(1.3).width(Fill).into(),
    ];
    if !item.labels.is_empty() {
        let tags: Vec<Element<Msg>> = item.labels.iter().map(|l| tag(l, Role::Text3)).collect();
        header_parts.push(row_of(tags).spacing(5.0).align(Align::Center).into());
    }

    // Linked work panel in Tone::Chrome with bevel.
    let mut link_line: Vec<Element<Msg>> = Vec::new();
    if let Some((br, pr)) = linked {
        link_line.push(icon(Icon::GitBranch).size(11.5).role(Role::Text2).into());
        link_line.push(text(br.name.clone()).mono().size(11.0).role(Role::Text).into());
        if let Some(p) = pr {
            let (tok, role) = pr_compact(p);
            link_line.push(text("·").mono().size(10.0).role(Role::Faint).into());
            link_line.push(text(tok).mono().size(11.0).role(role).into());
        }
        if let Some(c) = linked_conv {
            link_line.push(text("·").mono().size(10.0).role(Role::Faint).into());
            link_line.push(text(compact_name(&c.title, 36)).size(11.0).role(Role::Text2).into());
        }
    } else if let Some(c) = linked_conv {
        link_line.push(icon(Icon::MessageSquare).size(11.5).role(Role::Accent).into());
        link_line.push(text(c.title.clone()).size(11.0).role(Role::Text).into());
    } else {
        let who = if item.assignees.is_empty() {
            "unassigned".to_owned()
        } else {
            item.assignees.iter().map(|a| format!("@{a}")).collect::<Vec<_>>().join(", ")
        };
        link_line.push(text(format!("No local branch or thread yet · {who}")).mono().size(10.5).role(Role::Text3).into());
    }

    let primary_btn = if let Some(c) = linked_conv {
        button("Open thread")
            .compact()
            .primary()
            .on_press(Msg::Show(Page::Conversation(c.id)))
            .id("issues-open-thread")
    } else {
        button("Start conversation")
            .compact()
            .primary()
            .on_press(Msg::IssuesStartConversation(item.number))
            .id("issues-start-conv")
            .tooltip("Open a new conversation with this issue pre-filled")
    };
    let mut actions: Vec<Element<Msg>> = vec![primary_btn.into()];
    if let Some(url) = &item.url {
        actions.push(
            button("Open on GitHub")
                .icon(Icon::ExternalLink)
                .compact()
                .on_press(Msg::OpenLink(url.clone()))
                .id("issues-open-github")
                .into(),
        );
    }
    actions.push(
        Element::from(
            crate::widgets::tap::tap(
                text(format!("Copy #{}", item.number)).mono().size(10.5).role(Role::Accent),
                Msg::Copy(format!("#{}", item.number)),
            )
            .named(format!("Copy #{}", item.number)),
        )
        .into(),
    );

    let panel_el = super::panel(
        column![
            row_of(link_line).spacing(6.0).align(Align::Center).width(Fill),
            row_of(actions).spacing(10.0).align(Align::Center),
        ]
        .spacing(9.0)
        .width(Fill),
    );

    let body_el: Element<Msg> = if item.body.trim().is_empty() {
        text("No description provided.").size(12.5).role(Role::Text3).italic().into()
    } else {
        let doc = markdown::parse(&item.body);
        let md_look = look(app, Role::Text, ANSWER - 1.0);
        markdown::view::doc(&doc, &md_look)
    };

    let mut sections: Vec<Element<Msg>> = vec![
        column_of(header_parts).spacing(7.0).width(Fill).into(),
        panel_el,
        body_el,
    ];

    if !item.comments.is_empty() {
        sections.push(divider().edge(Edge::Line).into());
        sections.push(super::heading(format!("Comments ({})", item.comment_count)));
        let md_look = look(app, Role::Text2, 12.5);
        for (idx, cm) in item.comments.iter().enumerate() {
            if idx > 0 {
                sections.push(divider().edge(Edge::Line).into());
            }
            let cm_age = if cm.created_at_secs > 0 {
                clock.brief((cm.created_at_secs as i64).saturating_mul(1000))
            } else {
                String::new()
            };
            let mut meta = vec![text(format!("@{}", cm.author)).mono().size(10.5).role(Role::Text3).into()];
            if !cm_age.is_empty() {
                meta.push(text("·").mono().size(10.0).role(Role::Faint).into());
                meta.push(text(cm_age).mono().tabular().size(10.0).role(Role::Text3).into());
            }
            let cm_doc = markdown::parse(&cm.body);
            sections.push(
                column![
                    row_of(meta).spacing(5.0).align(Align::Center),
                    markdown::view::doc(&cm_doc, &md_look),
                ]
                .spacing(4.0)
                .width(Fill)
                .into(),
            );
        }
    }

    let _ = ri;
    container(
        scroll(
            column_of(sections)
                .spacing(12.0)
                .padding([16.0, 20.0, 24.0, 20.0])
                .max_width(super::READING)
                .width(Fill),
        )
        .height(Fill)
        .key(("issues-reader-scroll", item.number)),
    )
    .fill(Tone::Surface)
    .width(Fill)
    .height(Fill)
    .into()
}

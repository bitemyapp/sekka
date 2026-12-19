//! Full-pane Git Activity overview (`Page::GitActivity`): pull requests,
//! recent commits, uncommitted working-tree changes, and active branches
//! across Git projects.

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};

use super::context::format_age;
use super::conversation::compact_name;
use super::models::tag;
use super::sidebar::{hanko_badge, project_dye, project_monogram};
use super::{heading, note, panel};
use crate::app::{Msg, Page, PrState, ProjectItem, Tasuke};
use crate::git::{
    ActivityCommit, GitActivityFilter, GitBranch, GitCiState, GitDirtyKind, GitFixCiRequest, GitMergeability,
    GitPrDetail, GitRepoSnapshot, GitReviewState, GitWorktree, activity_commits, collisions_for_repo, is_branch_stale,
    sessions_for_branch,
};
use crate::issues::linked_issue_for_branch;

const ACTIVITY_MAX_W: f64 = 860.0;
const MAX_ALL_COMMITS: usize = 12;
const MAX_WORKTREE_FILES_ALL: usize = 6;
const MAX_WORKTREE_FILES_TAB: usize = 20;

fn git_projects(app: &Tasuke) -> Vec<&ProjectItem> {
    app.projects
        .iter()
        .filter(|p| {
            app.git_rail.repo_for_project(p).is_some()
                || p.paths.iter().any(|r| r.git_repo.is_some() || r.git_branch.is_some())
        })
        .collect()
}

fn scoped_projects<'a>(app: &'a Tasuke, all: &[&'a ProjectItem]) -> Vec<&'a ProjectItem> {
    if let Some(pid) = app.git_activity.project.as_deref() {
        let matched: Vec<&ProjectItem> = all.iter().copied().filter(|p| p.id == pid).collect();
        if !matched.is_empty() {
            return matched;
        }
    }
    all.to_vec()
}

struct ActivityPr<'a> {
    project: &'a ProjectItem,
    repo: &'a GitRepoSnapshot,
    branch: Option<&'a GitBranch>,
    pr: &'a GitPrDetail,
}

struct ActivityChange<'a> {
    project: &'a ProjectItem,
    repo: &'a GitRepoSnapshot,
    worktree: &'a GitWorktree,
    has_hard_collision: bool,
    collision_count: usize,
}

struct ActivityBranch<'a> {
    project: &'a ProjectItem,
    repo: &'a GitRepoSnapshot,
    branch: &'a GitBranch,
}

fn query_matches(q: &str, fields: &[&str]) -> bool {
    if q.is_empty() {
        return true;
    }
    fields.iter().any(|f| f.to_ascii_lowercase().contains(q))
}

fn collect_prs<'a>(projects: &[&'a ProjectItem], app: &'a Tasuke, q: &str) -> Vec<ActivityPr<'a>> {
    let mut out = Vec::new();
    for &project in projects {
        let Some(repo) = app.git_rail.repo_for_project(project) else {
            continue;
        };
        let slug = repo.repo_slug.as_deref().unwrap_or("");
        for pr in repo.prs.values() {
            let branch = repo.branches.iter().find(|b| b.name == pr.head_branch);
            let num_s = format!("#{}", pr.number);
            let title = pr.title.as_deref().unwrap_or("");
            let base = pr.base_branch.as_deref().unwrap_or("");
            let subj = branch.map_or("", |b| b.subject.as_str());
            if !query_matches(q, &[&num_s, title, &pr.head_branch, base, subj, &project.name, slug]) {
                continue;
            }
            out.push(ActivityPr { project, repo, branch, pr });
        }
    }
    out.sort_by_key(|item| {
        let state_rank = match item.pr.state {
            PrState::Open => 0u8,
            PrState::Draft => 1,
            PrState::Merged => 2,
            PrState::Closed => 3,
        };
        let urgent = matches!(item.pr.state, PrState::Open | PrState::Draft)
            && (item.pr.ci == GitCiState::Failure
                || item.pr.mergeable == GitMergeability::Conflicting
                || item.pr.review == GitReviewState::ChangesRequested);
        (state_rank, !urgent, std::cmp::Reverse(item.pr.number))
    });
    out
}

fn collect_changes<'a>(projects: &[&'a ProjectItem], app: &'a Tasuke, q: &str) -> Vec<ActivityChange<'a>> {
    let mut out = Vec::new();
    for &project in projects {
        let Some(repo) = app.git_rail.repo_for_project(project) else {
            continue;
        };
        let collisions = collisions_for_repo(app, project, repo);
        let slug = repo.repo_slug.as_deref().unwrap_or("");
        for wt in &repo.worktrees {
            let wt_cols: Vec<_> = collisions.iter().filter(|c| c.worktree_path == wt.path).collect();
            let has_hard_collision = wt_cols.iter().any(|c| c.hard);
            let collision_count = wt_cols.len();
            if wt.dirty.is_clean() && wt.operation.is_none() && collision_count == 0 {
                continue;
            }
            let branch_name = wt.branch.as_deref().unwrap_or("");
            let op_label = wt.operation.map_or("", |o| o.label());
            let file_match = q.is_empty()
                || wt.dirty.files.iter().any(|f| f.path.to_ascii_lowercase().contains(q));
            if !file_match && !query_matches(q, &[branch_name, &wt.label, &wt.path, op_label, &project.name, slug]) {
                continue;
            }
            out.push(ActivityChange {
                project,
                repo,
                worktree: wt,
                has_hard_collision,
                collision_count,
            });
        }
    }
    out.sort_by_key(|c| {
        (
            !c.has_hard_collision,
            c.worktree.dirty.conflicted == 0,
            std::cmp::Reverse(c.worktree.dirty.total_files()),
            c.project.name.as_str(),
        )
    });
    out
}

fn collect_branches<'a>(projects: &[&'a ProjectItem], app: &'a Tasuke, q: &str, now_secs: i64) -> Vec<ActivityBranch<'a>> {
    let mut out = Vec::new();
    for &project in projects {
        let Some(repo) = app.git_rail.repo_for_project(project) else {
            continue;
        };
        let slug = repo.repo_slug.as_deref().unwrap_or("");
        for branch in &repo.branches {
            let pr = repo.prs.get(&branch.name);
            let sessions = sessions_for_branch(app, project, repo, branch);
            if q.is_empty() && is_branch_stale(branch, pr, !sessions.is_empty(), now_secs) {
                continue;
            }
            let parent = branch.parent_branch.as_deref().unwrap_or("");
            if !query_matches(q, &[&branch.name, &branch.subject, parent, &branch.oid, &project.name, slug]) {
                continue;
            }
            out.push(ActivityBranch { project, repo, branch });
        }
    }
    out.sort_by_key(|b| {
        (
            b.branch.worktree_path.is_none(),
            b.branch.is_trunk,
            std::cmp::Reverse(b.branch.committer_unix),
            b.branch.name.as_str(),
        )
    });
    out
}

pub fn view(app: &Tasuke) -> Element<Msg> {
    let all_projects = git_projects(app);
    if all_projects.is_empty() {
        return container(
            column![
                icon(Icon::GitPullRequest).size(24.0).role(Role::Text3),
                text("No Git repositories yet").size(15.0).weight(600.0),
                text("Add a repository folder in Projects to track commits, pull requests, branches, and uncommitted changes here.")
                    .size(12.5)
                    .role(Role::Text2)
                    .center()
                    .wrap()
                    .max_width(380.0),
                button("Projects").compact().on_press(Msg::Show(Page::Projects)),
            ]
            .spacing(10.0)
            .align(Align::Center),
        )
        .center()
        .width(Fill)
        .height(Fill)
        .into();
    }

    let projects = scoped_projects(app, &all_projects);
    let show_project_badge = projects.len() > 1;
    let q = app.git_activity.query.trim().to_ascii_lowercase();
    let now_secs = (app.now() / 1000).max(0);

    let prs = collect_prs(&projects, app, &q);
    let commits = activity_commits(&projects, &app.git_rail, &q);
    let changes = collect_changes(&projects, app, &q);
    let branches = collect_branches(&projects, app, &q, now_secs);

    let header = top_bar(app, &all_projects);
    let filters = filter_bar(app, prs.len(), commits.len(), changes.len(), branches.len());

    let any_loaded = projects.iter().any(|p| app.git_rail.repo_for_project(p).is_some());
    let body: Element<Msg> = if !any_loaded {
        let notice = if app.git_rail.refreshing {
            "Scanning Git repositories…"
        } else {
            "No Git status loaded for these repositories yet."
        };
        let mut inner: Vec<Element<Msg>> = vec![panel(note(
            if app.git_rail.refreshing { Icon::Info } else { Icon::GitBranch },
            if app.git_rail.refreshing { Role::Accent } else { Role::Text2 },
            notice,
        ))];
        if !app.git_rail.refreshing {
            inner.push(
                button("Refresh")
                    .icon(Icon::RefreshCw)
                    .compact()
                    .on_press(Msg::GitRailRefresh)
                    .id("git-activity-empty-refresh")
                    .into(),
            );
        }
        container(column_of(inner).spacing(12.0).max_width(480.0))
            .center()
            .padding(24.0)
            .width(Fill)
            .height(Fill)
            .into()
    } else {
        let mut sections: Vec<Element<Msg>> = Vec::new();
        match app.git_activity.filter {
            GitActivityFilter::All => {
                sections.push(summary_strip(&prs, &changes, &branches, &commits));
                if !changes.is_empty() {
                    sections.push(changes_section(app, &changes, show_project_badge, MAX_WORKTREE_FILES_ALL));
                }
                if !prs.is_empty() {
                    sections.push(prs_section(app, &prs, show_project_badge));
                }
                if !commits.is_empty() {
                    let slice = &commits[..commits.len().min(MAX_ALL_COMMITS)];
                    sections.push(commits_section(slice, commits.len(), show_project_badge, now_secs as u64));
                }
                if changes.is_empty() && prs.is_empty() && commits.is_empty() {
                    if !branches.is_empty() {
                        sections.push(branches_section(app, &branches, show_project_badge, now_secs as u64));
                    } else {
                        sections.push(empty_filter_note(&q, "No Git activity matches your filter."));
                    }
                }
            }
            GitActivityFilter::PullRequests => {
                if prs.is_empty() {
                    sections.push(empty_filter_note(&q, "No pull requests found for the selected repositories."));
                } else {
                    sections.push(prs_section(app, &prs, show_project_badge));
                }
            }
            GitActivityFilter::Commits => {
                if commits.is_empty() {
                    sections.push(empty_filter_note(&q, "No recent commits match your filter."));
                } else {
                    sections.push(commits_section(&commits, commits.len(), show_project_badge, now_secs as u64));
                }
            }
            GitActivityFilter::Changes => {
                if changes.is_empty() {
                    sections.push(empty_filter_note(&q, "All working trees are clean."));
                } else {
                    sections.push(changes_section(app, &changes, show_project_badge, MAX_WORKTREE_FILES_TAB));
                }
            }
            GitActivityFilter::Branches => {
                if branches.is_empty() {
                    sections.push(empty_filter_note(&q, "No active branches match your filter."));
                } else {
                    sections.push(branches_section(app, &branches, show_project_badge, now_secs as u64));
                }
            }
        }

        scroll(
            container(column_of(sections).spacing(20.0).max_width(ACTIVITY_MAX_W))
                .align_x(Align::Center)
                .padding([20.0, 28.0, 32.0, 28.0])
                .width(Fill),
        )
        .key("git-activity")
        .into()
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

fn top_bar(app: &Tasuke, all_projects: &[&ProjectItem]) -> Element<Msg> {
    let mut left: Vec<Element<Msg>> = vec![
        icon(Icon::GitPullRequest).size(14.0).role(Role::Text2).into(),
        text("Git Activity").size(13.5).weight(650.0).into(),
    ];

    if all_projects.len() > 1 {
        let mut labels = vec!["All projects".to_owned()];
        let mut ids: Vec<Option<String>> = vec![None];
        for p in all_projects {
            labels.push(p.name.clone());
            ids.push(Some(p.id.clone()));
        }
        let at = app
            .git_activity
            .project
            .as_deref()
            .and_then(|pid| all_projects.iter().position(|p| p.id == pid).map(|i| i + 1))
            .unwrap_or(0);
        left.push(
            dropdown(labels, Some(at))
                .compact()
                .on_select(move |idx| Msg::GitActivitySelectProject(ids.get(idx).cloned().flatten()))
                .id("git-activity-project-picker")
                .into(),
        );
    } else if let Some(p) = all_projects.first() {
        let label = app
            .git_rail
            .repo_for_project(p)
            .and_then(|r| r.repo_slug.clone())
            .or_else(|| p.paths.first().and_then(|r| r.git_repo.clone()))
            .unwrap_or_else(|| p.name.clone());
        left.push(text(label).mono().size(11.0).role(Role::Text3).into());
    }

    let search = search_field(&app.git_activity.query)
        .placeholder("Filter commits, PRs, branches…")
        .on_change(Msg::GitActivityQuery)
        .width(220.0)
        .id("git-activity-search");
    let busy = app.git_rail.refreshing || app.git_rail.pr_refreshing;
    let refresh = icon_button(Icon::RefreshCw)
        .compact()
        .enabled(!busy)
        .on_press(Msg::GitRailRefresh)
        .id("git-activity-refresh")
        .label("Refresh Git activity")
        .tooltip("Refresh Git activity");
    let rail = icon_button(Icon::GitBranch)
        .compact()
        .selected(app.git_rail.open)
        .on_press(Msg::GitRailToggle)
        .id("git-activity-rail-toggle")
        .label("Toggle Git visualizer")
        .tooltip("Toggle Git visualizer (❖])");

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
    pr_count: usize,
    commit_count: usize,
    change_count: usize,
    branch_count: usize,
) -> Element<Msg> {
    let total = pr_count + commit_count + change_count;
    let tabs = segmented(
        [
            format!("All ({total})"),
            format!("PRs ({pr_count})"),
            format!("Commits ({commit_count})"),
            format!("Changes ({change_count})"),
            format!("Branches ({branch_count})"),
        ],
        Some(app.git_activity.filter.index()),
    )
    .on_select(|i| Msg::GitActivityFilter(GitActivityFilter::from_index(i)))
    .id("git-activity-filter");

    let status = if app.git_rail.refreshing || app.git_rail.pr_refreshing {
        "Refreshing…"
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

fn summary_strip(
    prs: &[ActivityPr<'_>],
    changes: &[ActivityChange<'_>],
    branches: &[ActivityBranch<'_>],
    commits: &[ActivityCommit<'_>],
) -> Element<Msg> {
    let open_prs = prs.iter().filter(|p| matches!(p.pr.state, PrState::Open | PrState::Draft)).count();
    let failing_prs = prs
        .iter()
        .filter(|p| {
            matches!(p.pr.state, PrState::Open | PrState::Draft)
                && (p.pr.ci == GitCiState::Failure || p.pr.mergeable == GitMergeability::Conflicting)
        })
        .count();
    let dirty_files: usize = changes.iter().map(|c| c.worktree.dirty.total_files()).sum();
    let added: usize = changes.iter().map(|c| c.worktree.dirty.added_lines).sum();
    let removed: usize = changes.iter().map(|c| c.worktree.dirty.removed_lines).sum();

    let pr_sub = if failing_prs > 0 {
        (format!("{failing_prs} failing CI"), Role::Danger)
    } else if open_prs > 0 {
        ("checks healthy".to_owned(), Role::Success)
    } else {
        ("none open".to_owned(), Role::Text3)
    };
    let change_sub = if dirty_files > 0 {
        (format!("+{added} -{removed} across {}", counted(changes.len(), "worktree", "worktrees")), Role::Warning)
    } else {
        ("all clean".to_owned(), Role::Text3)
    };
    let branch_sub = (format!("{} tracked", counted(branches.len(), "branch", "branches")), Role::Text3);
    let commit_sub = ("newest first".to_owned(), Role::Text3);

    row![
        stat_card(Icon::GitPullRequest, "Open PRs", open_prs.to_string(), pr_sub.0, pr_sub.1, GitActivityFilter::PullRequests),
        stat_card(Icon::FileText, "Uncommitted", dirty_files.to_string(), change_sub.0, change_sub.1, GitActivityFilter::Changes),
        stat_card(Icon::GitBranch, "Active Branches", branches.len().to_string(), branch_sub.0, branch_sub.1, GitActivityFilter::Branches),
        stat_card(Icon::GitCommitHorizontal, "Recent Commits", commits.len().to_string(), commit_sub.0, commit_sub.1, GitActivityFilter::Commits),
    ]
    .spacing(10.0)
    .width(Fill)
    .into()
}

fn stat_card(
    glyph: Icon,
    label: &'static str,
    value: String,
    sub: String,
    sub_role: Role,
    target: GitActivityFilter,
) -> Element<Msg> {
    let body = column![
        row![icon(glyph).size(12.5).role(Role::Text3), text(label).size(11.0).role(Role::Text2)]
            .spacing(5.0)
            .align(Align::Center),
        text(value).mono().tabular().size(18.0).weight(650.0),
        text(sub).size(10.5).role(sub_role).max_lines(1),
    ]
    .spacing(3.0)
    .width(Fill);
    let card = container(body).padding([10.0, 12.0]).fill(Tone::Chrome).border(Edge::Line).bevel().width(Fill);
    Element::from(crate::widgets::tap::tap(card, Msg::GitActivityFilter(target)).named(label)).width(Fill)
}

fn project_pill(project: &ProjectItem) -> Element<Msg> {
    row![
        hanko_badge(project_monogram(&project.name), Some(project_dye(&project.id)), false),
        text(compact_name(&project.name, 16)).size(11.0).weight(550.0).role(Role::Text2),
    ]
    .spacing(5.0)
    .align(Align::Center)
    .into()
}

fn changes_section(
    app: &Tasuke,
    changes: &[ActivityChange<'_>],
    show_project_badge: bool,
    max_files: usize,
) -> Element<Msg> {
    let mut cards: Vec<Element<Msg>> = Vec::new();
    for item in changes {
        let wt = item.worktree;
        let branch_name = wt.branch.as_deref().unwrap_or("detached HEAD");
        let mut head: Vec<Element<Msg>> = Vec::new();
        if show_project_badge {
            head.push(project_pill(item.project));
        }
        head.push(icon(Icon::GitBranch).size(12.5).role(Role::Accent).into());
        head.push(text(branch_name.to_owned()).mono().size(12.0).weight(600.0).into());
        if !wt.is_primary {
            head.push(tag(&wt.label, Role::Text3));
        }
        if let Some(op) = wt.operation {
            head.push(tag(op.label(), Role::Warning));
        }
        if item.has_hard_collision {
            head.push(tag("collision", Role::Danger));
        } else if item.collision_count > 0 {
            head.push(tag("shared checkout", Role::Warning));
        }
        head.push(spacer().into());
        if wt.dirty.added_lines > 0 || wt.dirty.removed_lines > 0 {
            head.push(text(format!("+{}", wt.dirty.added_lines)).mono().tabular().size(11.0).role(Role::Success).into());
            head.push(text(format!("-{}", wt.dirty.removed_lines)).mono().tabular().size(11.0).role(Role::Danger).into());
        }
        let linked = item
            .repo
            .branches
            .iter()
            .find(|b| b.name == branch_name)
            .map(|b| sessions_for_branch(app, item.project, item.repo, b))
            .unwrap_or_default();
        if let Some(conv) = linked.first() {
            head.push(
                button("Open thread")
                    .compact()
                    .on_press(Msg::Show(Page::Conversation(conv.id)))
                    .into(),
            );
        } else {
            let draft = format!(
                "Review the uncommitted changes on branch `{branch_name}` in `{}` ({} files changed).",
                wt.path,
                wt.dirty.total_files()
            );
            head.push(
                button("Review in thread")
                    .compact()
                    .on_press(Msg::GitActivityStartConversation {
                        project_id: item.project.id.clone(),
                        draft: Some(draft),
                    })
                    .into(),
            );
        }

        let mut rows: Vec<Element<Msg>> = vec![row_of(head).spacing(7.0).align(Align::Center).width(Fill).into()];
        if !wt.dirty.files.is_empty() {
            rows.push(divider().edge(Edge::Line).into());
            for file in wt.dirty.files.iter().take(max_files) {
                let role = match file.status {
                    GitDirtyKind::Conflicted => Role::Danger,
                    GitDirtyKind::Added => Role::Success,
                    GitDirtyKind::Deleted => Role::Danger,
                    GitDirtyKind::Untracked => Role::Text3,
                    GitDirtyKind::Modified | GitDirtyKind::Renamed => Role::Warning,
                };
                let mut frow: Vec<Element<Msg>> = vec![
                    text(file.status.code()).mono().size(11.0).weight(650.0).role(role).width(14.0).into(),
                    text(file.path.clone()).mono().size(11.5).role(Role::Text2).max_lines(1).width(Fill).into(),
                ];
                if file.staged {
                    frow.push(tag("staged", Role::Success));
                }
                if let Some(a) = file.added
                    && a > 0
                {
                    frow.push(text(format!("+{a}")).mono().tabular().size(10.5).role(Role::Success).into());
                }
                if let Some(r) = file.removed
                    && r > 0
                {
                    frow.push(text(format!("-{r}")).mono().tabular().size(10.5).role(Role::Danger).into());
                }
                rows.push(row_of(frow).spacing(6.0).align(Align::Center).width(Fill).into());
            }
            if wt.dirty.files.len() > max_files {
                rows.push(
                    text(format!("+{} more files", wt.dirty.files.len() - max_files))
                        .mono()
                        .size(10.5)
                        .role(Role::Text3)
                        .into(),
                );
            }
        }
        cards.push(panel(column_of(rows).spacing(6.0).width(Fill)));
    }

    column![heading(format!("Working changes · {}", changes.len())), column_of(cards).spacing(10.0).width(Fill)]
        .spacing(4.0)
        .width(Fill)
        .into()
}

fn prs_section(app: &Tasuke, prs: &[ActivityPr<'_>], show_project_badge: bool) -> Element<Msg> {
    let mut cards: Vec<Element<Msg>> = Vec::new();
    for item in prs {
        let pr = item.pr;
        let (state_label, state_role) = match pr.state {
            PrState::Open => ("OPEN", Role::Success),
            PrState::Draft => ("DRAFT", Role::Text3),
            PrState::Merged => ("MERGED", Role::Accent),
            PrState::Closed => ("CLOSED", Role::Danger),
        };
        let title = pr
            .title
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| item.branch.map(|b| b.subject.as_str()).filter(|s| !s.is_empty()))
            .unwrap_or(&pr.head_branch);

        let mut top: Vec<Element<Msg>> = vec![
            tag(state_label, state_role),
            text(format!("#{}", pr.number)).mono().tabular().size(12.0).weight(650.0).role(Role::Text2).into(),
            text(title.to_owned()).size(13.0).weight(600.0).max_lines(1).width(Fill).into(),
        ];
        if show_project_badge {
            top.push(project_pill(item.project));
        }

        let mut meta: Vec<Element<Msg>> = Vec::new();
        let branch_flow = match pr.base_branch.as_deref() {
            Some(base) => format!("{} → {base}", pr.head_branch),
            None => pr.head_branch.clone(),
        };
        meta.push(icon(Icon::GitBranch).size(11.5).role(Role::Text3).into());
        meta.push(text(branch_flow).mono().size(11.0).role(Role::Text2).max_lines(1).into());

        match pr.ci {
            GitCiState::Success if pr.ci_total > 0 => {
                meta.push(tag(&format!("CI {}/{}", pr.ci_passed, pr.ci_total), Role::Success));
            }
            GitCiState::Failure => {
                let label = if pr.ci_total > 0 {
                    format!("CI {}/{} failed", pr.ci_passed, pr.ci_total)
                } else {
                    "CI failed".to_owned()
                };
                meta.push(tag(&label, Role::Danger));
            }
            GitCiState::Pending => {
                meta.push(tag("CI pending", Role::Warning));
            }
            _ => {}
        }
        match pr.review {
            GitReviewState::Approved => meta.push(tag("approved", Role::Success)),
            GitReviewState::ChangesRequested => meta.push(tag("changes requested", Role::Danger)),
            GitReviewState::ReviewRequired => meta.push(tag("review needed", Role::Text3)),
            GitReviewState::None => {}
        }
        if pr.mergeable == GitMergeability::Conflicting {
            meta.push(tag("conflicts", Role::Danger));
        }
        for &issue_num in pr.linked_issues.iter().take(3) {
            meta.push(
                button(format!("#{issue_num}"))
                    .compact()
                    .mono()
                    .on_press(Msg::IssuesOpen { project: Some(item.project.id.clone()), number: Some(issue_num) })
                    .into(),
            );
        }

        meta.push(spacer().into());

        if let Some(branch) = item.branch {
            let sessions = sessions_for_branch(app, item.project, item.repo, branch);
            if let Some(conv) = sessions.first() {
                meta.push(
                    button("Open thread")
                        .compact()
                        .on_press(Msg::Show(Page::Conversation(conv.id)))
                        .into(),
                );
            }
        }
        if pr.ci == GitCiState::Failure && matches!(pr.state, PrState::Open | PrState::Draft) {
            let fixing = app.git_rail.fixing_ci == Some((item.repo.root.clone(), pr.number));
            let fix_req = GitFixCiRequest {
                project_id: item.project.id.clone(),
                repo_root: item.repo.root.clone(),
                worktree_path: item.branch.and_then(|b| b.worktree_path.clone()),
                branch: pr.head_branch.clone(),
                pr_number: pr.number,
                pr_state: pr.state,
                pr_url: pr.url.clone(),
                failed_checks: pr.failed_checks.clone(),
            };
            meta.push(
                button(if fixing { "Fetching logs…" } else { "Fix failing CI" })
                    .compact()
                    .enabled(!fixing)
                    .on_press(Msg::GitRailFixCi(fix_req))
                    .into(),
            );
        }
        if let Some(url) = &pr.url {
            meta.push(
                icon_button(Icon::ExternalLink)
                    .compact()
                    .on_press(Msg::OpenLink(url.clone()))
                    .label(format!("Open PR #{}", pr.number))
                    .tooltip("Open pull request in browser")
                    .into(),
            );
        }

        let mut rows: Vec<Element<Msg>> = vec![
            row_of(top).spacing(7.0).align(Align::Center).width(Fill).into(),
            row_of(meta).spacing(6.0).align(Align::Center).width(Fill).into(),
        ];
        if !pr.failed_checks.is_empty() && matches!(pr.state, PrState::Open | PrState::Draft) {
            rows.push(
                text(format!("Failing checks: {}", pr.failed_checks.join(", ")))
                    .mono()
                    .size(10.5)
                    .role(Role::Danger)
                    .wrap()
                    .into(),
            );
        }
        cards.push(panel(column_of(rows).spacing(6.0).width(Fill)));
    }

    column![heading(format!("Pull requests · {}", prs.len())), column_of(cards).spacing(8.0).width(Fill)]
        .spacing(4.0)
        .width(Fill)
        .into()
}

fn commits_section(
    commits: &[ActivityCommit<'_>],
    total_commits: usize,
    show_project_badge: bool,
    now_secs: u64,
) -> Element<Msg> {
    let mut rows: Vec<Element<Msg>> = Vec::new();
    for (idx, c) in commits.iter().enumerate() {
        if idx > 0 {
            rows.push(divider().edge(Edge::Line).into());
        }
        let age = if c.committer_unix > 0 {
            format_age(c.committer_unix as u64, now_secs)
        } else {
            String::new()
        };
        let mut line: Vec<Element<Msg>> = vec![
            text(c.sha.to_owned()).mono().size(11.0).role(Role::Accent).width(62.0).into(),
            text(c.subject.to_owned()).size(12.5).max_lines(1).width(Fill).into(),
            tag(&compact_name(c.branch, 22), Role::Text2),
        ];
        if show_project_badge {
            line.push(project_pill(c.project));
        }
        if !age.is_empty() {
            line.push(text(age).mono().tabular().size(10.5).role(Role::Text3).into());
        }
        rows.push(
            container(row_of(line).spacing(8.0).align(Align::Center).width(Fill))
                .padding([5.0, 2.0])
                .width(Fill)
                .into(),
        );
    }

    let mut head_row: Vec<Element<Msg>> = vec![heading(format!("Recent commits · {total_commits}")), spacer().into()];
    if total_commits > commits.len() {
        head_row.push(
            button(format!("View all {total_commits}"))
                .compact()
                .on_press(Msg::GitActivityFilter(GitActivityFilter::Commits))
                .into(),
        );
    }

    column![
        row_of(head_row).align(Align::Center).width(Fill),
        panel(column_of(rows).spacing(4.0).width(Fill)),
    ]
    .spacing(4.0)
    .width(Fill)
    .into()
}

fn branches_section(
    app: &Tasuke,
    branches: &[ActivityBranch<'_>],
    show_project_badge: bool,
    now_secs: u64,
) -> Element<Msg> {
    let mut rows: Vec<Element<Msg>> = Vec::new();
    for (idx, item) in branches.iter().enumerate() {
        if idx > 0 {
            rows.push(divider().edge(Edge::Line).into());
        }
        let b = item.branch;
        let wt = item.repo.worktree_for_branch(b);
        let pr = item.repo.prs.get(&b.name);
        let repo_issues = app.issues.repo_for_project(item.project);
        let linked_issue = linked_issue_for_branch(b, pr, repo_issues);
        let sessions = sessions_for_branch(app, item.project, item.repo, b);

        let mut line: Vec<Element<Msg>> = vec![
            icon(if b.is_trunk { Icon::GitCommitHorizontal } else { Icon::GitBranch })
                .size(12.5)
                .role(if wt.is_some() { Role::Accent } else { Role::Text3 })
                .into(),
            text(b.name.clone()).mono().size(12.0).weight(600.0).into(),
        ];
        if show_project_badge {
            line.push(project_pill(item.project));
        }
        if let Some(parent) = b.parent_branch.as_deref()
            && !b.is_trunk
        {
            line.push(text(format!("← {parent}")).mono().size(10.5).role(Role::Text3).into());
        }
        if b.ahead > 0 || b.behind > 0 {
            let mut ab = String::new();
            if b.ahead > 0 {
                ab.push_str(&format!("+{}", b.ahead));
            }
            if b.behind > 0 {
                if !ab.is_empty() {
                    ab.push(' ');
                }
                ab.push_str(&format!("-{}", b.behind));
            }
            line.push(text(ab).mono().tabular().size(10.5).role(Role::Text2).into());
        }
        if let Some(w) = wt {
            if let Some(d) = w.dirty.short_label() {
                line.push(tag(&d, if w.dirty.conflicted > 0 { Role::Danger } else { Role::Warning }));
            } else if !w.is_primary {
                line.push(tag(&w.label, Role::Text3));
            }
        }
        if let Some(p) = pr {
            let role = match p.state {
                PrState::Open => {
                    if p.ci == GitCiState::Failure {
                        Role::Danger
                    } else {
                        Role::Success
                    }
                }
                PrState::Merged => Role::Accent,
                _ => Role::Text3,
            };
            line.push(tag(&format!("PR #{}", p.number), role));
        }
        if let Some(num) = linked_issue {
            line.push(
                button(format!("#{num}"))
                    .compact()
                    .mono()
                    .on_press(Msg::IssuesOpen { project: Some(item.project.id.clone()), number: Some(num) })
                    .into(),
            );
        }
        line.push(spacer().into());
        if b.committer_unix > 0 {
            line.push(text(format_age(b.committer_unix as u64, now_secs)).mono().tabular().size(10.5).role(Role::Text3).into());
        }
        if let Some(conv) = sessions.first() {
            line.push(
                button("Open thread")
                    .compact()
                    .on_press(Msg::Show(Page::Conversation(conv.id)))
                    .into(),
            );
        }

        let mut block: Vec<Element<Msg>> = vec![row_of(line).spacing(6.0).align(Align::Center).width(Fill).into()];
        if !b.subject.is_empty() {
            block.push(
                row![
                    text(b.oid.clone()).mono().size(10.5).role(Role::Text3),
                    text(b.subject.clone()).size(11.5).role(Role::Text2).max_lines(1).width(Fill),
                ]
                .spacing(6.0)
                .padding([0.0, 0.0, 0.0, 18.0])
                .width(Fill)
                .into(),
            );
        }
        rows.push(container(column_of(block).spacing(3.0).width(Fill)).padding([5.0, 2.0]).width(Fill).into());
    }

    column![
        heading(format!("Active branches · {}", branches.len())),
        panel(column_of(rows).spacing(4.0).width(Fill)),
    ]
    .spacing(4.0)
    .width(Fill)
    .into()
}

fn empty_filter_note(q: &str, default_msg: &'static str) -> Element<Msg> {
    let msg = if q.is_empty() {
        default_msg.to_owned()
    } else {
        format!("No Git activity matching \"{q}\".")
    };
    panel(note(Icon::GitPullRequest, Role::Text3, msg))
}

fn counted(n: usize, singular: &str, plural: &str) -> String {
    if n == 1 { format!("1 {singular}") } else { format!("{n} {plural}") }
}

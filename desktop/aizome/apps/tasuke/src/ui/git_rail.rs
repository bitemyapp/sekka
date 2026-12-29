//! Slim, quiet right-side Git visualizer rail: live branch stack, linked
//! worktrees, uncommitted state, PR/CI status, and active-session collisions.

use std::collections::HashMap;

use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::kurbo::{BezPath, Circle, Line, Point as KPoint};
use aizome_kit::sidestep_ui::{LineCap, StrokeStyle};
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};

use super::conversation::compact_name;
use super::sidebar::{hanko_badge, project_dye, project_monogram};
use crate::app::{Conversation, Msg, Page, PrState, ProjectItem, Tasuke};
use crate::git::{
    GitBranch, GitCiState, GitDirtyKind, GitFixCiRequest, GitMergeability, GitPrDetail, GitRailScope, GitRepoSnapshot,
    GitReviewState, GitWorktree, collisions_for_repo, is_branch_stale, sessions_for_branch,
};
use crate::issues::linked_issue_for_branch;

const TRACK_W: f64 = 24.0;
const LANE_X: [f64; 3] = [6.0, 12.0, 18.0];
const MAX_DETAIL_FILES: usize = 8;
const MAX_DETAIL_CHECKS: usize = 4;
const MAX_DETAIL_COMMITS: usize = 3;

/// Quiet header control to toggle the Git rail.
/// Returns `None` on non-git windows when closed so unrelated pages stay uncluttered.
pub(super) fn header_toggle(
    app: &Tasuke,
    c: &Conversation,
    active_proj: Option<&ProjectItem>,
    voice_shown: bool,
) -> Option<Element<Msg>> {
    if c.is_remote() {
        return None;
    }
    let proj_has_git = active_proj.is_some_and(|p| {
        app.git_rail.repo_for_project(p).is_some()
            || p.paths.iter().any(|r| r.git_branch.is_some() || r.git_repo.is_some())
    });
    if !proj_has_git && !app.git_rail.open && !app.git_rail.has_any_git_repo(&app.projects) {
        return None;
    }

    let snap = active_proj.and_then(|p| app.git_rail.repo_for_project(p));
    if voice_shown || snap.is_none() {
        return Some(
            icon_button(Icon::GitBranch)
                .compact()
                .selected(app.git_rail.open)
                .on_press(Msg::GitRailToggle)
                .id("git-rail-toggle")
                .label("Git branches & worktrees")
                .tooltip("Git branches & worktrees (❖])")
                .into(),
        );
    }

    let snap = snap.expect("checked Some above");
    let proj = active_proj.expect("snap requires project");
    let collisions = collisions_for_repo(app, proj, snap);
    let has_hard_collision = collisions.iter().any(|col| col.hard);
    let has_soft_collision = !collisions.is_empty();
    let dirty_total = snap.dirty_file_count();
    let primary_wt = snap.primary_worktree();
    let branch_name = primary_wt
        .and_then(|w| w.branch.as_deref())
        .or_else(|| proj.paths.first().and_then(|r| r.git_branch.as_deref()))
        .unwrap_or(&snap.default_branch);
    let short_branch = compact_name(branch_name, 14);
    let dirty_short = primary_wt.and_then(|w| w.dirty.short_label());

    let dot_role = if has_hard_collision || snap.has_ci_failure() {
        Role::Danger
    } else if has_soft_collision || dirty_total > 0 {
        Role::Warning
    } else if snap.has_green_pr() {
        Role::Success
    } else {
        Role::Text3
    };

    let dot = canvas(dot_role, |c, rect, &role, theme| {
        let center = KPoint::new(rect.x0 + rect.width() * 0.5, rect.y0 + rect.height() * 0.5);
        c.fill(&Circle::new(center, 2.5), theme.role(role));
    })
    .width(7.0)
    .height(7.0);

    let mut label = short_branch;
    if let Some(d) = dirty_short {
        label.push_str(&format!(" · {d}"));
    }
    let inner = row![dot, text(label.clone()).mono().size(10.5).role(if app.git_rail.open { Role::Text } else { Role::Text2 })]
        .spacing(5.0)
        .align(Align::Center);
    let framed = container(inner)
        .padding([3.0, 7.0])
        .fill(if app.git_rail.open { Tone::Surface } else { Tone::Chrome })
        .border(if app.git_rail.open { Edge::Line } else { Edge::Color(Color::TRANSPARENT) });
    let tip = format!("Git rail · {branch_name} ({}) · ❖]", if app.git_rail.open { "hide" } else { "show" });
    Some(tooltip(Element::from(crate::widgets::tap::tap(framed, Msg::GitRailToggle).chosen(false).named(label)).id("git-rail-toggle"), tip))
}

/// The slim right-side Git visualizer rail (mounted only while `app.git_rail.open`).
pub(super) fn view(app: &Tasuke) -> Element<Msg> {
    let git_projects: Vec<&ProjectItem> = app
        .projects
        .iter()
        .filter(|p| {
            app.git_rail.repo_for_project(p).is_some()
                || p.paths.iter().any(|r| r.git_branch.is_some() || r.git_repo.is_some())
        })
        .collect();

    let active_project = resolve_project(app, &git_projects);
    let header = rail_header(app, active_project, git_projects.len());
    let body = match app.git_rail.scope {
        GitRailScope::Project => {
            if let Some(proj) = active_project {
                project_pane(app, proj)
            } else {
                all_projects_pane(app, &git_projects)
            }
        }
        GitRailScope::AllProjects => all_projects_pane(app, &git_projects),
    };

    container(column![header, body].width(Fill).height(Fill))
        .fill(Tone::Sunk)
        .width(Fill)
        .height(Fill)
        .into()
}

fn resolve_project<'a>(app: &'a Tasuke, git_projects: &[&'a ProjectItem]) -> Option<&'a ProjectItem> {
    if let Some(sel) = app.git_rail.selected_project.as_deref()
        && let Some(p) = git_projects.iter().copied().find(|p| p.id == sel)
    {
        return Some(p);
    }
    if let Page::Conversation(id) = app.page
        && let Some(pid) = app.conversation(id).and_then(|c| c.project.as_deref())
        && let Some(p) = git_projects.iter().copied().find(|p| p.id == pid)
    {
        return Some(p);
    }
    git_projects.first().copied()
}

fn rail_header(app: &Tasuke, active_project: Option<&ProjectItem>, total_git_projects: usize) -> Element<Msg> {
    let proj_tab_label = active_project.map_or_else(|| "Project".to_owned(), |p| compact_name(&p.name, 14));
    let on_proj = app.git_rail.scope == GitRailScope::Project && active_project.is_some();
    let on_all = !on_proj;

    let mut tabs: Vec<Element<Msg>> = Vec::new();
    if active_project.is_some() {
        tabs.push(scope_tab(proj_tab_label, on_proj, Msg::GitRailScope(GitRailScope::Project), "git-rail-tab-project"));
    }
    tabs.push(scope_tab(
        format!("All · {total_git_projects}"),
        on_all,
        Msg::GitRailScope(GitRailScope::AllProjects),
        "git-rail-tab-all",
    ));

    let refresh = icon_button(Icon::RefreshCw)
        .compact()
        .enabled(!app.git_rail.refreshing)
        .on_press(Msg::GitRailRefresh)
        .id("git-rail-refresh")
        .label("Refresh Git status")
        .tooltip("Refresh Git status");
    let close = icon_button(Icon::X)
        .compact()
        .on_press(Msg::GitRailClose)
        .id("git-rail-close")
        .label("Close Git rail")
        .tooltip("Close Git rail (❖])");

    column![
        row![row_of(tabs).spacing(10.0).align(Align::Center).width(Fill), refresh, close]
            .spacing(2.0)
            .align(Align::Center)
            .padding([4.0, 6.0, 3.0, 10.0])
            .height(32.0)
            .width(Fill),
        divider().edge(Edge::Line),
    ]
    .width(Fill)
    .into()
}

fn scope_tab(label: String, active: bool, msg: Msg, id: &'static str) -> Element<Msg> {
    struct TabLabel {
        active: bool,
    }
    impl aizome_kit::widget::Widget for TabLabel {
        fn name(&self) -> &'static str {
            "git-rail-tab"
        }
        fn layout(
            &mut self,
            cx: &mut aizome_kit::widget::LayoutCx,
            bc: aizome_kit::layout::Constraints,
        ) -> aizome_kit::layout::Size {
            let sz = cx.layout_child(0, bc.loosen());
            cx.place_child(0, aizome_kit::layout::Point::new(0.0, 2.0));
            bc.constrain(aizome_kit::layout::Size::new(sz.width, sz.height + 6.0))
        }
        fn paint_over(&self, cx: &mut aizome_kit::widget::PaintCx) {
            if self.active {
                let sz = cx.size();
                cx.canvas.fill_rect(
                    aizome_kit::layout::Rect::new(0.0, sz.height - 1.5, sz.width, sz.height),
                    cx.theme().role(Role::Accent),
                );
            }
        }
        fn hash(&self, h: &mut aizome_kit::hash::PaintHasher) {
            h.add(&self.active);
        }
    }
    let fg = if active { Role::Text } else { Role::Text3 };
    let weight = if active { 600.0 } else { 450.0 };
    let inner = Element::new(TabLabel { active }, vec![text(label.clone()).size(11.0).weight(weight).role(fg).into()]);
    Element::from(crate::widgets::tap::tap(inner, msg).named(label)).id(id)
}

#[derive(Clone, Copy, Hash)]
struct TrackSpec {
    my_lane: usize,
    node_role: Role,
    node_filled: bool,
    /// Straight vertical lanes continuing strictly past this row (`0..height`).
    pass_through: [Option<Role>; 3],
    /// Incoming vertical lines terminating at this row's node dot (`0..node_y`).
    incoming_to_node: Option<Role>,
    /// Outgoing curve from `(my_lane, node_y)` down to `(parent_lane, height)`.
    curve_to_parent: Option<(usize, Role)>,
}

fn branch_node_role(
    branch: &GitBranch,
    wt: Option<&GitWorktree>,
    pr: Option<&GitPrDetail>,
    has_collision: bool,
) -> Role {
    if branch.is_trunk {
        return Role::Text3;
    }
    if pr.is_some_and(|p| p.ci == GitCiState::Failure || p.mergeable == GitMergeability::Conflicting) {
        return Role::Danger;
    }
    if has_collision || wt.is_some_and(|w| !w.dirty.is_clean() || w.operation.is_some()) {
        return Role::Warning;
    }
    if wt.is_some() {
        return Role::Accent;
    }
    if pr.is_some_and(|p| matches!(p.state, PrState::Open) && p.ci == GitCiState::Success) {
        return Role::Success;
    }
    Role::Text3
}

/// Lays out `body` at `width - TRACK_W`, then stretches `track` to `body`'s exact height.
fn track_row(track: Element<Msg>, body: Element<Msg>) -> Element<Msg> {
    struct TrackRow;
    impl aizome_kit::widget::Widget for TrackRow {
        fn name(&self) -> &'static str {
            "git-track-row"
        }
        fn layout(
            &mut self,
            cx: &mut aizome_kit::widget::LayoutCx,
            bc: aizome_kit::layout::Constraints,
        ) -> aizome_kit::layout::Size {
            let total_w = if bc.max.width.is_finite() { bc.max.width } else { 240.0 };
            let body_w = (total_w - TRACK_W).max(0.0);
            let body_sz = cx.layout_child(
                1,
                aizome_kit::layout::Constraints {
                    min: aizome_kit::layout::Size::new(body_w, 0.0),
                    max: aizome_kit::layout::Size::new(body_w, bc.max.height),
                },
            );
            let h = body_sz.height.max(22.0);
            cx.layout_child(0, aizome_kit::layout::Constraints::tight(aizome_kit::layout::Size::new(TRACK_W, h)));
            cx.place_child(0, aizome_kit::layout::Point::ZERO);
            cx.place_child(1, aizome_kit::layout::Point::new(TRACK_W, ((h - body_sz.height) * 0.5).round()));
            bc.constrain(aizome_kit::layout::Size::new(total_w, h))
        }
    }
    Element::new(TrackRow, vec![track, body]).width(Fill).into()
}

fn draw_track(spec: TrackSpec) -> Element<Msg> {
    canvas(spec, |c, rect, s, theme| {
        let h = rect.height();
        let node_y = 11.5_f64.min(h * 0.5).round();
        let x_of = |lane: usize| rect.x0 + LANE_X[lane.min(2)];
        let stroke = StrokeStyle::new(1.4).with_cap(LineCap::Round);

        for lane in 0..3 {
            if let Some(role) = s.pass_through[lane] {
                let x = x_of(lane);
                c.stroke(&Line::new((x, rect.y0), (x, rect.y1)), &stroke, theme.role(role));
            }
        }
        let my_x = x_of(s.my_lane);
        if let Some(role) = s.incoming_to_node {
            c.stroke(&Line::new((my_x, rect.y0), (my_x, rect.y0 + node_y)), &stroke, theme.role(role));
        }
        if let Some((parent_lane, role)) = s.curve_to_parent {
            let px = x_of(parent_lane);
            let mut path = BezPath::new();
            path.move_to((my_x, rect.y0 + node_y));
            if parent_lane == s.my_lane {
                path.line_to((px, rect.y1));
            } else {
                let mid_y = rect.y0 + node_y + (rect.y1 - (rect.y0 + node_y)) * 0.55;
                path.curve_to((my_x, mid_y), (px, rect.y0 + node_y + 4.0), (px, rect.y1));
            }
            c.stroke(&path, &stroke, theme.role(role));
        }

        let center = KPoint::new(my_x, rect.y0 + node_y);
        let color = theme.role(s.node_role);
        if s.node_filled {
            c.fill(&Circle::new(center, 3.0), color);
        } else {
            c.fill(&Circle::new(center, 2.8), theme.sunk());
            c.stroke(&Circle::new(center, 2.8), &StrokeStyle::new(1.4), color);
        }
    })
    .width(TRACK_W)
    .height(Fill)
    .into()
}

fn draw_continuation_track(lanes: [Option<Role>; 3]) -> Element<Msg> {
    canvas(lanes, |c, rect, s, theme| {
        let stroke = StrokeStyle::new(1.4).with_cap(LineCap::Round);
        for lane in 0..3 {
            if let Some(role) = s[lane] {
                let x = rect.x0 + LANE_X[lane];
                c.stroke(&Line::new((x, rect.y0), (x, rect.y1)), &stroke, theme.role(role));
            }
        }
    })
    .width(TRACK_W)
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

fn project_pane(app: &Tasuke, proj: &ProjectItem) -> Element<Msg> {
    let Some(repo) = app.git_rail.repo_for_project(proj) else {
        let words = if app.git_rail.refreshing {
            "Scanning repository…"
        } else {
            "No Git status loaded yet."
        };
        return container(
            column![
                text(words).size(11.5).role(Role::Text3),
                button("Refresh").compact().on_press(Msg::GitRailRefresh),
            ]
            .spacing(8.0)
            .align(Align::Center),
        )
        .center()
        .padding([24.0, 12.0])
        .width(Fill)
        .height(Fill)
        .into();
    };

    let now_secs = (app.now() / 1000).max(0);
    let collisions = collisions_for_repo(app, proj, repo);
    let repo_issues = app.issues.repo_for_project(proj);
    let primary_path = proj.paths.first().map(|r| r.path.as_str());

    let mut top_items: Vec<Element<Msg>> = Vec::new();
    if let Some(col) = collisions.first() {
        let role = if col.hard { Role::Danger } else { Role::Warning };
        let label = format!("{} active on {} checkout", col.sessions.len(), col.worktree_label);
        let tip = format!(
            "{} checkout ({})\n{}",
            if col.hard { "Concurrent agent writes on" } else { "Active agent on dirty" },
            col.worktree_path,
            col.sessions.iter().map(|(_, t, _)| t.as_str()).collect::<Vec<_>>().join(" · ")
        );
        let strip = tooltip(
            row![
                icon(Icon::TriangleAlert).size(11.0).role(role),
                text(label).size(10.5).weight(550.0).role(role).width(Fill),
            ]
            .spacing(5.0)
            .align(Align::Center)
            .padding([5.0, 10.0])
            .width(Fill),
            tip,
        );
        top_items.push(strip);
        top_items.push(divider().edge(Edge::Line).into());
    }

    let mut active_branches: Vec<&GitBranch> = Vec::new();
    let mut stale_branches: Vec<&GitBranch> = Vec::new();
    for b in &repo.branches {
        let pr = repo.prs.get(&b.name);
        let sessions = sessions_for_branch(app, proj, repo, b);
        if is_branch_stale(b, pr, !sessions.is_empty(), now_secs) {
            stale_branches.push(b);
        } else {
            active_branches.push(b);
        }
    }

    let show_stale = app.git_rail.show_stale.contains(&repo.root);
    let visible: Vec<&GitBranch> = if show_stale {
        active_branches.iter().copied().chain(stale_branches.iter().copied()).collect()
    } else {
        active_branches.clone()
    };

    let lane_of: HashMap<&str, usize> =
        visible.iter().map(|b| (b.name.as_str(), (b.depth.min(2)) as usize)).collect();

    // Compute continuous subway tracks top-to-bottom across visible rows.
    let mut waiting_for: HashMap<&str, Role> = HashMap::new();
    let mut open_lanes: [Option<Role>; 3] = [None, None, None];
    let mut open_counts: [usize; 3] = [0, 0, 0];
    let mut rows: Vec<Element<Msg>> = Vec::new();

    for b in &visible {
        let my_lane = (b.depth.min(2)) as usize;
        let wt = repo.worktree_for_branch(b);
        let pr = repo.prs.get(&b.name);
        let sessions = sessions_for_branch(app, proj, repo, b);
        let has_col = wt.is_some_and(|w| collisions.iter().any(|c| c.worktree_path == w.path));
        let node_role = branch_node_role(b, wt, pr, has_col);

        let incoming_to_node = waiting_for.remove(b.name.as_str());
        if incoming_to_node.is_some() && open_counts[my_lane] > 0 {
            open_counts[my_lane] -= 1;
            if open_counts[my_lane] == 0 {
                open_lanes[my_lane] = None;
            }
        }

        let mut pass_through = [None; 3];
        for lane in 0..3 {
            if open_counts[lane] > 0 && lane != my_lane {
                pass_through[lane] = open_lanes[lane];
            } else if open_counts[lane] > 0 && lane == my_lane && incoming_to_node.is_none() {
                pass_through[lane] = open_lanes[lane];
            }
        }

        let curve_to_parent = if b.is_trunk {
            None
        } else {
            let parent_name = b.parent_branch.as_deref().unwrap_or(&repo.default_branch);
            let parent_lane = lane_of.get(parent_name).copied().unwrap_or(0);
            if visible.iter().any(|cand| cand.name == parent_name) {
                Some((parent_lane, node_role))
            } else {
                None
            }
        };

        let expanded = app
            .git_rail
            .expanded_branch
            .as_ref()
            .is_some_and(|(r, name)| r == &repo.root && name == &b.name);

        let spec = TrackSpec {
            my_lane,
            node_role,
            node_filled: b.is_trunk || wt.is_some(),
            pass_through,
            incoming_to_node,
            curve_to_parent,
        };

        let linked_issue = linked_issue_for_branch(b, pr, repo_issues);
        rows.push(branch_row(repo, b, wt, pr, &sessions, primary_path, spec, expanded, &proj.id, linked_issue));

        // Update active lanes below this row (for expanded detail continuation and next rows).
        if let Some((parent_lane, role)) = curve_to_parent {
            let parent_name = b.parent_branch.as_deref().unwrap_or(&repo.default_branch);
            if !waiting_for.contains_key(parent_name) {
                waiting_for.insert(parent_name, role);
                open_counts[parent_lane] += 1;
                open_lanes[parent_lane] = Some(role);
            }
        }

        if expanded {
            let mut cont_lanes = [None; 3];
            for lane in 0..3 {
                if open_counts[lane] > 0 {
                    cont_lanes[lane] = open_lanes[lane];
                }
            }
            let fixing = pr.is_some_and(|p| app.git_rail.fixing_ci == Some((repo.root.clone(), p.number)));
            rows.push(branch_detail(&proj.id, &repo.root, b, wt, pr, &sessions, cont_lanes, fixing));
        }
    }

    if !stale_branches.is_empty() {
        let count = stale_branches.len();
        let label = if show_stale {
            format!("Hide {count} stale")
        } else {
            format!("Show {count} stale")
        };
        let root_key = repo.root.clone();
        rows.push(
            container(
                crate::widgets::tap::tap(
                    row![
                        icon(if show_stale { Icon::ChevronUp } else { Icon::ChevronDown }).size(11.0).role(Role::Text3),
                        text(label.clone()).size(10.5).role(Role::Text3),
                    ]
                    .spacing(4.0)
                    .align(Align::Center)
                    .padding([4.0, 6.0]),
                    Msg::GitRailToggleStale(root_key),
                )
                .named(label),
            )
            .padding([4.0, 4.0, 4.0, 18.0])
            .width(Fill)
            .into(),
        );
    }

    top_items.push(
        scroll(column_of(rows).spacing(0.0).padding([4.0, 4.0, 10.0, 4.0]).width(Fill))
            .height(Fill)
            .key("git-rail-scroll")
            .into(),
    );
    column_of(top_items).width(Fill).height(Fill).into()
}

#[allow(clippy::too_many_arguments)]
fn branch_row(
    repo: &GitRepoSnapshot,
    branch: &GitBranch,
    wt: Option<&GitWorktree>,
    pr: Option<&GitPrDetail>,
    sessions: &[&Conversation],
    primary_path: Option<&str>,
    track: TrackSpec,
    expanded: bool,
    project_id: &str,
    linked_issue: Option<u64>,
) -> Element<Msg> {
    let mut line1: Vec<Element<Msg>> = vec![
        text(compact_name(&branch.name, 20))
            .mono()
            .size(10.5)
            .weight(if branch.is_trunk { 400.0 } else { 550.0 })
            .role(if branch.is_trunk { Role::Text3 } else { Role::Text })
            .width(Fill)
            .into(),
    ];

    if let Some(pr) = pr {
        let (pr_text, pr_role) = pr_compact(pr);
        let pr_el: Element<Msg> = text(pr_text).mono().size(9.5).role(pr_role).into();
        if let Some(url) = pr.url.clone() {
            line1.push(
                tooltip(
                    Element::from(
                        crate::widgets::tap::tap(pr_el, Msg::OpenLink(url))
                            .bleed(2.0)
                            .named(format!("PR #{}", pr.number)),
                    )
                    .id(format!("git-rail-pr-{}", pr.number)),
                    format!("Open PR #{}", pr.number),
                )
                .into(),
            );
        } else {
            line1.push(pr_el);
        }
    } else if branch.is_trunk && branch.upstream_ahead == 0 && branch.upstream_behind == 0 {
        line1.push(text("synced").mono().size(9.5).role(Role::Text3).into());
    }

    let mut meta: Vec<Element<Msg>> = Vec::new();
    let push_sep = |meta: &mut Vec<Element<Msg>>| {
        if !meta.is_empty() {
            meta.push(text("·").mono().size(9.0).role(Role::Faint).into());
        }
    };

    if let Some(wt) = wt {
        if let Some(dirty_lbl) = wt.dirty.short_label() {
            let role = if wt.dirty.conflicted > 0 { Role::Danger } else { Role::Warning };
            meta.push(text(dirty_lbl).mono().size(9.5).role(role).into());
        }
        if let Some(op) = wt.operation {
            push_sep(&mut meta);
            meta.push(text(op.label()).mono().size(9.5).role(Role::Warning).into());
        }
        if !wt.is_primary {
            push_sep(&mut meta);
            meta.push(text(compact_name(&wt.label, 12)).mono().size(9.5).role(Role::Accent).into());
        }
    }

    if branch.ahead > 0 || branch.behind > 0 {
        push_sep(&mut meta);
        let delta = match (branch.ahead, branch.behind) {
            (a, 0) => format!("↑{a}"),
            (0, b) => format!("↓{b}"),
            (a, b) => format!("↑{a} ↓{b}"),
        };
        meta.push(text(delta).mono().size(9.5).role(Role::Text3).into());
    }

    if let Some(pr) = pr {
        if pr.mergeable == GitMergeability::Conflicting {
            push_sep(&mut meta);
            meta.push(text("conflict").mono().size(9.5).role(Role::Danger).into());
        } else if pr.review == GitReviewState::Approved {
            push_sep(&mut meta);
            meta.push(text("approved").mono().size(9.5).role(Role::Success).into());
        } else if pr.review == GitReviewState::ChangesRequested {
            push_sep(&mut meta);
            meta.push(text("changes").mono().size(9.5).role(Role::Danger).into());
        }
    }

    if let Some(num) = linked_issue {
        push_sep(&mut meta);
        let pr_failing =
            pr.is_some_and(|p| p.ci == GitCiState::Failure || p.mergeable == GitMergeability::Conflicting);
        let role = if pr_failing { Role::Danger } else { Role::Text3 };
        let chip = row![
            icon(Icon::CircleDot).size(9.0).role(role),
            text(num.to_string()).mono().tabular().size(9.5).role(role),
        ]
        .spacing(2.0)
        .align(Align::Center);
        meta.push(
            tooltip(
                Element::from(
                    crate::widgets::tap::tap(
                        chip,
                        Msg::IssuesOpen { project: Some(project_id.to_owned()), number: Some(num) },
                    )
                    .named(format!("Issue #{num}")),
                ),
                format!("Open issue #{num}"),
            )
            .into(),
        );
    }

    if !sessions.is_empty() {
        push_sep(&mut meta);
        for c in sessions.iter().take(3) {
            let sq_role = if c.needs_you() {
                Role::Focus
            } else if c.is_busy() {
                Role::Accent
            } else {
                Role::Text3
            };
            meta.push(
                canvas(sq_role, |canvas, rect, &role, theme| {
                    canvas.fill_rect(rect, theme.role(role));
                })
                .width(5.0)
                .height(5.0)
                .into(),
            );
        }
    }

    let mut text_col: Vec<Element<Msg>> = vec![row_of(line1).spacing(4.0).align(Align::Center).width(Fill).into()];
    if !meta.is_empty() {
        text_col.push(row_of(meta).spacing(4.0).align(Align::Center).width(Fill).into());
    }

    let mut tip = branch.name.clone();
    if let Some(parent) = &branch.parent_branch {
        tip.push_str(&format!(" (on {parent})"));
    }
    if let Some(wt) = wt {
        tip.push_str(&format!("\nWorktree: {}", wt.path));
    }
    if primary_path.is_some() && wt.is_some_and(|w| primary_path == Some(w.path.as_str())) {
        tip.push_str(" (active project checkout)");
    }
    if let Some(pr) = pr {
        tip.push_str(&format!("\nPR #{} · {}/{} checks", pr.number, pr.ci_passed, pr.ci_total));
    }

    let row_content = track_row(
        draw_track(track),
        container(column_of(text_col).spacing(1.5).width(Fill)).padding([4.0, 6.0, 4.0, 1.0]).width(Fill).into(),
    );

    let toggle = crate::widgets::tap::tap(row_content, Msg::GitRailToggleBranch(repo.root.clone(), branch.name.clone()))
        .chosen(expanded)
        .named(branch.name.clone());

    let mut menu = Menu::new("Branch").item(MenuItem::new("Copy branch name", Msg::Copy(branch.name.clone())));
    if let Some(wt) = wt {
        menu = menu
            .item(MenuItem::new("Copy worktree path", Msg::Copy(wt.path.clone())))
            .item(MenuItem::new("Open in Hako", Msg::ProjectOpenInHako(wt.path.clone())));
    }
    if let Some(url) = pr.and_then(|p| p.url.clone()) {
        menu = menu.item(MenuItem::new("Open PR", Msg::OpenLink(url)));
    }
    if let Some(pr) = pr
        && pr.ci == GitCiState::Failure
    {
        menu = menu.item(MenuItem::new(
            format!("Fix failing CI on PR #{}", pr.number),
            Msg::GitRailFixCi(GitFixCiRequest {
                project_id: project_id.to_owned(),
                repo_root: repo.root.clone(),
                worktree_path: wt.map(|w| w.path.clone()),
                branch: branch.name.clone(),
                pr_number: pr.number,
                pr_state: pr.state,
                pr_url: pr.url.clone(),
                failed_checks: pr.failed_checks.clone(),
            }),
        ));
    }
    if let Some(num) = linked_issue {
        menu = menu.item(MenuItem::new(
            format!("Open issue #{num}"),
            Msg::IssuesOpen { project: Some(project_id.to_owned()), number: Some(num) },
        ));
    }
    menu = menu.separator().item(MenuItem::new("Refresh", Msg::GitRailRefresh));

    tooltip(context_menu(Element::from(toggle).width(Fill), menu).width(Fill), tip).key(("git-br", branch.name.clone()))
}

fn branch_detail(
    project_id: &str,
    repo_root: &str,
    branch: &GitBranch,
    wt: Option<&GitWorktree>,
    pr: Option<&GitPrDetail>,
    sessions: &[&Conversation],
    cont_lanes: [Option<Role>; 3],
    fixing_ci: bool,
) -> Element<Msg> {
    let mut lines: Vec<Element<Msg>> = Vec::new();

    if let Some(wt) = wt {
        for f in wt.dirty.files.iter().take(MAX_DETAIL_FILES) {
            let status_role = match f.status {
                GitDirtyKind::Conflicted => Role::Danger,
                GitDirtyKind::Untracked => Role::Warning,
                GitDirtyKind::Added => Role::Success,
                GitDirtyKind::Deleted => Role::Danger,
                _ => Role::Text2,
            };
            let mut right_stat: Vec<Element<Msg>> = Vec::new();
            match (f.added, f.removed) {
                (Some(a), Some(r)) if a > 0 || r > 0 => {
                    if a > 0 {
                        right_stat.push(text(format!("+{a}")).mono().size(9.0).role(Role::Success).into());
                    }
                    if r > 0 {
                        right_stat.push(text(format!("-{r}")).mono().size(9.0).role(Role::Danger).into());
                    }
                }
                _ if f.status == GitDirtyKind::Untracked => {
                    right_stat.push(text("new").mono().size(9.0).role(Role::Warning).into());
                }
                _ => {}
            }
            let file_name = f.path.rsplit('/').next().unwrap_or(&f.path);
            lines.push(
                row![
                    text(f.status.code()).mono().size(9.0).role(status_role),
                    text(compact_name(file_name, 22)).mono().size(9.5).role(Role::Text2).width(Fill),
                    row_of(right_stat).spacing(4.0),
                ]
                .spacing(5.0)
                .align(Align::Center)
                .width(Fill)
                .into(),
            );
        }
        if wt.dirty.files.len() > MAX_DETAIL_FILES {
            lines.push(
                text(format!("+{} more files", wt.dirty.files.len() - MAX_DETAIL_FILES))
                    .mono()
                    .size(9.0)
                    .role(Role::Text3)
                    .into(),
            );
        }
    }

    if let Some(pr) = pr {
        for check in pr.failed_checks.iter().take(MAX_DETAIL_CHECKS) {
            lines.push(
                row![
                    text("✕").mono().size(9.0).role(Role::Danger),
                    text(compact_name(check, 26)).mono().size(9.5).role(Role::Danger).width(Fill),
                ]
                .spacing(4.0)
                .align(Align::Center)
                .width(Fill)
                .into(),
            );
        }
        if pr.ci == GitCiState::Failure {
            let fix_label = if fixing_ci { "Fetching CI logs…" } else { "Fix failing CI" };
            let fix_req = GitFixCiRequest {
                project_id: project_id.to_owned(),
                repo_root: repo_root.to_owned(),
                worktree_path: wt.map(|w| w.path.clone()),
                branch: branch.name.clone(),
                pr_number: pr.number,
                pr_state: pr.state,
                pr_url: pr.url.clone(),
                failed_checks: pr.failed_checks.clone(),
            };
            lines.push(
                Element::from(
                    crate::widgets::tap::tap(
                        row![
                            icon(Icon::Wrench).size(10.0).role(Role::Danger),
                            text(fix_label).mono().size(9.5).role(Role::Danger),
                        ]
                        .spacing(4.0)
                        .align(Align::Center)
                        .padding([2.0, 2.0]),
                        Msg::GitRailFixCi(fix_req),
                    )
                    .named(format!("Fix failing CI #{}", pr.number)),
                )
                .id(format!("git-fix-ci-{}", pr.number))
                .width(Fill),
            );
        }
    }

    for commit in branch.recent_commits.iter().take(MAX_DETAIL_COMMITS) {
        lines.push(
            row![
                text(compact_name(&commit.sha, 7)).mono().size(9.0).role(Role::Text3),
                text(compact_name(&commit.subject, 24)).size(9.5).role(Role::Text2).width(Fill),
            ]
            .spacing(5.0)
            .align(Align::Center)
            .width(Fill)
            .into(),
        );
    }

    for c in sessions {
        let sq_role = if c.needs_you() {
            Role::Focus
        } else if c.is_busy() {
            Role::Accent
        } else {
            Role::Text3
        };
        let label = compact_name(&c.title, 26);
        lines.push(
            Element::from(
                crate::widgets::tap::tap(
                    row![
                        canvas(sq_role, |canvas, rect, &role, theme| {
                            canvas.fill_rect(rect, theme.role(role));
                        })
                        .width(5.0)
                        .height(5.0),
                        text(label.clone()).size(9.5).role(Role::Text2).width(Fill),
                    ]
                    .spacing(5.0)
                    .align(Align::Center)
                    .padding([1.5, 2.0])
                    .width(Fill),
                    Msg::Show(Page::Conversation(c.id)),
                )
                .named(label),
            )
            .width(Fill),
        );
    }

    if let Some(pr) = pr
        && let Some(url) = pr.url.clone()
    {
        let link_label = format!("Open PR #{}", pr.number);
        lines.push(
            Element::from(
                crate::widgets::tap::tap(
                    row![
                        icon(Icon::ExternalLink).size(10.0).role(Role::Accent),
                        text(link_label.clone()).mono().size(9.5).role(Role::Accent),
                    ]
                    .spacing(4.0)
                    .align(Align::Center)
                    .padding([2.0, 2.0]),
                    Msg::OpenLink(url),
                )
                .named(link_label),
            )
            .width(Fill),
        );
    }

    if lines.is_empty() {
        lines.push(
            text(format!("Clean · {}", compact_name(&branch.oid, 7)))
                .mono()
                .size(9.5)
                .role(Role::Text3)
                .into(),
        );
    }

    track_row(
        draw_continuation_track(cont_lanes),
        container(column_of(lines).spacing(2.5).width(Fill)).padding([2.0, 8.0, 7.0, 2.0]).width(Fill).into(),
    )
    .key(("git-det", branch.name.clone()))
}

fn all_projects_pane(app: &Tasuke, git_projects: &[&ProjectItem]) -> Element<Msg> {
    if git_projects.is_empty() {
        return container(
            column![
                icon(Icon::GitBranch).size(20.0).role(Role::Text3),
                text("No Git projects yet.").size(12.0).weight(600.0).role(Role::Text2),
                text("Add a repository folder in Projects to browse branches and worktrees.")
                    .size(11.0)
                    .role(Role::Text3)
                    .center()
                    .wrap()
                    .max_width(210.0),
                button("Projects").compact().on_press(Msg::Show(Page::Projects)),
            ]
            .spacing(8.0)
            .align(Align::Center),
        )
        .center()
        .padding([24.0, 12.0])
        .width(Fill)
        .height(Fill)
        .into();
    }

    let mut rows: Vec<Element<Msg>> = Vec::new();
    for p in git_projects {
        let snap = app.git_rail.repo_for_project(p);
        let monogram = project_monogram(&p.name);
        let dye = Some(project_dye(&p.id));
        let (status_text, status_role, summary) = if let Some(repo) = snap {
            let collisions = collisions_for_repo(app, p, repo);
            let dirty = repo.dirty_file_count();
            let (st, sr) = if collisions.iter().any(|c| c.hard) {
                ("⚠ busy".to_owned(), Role::Danger)
            } else if repo.has_ci_failure() {
                ("✕ CI".to_owned(), Role::Danger)
            } else if dirty > 0 {
                (format!("{dirty}M"), Role::Warning)
            } else {
                ("clean".to_owned(), Role::Success)
            };
            let mut sum_parts = vec![format!("{} br", repo.branches.len()), format!("{} wt", repo.worktrees.len())];
            let mut open_prs: Vec<&GitPrDetail> = repo
                .prs
                .values()
                .filter(|pr| matches!(pr.state, PrState::Open | PrState::Draft))
                .collect();
            open_prs.sort_by_key(|pr| {
                (
                    pr.ci != GitCiState::Failure && pr.mergeable != GitMergeability::Conflicting,
                    pr.number,
                )
            });
            sum_parts.extend(open_prs.into_iter().take(2).map(|pr| pr_compact(pr).0));
            (st, sr, sum_parts.join(" · "))
        } else {
            let br = p
                .paths
                .first()
                .and_then(|r| r.git_branch.as_deref())
                .unwrap_or("—");
            ("—".to_owned(), Role::Text3, br.to_owned())
        };

        let card = column![
            row![
                hanko_badge(monogram, dye, false),
                text(compact_name(&p.name, 16)).size(11.5).weight(600.0).role(Role::Text).width(Fill),
                text(status_text).mono().size(9.5).role(status_role),
            ]
            .spacing(6.0)
            .align(Align::Center)
            .width(Fill),
            container(text(summary).mono().size(9.5).role(Role::Text3)).padding([0.0, 0.0, 0.0, 22.0]),
        ]
        .spacing(2.0)
        .padding([6.0, 8.0])
        .width(Fill);

        rows.push(
            Element::from(
                crate::widgets::tap::tap(card, Msg::GitRailSelectProject(p.id.clone())).named(p.name.clone()),
            )
            .width(Fill)
            .key(("git-all", p.id.clone())),
        );
    }

    scroll(column_of(rows).spacing(1.0).padding([4.0, 4.0, 10.0, 4.0]).width(Fill))
        .height(Fill)
        .key("git-rail-all-scroll")
        .into()
}

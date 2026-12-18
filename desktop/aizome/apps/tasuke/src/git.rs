//! Window-side state model for the slim right-side Git visualizer rail.
//!
//! Kept independent of the `live` feature so fixtures and headless UI tests
//! drive the exact same types, staleness rules, session links, and collision
//! detection as live repositories.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use crate::app::{ConvId, Conversation, PrState, ProjectItem, Tasuke};

/// Default, minimum, and maximum widths (in points) for the right Git rail.
pub const DEFAULT_RAIL_WIDTH: f64 = 248.0;
pub const MIN_RAIL_WIDTH: f64 = 220.0;
pub const MAX_RAIL_WIDTH: f64 = 380.0;

/// Branches with no worktree, open PR, sessions, or commits ahead older than
/// this threshold fold behind `"Show N stale"`.
pub const STALE_BRANCH_SECS: i64 = 14 * 24 * 60 * 60;

/// Soft-collision window for another non-completed conversation on the same
/// project touching a dirty checkout.
const SOFT_COLLISION_WINDOW_MS: i64 = 2 * 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GitRailScope {
    #[default]
    Project,
    AllProjects,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GitCiState {
    #[default]
    None,
    Pending,
    Success,
    Failure,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GitMergeability {
    #[default]
    Unknown,
    Mergeable,
    Conflicting,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GitReviewState {
    #[default]
    None,
    Approved,
    ChangesRequested,
    ReviewRequired,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitPrDetail {
    pub number: u64,
    pub state: PrState,
    pub head_branch: String,
    pub base_branch: Option<String>,
    pub url: Option<String>,
    pub mergeable: GitMergeability,
    pub review: GitReviewState,
    pub ci: GitCiState,
    pub ci_passed: u16,
    pub ci_total: u16,
    pub failed_checks: Vec<String>,
    pub linked_issues: Vec<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitRepoOperation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    Bisect,
}

impl GitRepoOperation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Merge => "merging",
            Self::Rebase => "rebasing",
            Self::CherryPick => "cherry-picking",
            Self::Revert => "reverting",
            Self::Bisect => "bisecting",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitDirtyKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflicted,
}

impl GitDirtyKind {
    pub fn code(self) -> &'static str {
        match self {
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Untracked => "?",
            Self::Conflicted => "U",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitDirtyFile {
    pub path: String,
    pub status: GitDirtyKind,
    pub staged: bool,
    pub added: Option<usize>,
    pub removed: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitDirtySummary {
    pub staged: usize,
    pub modified: usize,
    pub untracked: usize,
    pub conflicted: usize,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub files: Vec<GitDirtyFile>,
}

impl GitDirtySummary {
    pub fn total_files(&self) -> usize {
        self.staged + self.modified + self.untracked + self.conflicted
    }

    pub fn is_clean(&self) -> bool {
        self.total_files() == 0
    }

    /// Compact inline dirty token (`"3M"`, `"2M 1?"`, `"1!"`, or `None` if clean).
    pub fn short_label(&self) -> Option<String> {
        if self.is_clean() {
            return None;
        }
        if self.conflicted > 0 {
            let other = self.staged + self.modified + self.untracked;
            if other > 0 {
                return Some(format!("{}! {other}M", self.conflicted));
            }
            return Some(format!("{}!", self.conflicted));
        }
        let tracked = self.staged + self.modified;
        match (tracked, self.untracked) {
            (t, 0) => Some(format!("{t}M")),
            (0, u) => Some(format!("{u}?")),
            (t, u) => Some(format!("{}M", t + u)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitCommitSummary {
    pub sha: String,
    pub subject: String,
    pub committer_unix: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitWorktree {
    pub path: String,
    pub label: String,
    pub is_primary: bool,
    pub branch: Option<String>,
    pub head_oid: String,
    pub locked: bool,
    pub prunable: bool,
    pub operation: Option<GitRepoOperation>,
    pub dirty: GitDirtySummary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitBranch {
    pub name: String,
    pub oid: String,
    pub parent_branch: Option<String>,
    pub depth: u8,
    pub ahead: u32,
    pub behind: u32,
    pub upstream: Option<String>,
    pub upstream_ahead: u32,
    pub upstream_behind: u32,
    pub committer_unix: i64,
    pub subject: String,
    pub worktree_path: Option<String>,
    pub recent_commits: Vec<GitCommitSummary>,
    pub is_trunk: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitRepoSnapshot {
    pub root: String,
    pub common_dir: String,
    pub repo_slug: Option<String>,
    pub default_branch: String,
    pub fingerprint: u64,
    pub worktrees: Vec<GitWorktree>,
    pub branches: Vec<GitBranch>,
    pub fetched_at_secs: u64,
    /// Pull / merge requests keyed by `head_branch`.
    pub prs: HashMap<String, GitPrDetail>,
}

impl GitRepoSnapshot {
    pub fn worktree_for_branch(&self, branch: &GitBranch) -> Option<&GitWorktree> {
        let path = branch.worktree_path.as_deref()?;
        self.worktrees.iter().find(|w| w.path == path)
    }

    pub fn primary_worktree(&self) -> Option<&GitWorktree> {
        self.worktrees.iter().find(|w| w.is_primary).or_else(|| self.worktrees.first())
    }

    pub fn dirty_file_count(&self) -> usize {
        self.worktrees.iter().map(|w| w.dirty.total_files()).sum()
    }

    pub fn has_ci_failure(&self) -> bool {
        self.prs.values().any(|pr| {
            matches!(pr.state, PrState::Open | PrState::Draft)
                && (pr.ci == GitCiState::Failure || pr.mergeable == GitMergeability::Conflicting)
        })
    }

    pub fn has_green_pr(&self) -> bool {
        self.prs.values().any(|pr| {
            matches!(pr.state, PrState::Open) && pr.ci == GitCiState::Success && pr.mergeable != GitMergeability::Conflicting
        })
    }

    /// Re-anchor `parent_branch` and `depth` when cached PR `base_branch` data
    /// provides a more authoritative parent than the local commit heuristic.
    pub fn apply_pr_parents(&mut self) {
        let names: HashSet<String> = self.branches.iter().map(|b| b.name.clone()).collect();
        let trunk = self.default_branch.clone();
        let mut parents: HashMap<String, Option<String>> =
            self.branches.iter().map(|b| (b.name.clone(), b.parent_branch.clone())).collect();
        for b in &self.branches {
            if b.is_trunk {
                parents.insert(b.name.clone(), None);
                continue;
            }
            if let Some(pr) = self.prs.get(&b.name)
                && let Some(base) = pr.base_branch.as_deref()
                && base != b.name
                && (names.contains(base) || base == trunk)
            {
                parents.insert(b.name.clone(), Some(base.to_owned()));
            }
        }
        // Break any cycles back to trunk.
        for name in &names {
            if name == &trunk {
                continue;
            }
            let mut seen = HashSet::new();
            seen.insert(name.clone());
            let mut cur = parents.get(name).and_then(|p| p.clone());
            while let Some(next) = cur {
                if !seen.insert(next.clone()) {
                    parents.insert(name.clone(), Some(trunk.clone()));
                    break;
                }
                if next == trunk {
                    break;
                }
                cur = parents.get(&next).and_then(|p| p.clone());
            }
        }
        for b in &mut self.branches {
            if b.is_trunk {
                b.parent_branch = None;
                b.depth = 0;
            } else {
                b.parent_branch = parents.get(&b.name).and_then(|p| p.clone());
                let mut depth = 0u8;
                let mut cur = Some(b.name.clone());
                let mut seen = HashSet::new();
                while let Some(n) = cur {
                    if n == trunk || !seen.insert(n.clone()) {
                        break;
                    }
                    depth = depth.saturating_add(1).min(3);
                    cur = parents.get(&n).and_then(|p| p.clone());
                }
                b.depth = depth.max(1);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitCollision {
    pub worktree_path: String,
    pub worktree_label: String,
    pub hard: bool,
    /// `(conv_id, title, is_busy_or_waiting)`
    pub sessions: Vec<(ConvId, String, bool)>,
}

#[derive(Clone, Debug)]
pub struct GitRailState {
    pub open: bool,
    pub width: f64,
    pub scope: GitRailScope,
    pub selected_project: Option<String>,
    /// Currently expanded `(repo_root, branch_name)` row.
    pub expanded_branch: Option<(String, String)>,
    /// Repo roots whose stale branches fold is expanded.
    pub show_stale: HashSet<String>,
    /// Cached snapshots keyed by canonical/configured project root path.
    pub repos: HashMap<String, GitRepoSnapshot>,
    /// Last observed Tier 0 mtime fingerprint keyed by project root path.
    pub fingerprints: HashMap<String, u64>,
    pub refreshing: bool,
    pub pr_refreshing: bool,
    pub last_local_refresh: Option<Instant>,
    pub last_forced_refresh: Option<Instant>,
    pub last_pr_refresh: Option<Instant>,
}

impl Default for GitRailState {
    fn default() -> Self {
        Self {
            open: false,
            width: DEFAULT_RAIL_WIDTH,
            scope: GitRailScope::Project,
            selected_project: None,
            expanded_branch: None,
            show_stale: HashSet::new(),
            repos: HashMap::new(),
            fingerprints: HashMap::new(),
            refreshing: false,
            pr_refreshing: false,
            last_local_refresh: None,
            last_forced_refresh: None,
            last_pr_refresh: None,
        }
    }
}

impl GitRailState {
    pub fn repo_for_project(&self, project: &ProjectItem) -> Option<&GitRepoSnapshot> {
        for root in &project.paths {
            if let Some(snap) = self.repos.get(&root.path) {
                return Some(snap);
            }
        }
        None
    }

    pub fn has_any_git_repo(&self, projects: &[ProjectItem]) -> bool {
        !self.repos.is_empty()
            || projects
                .iter()
                .any(|p| p.paths.iter().any(|r| r.git_branch.is_some() || r.git_repo.is_some()))
    }
}

/// Active branches stay visible; stale branches fold under `"Show N stale"`.
pub fn is_branch_stale(branch: &GitBranch, pr: Option<&GitPrDetail>, has_sessions: bool, now_secs: i64) -> bool {
    if branch.is_trunk || branch.worktree_path.is_some() || branch.ahead > 0 || has_sessions {
        return false;
    }
    if matches!(pr, Some(p) if matches!(p.state, PrState::Open | PrState::Draft)) {
        return false;
    }
    if now_secs > 0 && branch.committer_unix > 0 && now_secs.saturating_sub(branch.committer_unix) <= STALE_BRANCH_SECS
    {
        return false;
    }
    true
}

/// Local non-completed conversations in `project` targeting `branch`'s checkout
/// directory or referencing its PR number.
pub fn sessions_for_branch<'a>(
    app: &'a Tasuke,
    project: &ProjectItem,
    repo: &GitRepoSnapshot,
    branch: &GitBranch,
) -> Vec<&'a Conversation> {
    let primary_path = project.paths.first().map(|r| r.path.as_str());
    let pr_num = repo.prs.get(&branch.name).map(|p| p.number);
    let targets_branch_wt = primary_path.is_some_and(|p| {
        branch.worktree_path.as_deref() == Some(p)
            || (p == repo.root && repo.primary_worktree().and_then(|w| w.branch.as_deref()) == Some(&branch.name))
    });
    app.conversations
        .iter()
        .filter(|c| !c.is_remote() && !c.completed && c.project.as_deref() == Some(project.id.as_str()))
        .filter(|c| {
            let matches_pr = pr_num.is_some_and(|num| c.effective_pr(Some(project)).is_some_and(|p| p.number == num));
            targets_branch_wt || matches_pr
        })
        .collect()
}

/// Detect hard (2+ busy/waiting on the same checkout) and soft (1 busy/waiting
/// on a dirty checkout alongside another recent active conversation) collisions.
pub fn collisions_for_repo(app: &Tasuke, project: &ProjectItem, repo: &GitRepoSnapshot) -> Vec<GitCollision> {
    let Some(first) = project.paths.first() else {
        return Vec::new();
    };
    let wt = repo
        .worktrees
        .iter()
        .find(|w| w.path == first.path)
        .or_else(|| (first.path == repo.root).then(|| repo.primary_worktree()).flatten());
    let Some(wt) = wt else {
        return Vec::new();
    };

    let now_ms = app.now();
    let active_local: Vec<&Conversation> = app
        .conversations
        .iter()
        .filter(|c| !c.is_remote() && !c.completed && c.project.as_deref() == Some(project.id.as_str()))
        .collect();
    let busy: Vec<&Conversation> = active_local.iter().copied().filter(|c| c.is_busy() || c.needs_you()).collect();

    if busy.len() >= 2 {
        return vec![GitCollision {
            worktree_path: wt.path.clone(),
            worktree_label: wt.label.clone(),
            hard: true,
            sessions: busy.into_iter().map(|c| (c.id, c.title.clone(), true)).collect(),
        }];
    }

    if busy.len() == 1 && !wt.dirty.is_clean() {
        let busy_id = busy[0].id;
        let recent_others: Vec<&Conversation> = active_local
            .into_iter()
            .filter(|c| c.id != busy_id && now_ms.saturating_sub(c.updated) <= SOFT_COLLISION_WINDOW_MS)
            .collect();
        if !recent_others.is_empty() {
            let mut sessions = vec![(busy[0].id, busy[0].title.clone(), true)];
            for c in recent_others {
                sessions.push((c.id, c.title.clone(), false));
            }
            return vec![GitCollision {
                worktree_path: wt.path.clone(),
                worktree_label: wt.label.clone(),
                hard: false,
                sessions,
            }];
        }
    }

    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{ProjectPathItem, Tasuke};

    fn sample_repo(root: &str, dirty: bool) -> GitRepoSnapshot {
        let mut d = GitDirtySummary::default();
        if dirty {
            d.modified = 2;
            d.added_lines = 10;
            d.removed_lines = 3;
        }
        GitRepoSnapshot {
            root: root.into(),
            common_dir: format!("{root}/.git"),
            repo_slug: Some("bitemyapp/sekka".into()),
            default_branch: "main".into(),
            fingerprint: 1,
            worktrees: vec![GitWorktree {
                path: root.into(),
                label: "main".into(),
                is_primary: true,
                branch: Some("feat/rail".into()),
                head_oid: "abc1234".into(),
                locked: false,
                prunable: false,
                operation: None,
                dirty: d,
            }],
            branches: vec![
                GitBranch {
                    name: "feat/rail".into(),
                    oid: "abc1234".into(),
                    parent_branch: Some("main".into()),
                    depth: 1,
                    ahead: 2,
                    behind: 0,
                    upstream: None,
                    upstream_ahead: 0,
                    upstream_behind: 0,
                    committer_unix: 1_700_000_000,
                    subject: "add rail".into(),
                    worktree_path: Some(root.into()),
                    recent_commits: Vec::new(),
                    is_trunk: false,
                },
                GitBranch {
                    name: "old/merged".into(),
                    oid: "def5678".into(),
                    parent_branch: Some("main".into()),
                    depth: 1,
                    ahead: 0,
                    behind: 5,
                    upstream: None,
                    upstream_ahead: 0,
                    upstream_behind: 0,
                    committer_unix: 1_690_000_000,
                    subject: "old work".into(),
                    worktree_path: None,
                    recent_commits: Vec::new(),
                    is_trunk: false,
                },
                GitBranch {
                    name: "main".into(),
                    oid: "0001111".into(),
                    parent_branch: None,
                    depth: 0,
                    ahead: 0,
                    behind: 0,
                    upstream: Some("origin/main".into()),
                    upstream_ahead: 0,
                    upstream_behind: 0,
                    committer_unix: 1_700_000_000,
                    subject: "root".into(),
                    worktree_path: None,
                    recent_commits: Vec::new(),
                    is_trunk: true,
                },
            ],
            fetched_at_secs: 0,
            prs: HashMap::new(),
        }
    }

    #[test]
    fn classifies_active_vs_stale_and_collisions() {
        let mut app = Tasuke::fixture("home").unwrap();
        let now = app.now();
        let root = "/home/sam/work/sekka";
        let proj = ProjectItem {
            id: "sekka".into(),
            name: "Sekka".into(),
            paths: vec![ProjectPathItem {
                path: root.into(),
                exists: true,
                git_branch: Some("feat/rail".into()),
                git_repo: Some("bitemyapp/sekka".into()),
                git_pr: None,
            }],
            description: String::new(),
            last_used: now,
        };
        app.projects = vec![proj.clone()];
        let repo = sample_repo(root, true);

        let now_secs = 1_700_000_100;
        assert!(!is_branch_stale(&repo.branches[0], None, false, now_secs));
        assert!(is_branch_stale(&repo.branches[1], None, false, now_secs));
        assert!(!is_branch_stale(&repo.branches[2], None, false, now_secs));

        // Open PR rescues an otherwise stale branch.
        let open_pr = GitPrDetail {
            number: 42,
            state: PrState::Open,
            head_branch: "old/merged".into(),
            base_branch: Some("main".into()),
            url: None,
            mergeable: GitMergeability::Mergeable,
            review: GitReviewState::Approved,
            ci: GitCiState::Success,
            ci_passed: 2,
            ci_total: 2,
            failed_checks: Vec::new(),
            linked_issues: Vec::new(),
        };
        assert!(!is_branch_stale(&repo.branches[1], Some(&open_pr), false, now_secs));

        // Hard collision: 2 busy/waiting local conversations on the same checkout.
        let ids: Vec<ConvId> = app.conversations.iter().map(|c| c.id).take(2).collect();
        for &id in &ids {
            let c = app.conversation_mut(id).unwrap();
            c.project = Some("sekka".into());
            c.daemon_running = true;
            c.updated = now;
        }
        let cols = collisions_for_repo(&app, &proj, &repo);
        assert_eq!(cols.len(), 1);
        assert!(cols[0].hard);
        assert_eq!(cols[0].sessions.len(), 2);

        // Soft collision: 1 busy on dirty checkout + 1 recent idle conversation.
        let c1 = app.conversation_mut(ids[1]).unwrap();
        c1.daemon_running = false;
        c1.updated = now - 60_000;
        let soft = collisions_for_repo(&app, &proj, &repo);
        assert_eq!(soft.len(), 1);
        assert!(!soft[0].hard);
        assert_eq!(soft[0].sessions.len(), 2);

        // Clean checkout suppresses soft collision.
        let clean_repo = sample_repo(root, false);
        assert!(collisions_for_repo(&app, &proj, &clean_repo).is_empty());
    }
}

//! Window-side state model and pure link/filter helpers for `Page::Issues`.
//!
//! Kept independent of the `live` feature so fixtures and headless UI tests
//! exercise the exact same filtering, grouping, timestamp parsing, and
//! issue <-> branch/PR/conversation linking as live repositories.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use crate::app::{Conversation, ProjectItem, Tasuke};
use crate::git::{GitBranch, GitPrDetail, GitRepoSnapshot, sessions_for_branch};

const MAX_DRAFT_BODY_CHARS: usize = 600;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IssueState {
    #[default]
    Open,
    Closed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IssueFilter {
    #[default]
    Open,
    Mine,
    Linked,
    Closed,
}

impl IssueFilter {
    pub const ALL: [IssueFilter; 4] = [Self::Open, Self::Mine, Self::Linked, Self::Closed];

    pub fn index(self) -> usize {
        match self {
            Self::Open => 0,
            Self::Mine => 1,
            Self::Linked => 2,
            Self::Closed => 3,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        Self::ALL.get(idx).copied().unwrap_or(Self::Open)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueComment {
    pub author: String,
    pub body: String,
    pub created_at_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueItem {
    pub number: u64,
    pub title: String,
    pub state: IssueState,
    pub author: String,
    pub assignees: Vec<String>,
    pub labels: Vec<String>,
    pub body: String,
    pub url: Option<String>,
    pub created_at_secs: u64,
    pub updated_at_secs: u64,
    pub comments: Vec<IssueComment>,
    pub comment_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoIssues {
    pub root: String,
    pub repo_slug: Option<String>,
    pub items: Vec<IssueItem>,
    pub viewer_login: Option<String>,
    pub fetched_at_secs: u64,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct IssuesState {
    pub project: Option<String>,
    pub filter: IssueFilter,
    pub query: String,
    pub selected: Option<u64>,
    pub repos: HashMap<String, RepoIssues>,
    pub loading: bool,
    pub last_refresh: Option<Instant>,
    pub gh_notice: Option<String>,
}

impl IssuesState {
    pub fn repo_for_project(&self, project: &ProjectItem) -> Option<&RepoIssues> {
        for root in &project.paths {
            if let Some(repo) = self.repos.get(&root.path) {
                return Some(repo);
            }
        }
        None
    }

    pub fn open_count_for_project(&self, project: &ProjectItem) -> usize {
        self.repo_for_project(project)
            .map_or(0, |r| r.items.iter().filter(|i| i.state == IssueState::Open).count())
    }

    pub fn total_open_count(&self) -> usize {
        self.repos
            .values()
            .map(|r| r.items.iter().filter(|i| i.state == IssueState::Open).count())
            .sum()
    }
}

/// Zero-dependency ISO-8601 UTC timestamp parser (handles `Z`, fractional
/// seconds, and `+00:00` / `-HH:MM` offsets).
pub fn parse_rfc3339_unix(s: &str) -> Option<u64> {
    let bytes = s.trim().as_bytes();
    if bytes.len() < 19 || bytes[4] != b'-' || bytes[7] != b'-' || (bytes[10] != b'T' && bytes[10] != b' ') {
        return None;
    }
    let parse_u = |range: std::ops::Range<usize>| -> Option<i64> {
        std::str::from_utf8(bytes.get(range)?).ok()?.parse::<i64>().ok()
    };
    let year = parse_u(0..4)?;
    let month = parse_u(5..7)?;
    let day = parse_u(8..10)?;
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let hour = parse_u(11..13)?;
    let min = parse_u(14..16)?;
    let sec = parse_u(17..19)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=60).contains(&sec) {
        return None;
    }

    // Parse optional fractional seconds and timezone suffix.
    let mut i = 19;
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    let offset_secs = match bytes.get(i) {
        None | Some(b'Z') | Some(b'z') => 0i64,
        Some(sign @ (b'+' | b'-')) => {
            let oh = parse_u(i + 1..i + 3)?;
            let mut j = i + 3;
            if bytes.get(j) == Some(&b':') {
                j += 1;
            }
            let om = parse_u(j..j + 2)?;
            if !(0..=23).contains(&oh) || !(0..=59).contains(&om) {
                return None;
            }
            let mag = oh * 3600 + om * 60;
            if *sign == b'+' { mag } else { -mag }
        }
        _ => return None,
    };

    let days = days_from_civil(year, month as u32, day as u32);
    let unix = days * 86_400 + hour * 3600 + min * 60 + sec - offset_secs;
    u64::try_from(unix).ok()
}

/// Howard Hinnant's `days_from_civil`: days since 1970-01-01.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400; // [0, 399]
    let m = i64::from(m);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn parse_digits_from(bytes: &[u8], start: usize) -> Option<(u64, usize)> {
    let mut end = start;
    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    if end == start {
        return None;
    }
    // Reject immediately trailing alphanumerics like `#12ab` or `issue-4x`.
    if bytes.get(end).is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    let num = std::str::from_utf8(&bytes[start..end]).ok()?.parse::<u64>().ok()?;
    (num > 0).then_some((num, end))
}

/// Extract deduplicated issue numbers from explicit markers (`#N`, `issue/N`,
/// `issues/N`, `issue-N`, `gh-N`).
pub fn extract_issue_numbers(text: &str) -> Vec<u64> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut i = 0;

    let is_boundary = |idx: usize| idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
    let push_num = |n: u64, out: &mut Vec<u64>, seen: &mut HashSet<u64>| {
        if seen.insert(n) {
            out.push(n);
        }
    };

    while i < bytes.len() {
        if bytes[i] == b'#' && is_boundary(i)
            && let Some((num, end)) = parse_digits_from(bytes, i + 1)
        {
            push_num(num, &mut out, &mut seen);
            i = end;
            continue;
        }
        if is_boundary(i) {
            let rest = &bytes[i..];
            let prefix_len = ["issues/", "issue/", "issue-", "gh-"].into_iter().find_map(|p| {
                if rest.len() > p.len() && rest[..p.len()].eq_ignore_ascii_case(p.as_bytes()) {
                    Some(p.len())
                } else {
                    None
                }
            });
            if let Some(plen) = prefix_len
                && let Some((num, end)) = parse_digits_from(bytes, i + plen)
            {
                push_num(num, &mut out, &mut seen);
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn contains_issue_hash(text: &str, issue_num: u64) -> bool {
    extract_issue_numbers(text).contains(&issue_num)
}

pub fn linked_branch_for_issue<'a>(
    repo: &'a GitRepoSnapshot,
    issue_num: u64,
) -> Option<(&'a GitBranch, Option<&'a GitPrDetail>)> {
    // Prefer authoritative PR closingIssuesReferences / head_branch matches first.
    for branch in &repo.branches {
        if let Some(pr) = repo.prs.get(&branch.name)
            && pr.linked_issues.contains(&issue_num)
        {
            return Some((branch, Some(pr)));
        }
    }
    for branch in &repo.branches {
        if contains_issue_hash(&branch.name, issue_num) {
            return Some((branch, repo.prs.get(&branch.name)));
        }
    }
    for branch in &repo.branches {
        if branch.is_trunk {
            continue;
        }
        if branch.recent_commits.iter().any(|c| contains_issue_hash(&c.subject, issue_num)) {
            return Some((branch, repo.prs.get(&branch.name)));
        }
    }
    None
}

pub fn linked_issue_for_branch(
    branch: &GitBranch,
    pr: Option<&GitPrDetail>,
    repo_issues: Option<&RepoIssues>,
) -> Option<u64> {
    if let Some(num) = pr.and_then(|p| p.linked_issues.first().copied()) {
        return Some(num);
    }
    let from_name = extract_issue_numbers(&branch.name);
    if from_name.is_empty() {
        return None;
    }
    if let Some(ri) = repo_issues {
        if let Some(known) = from_name.iter().copied().find(|n| ri.items.iter().any(|i| i.number == *n)) {
            return Some(known);
        }
    }
    from_name.into_iter().next()
}

pub fn linked_conversation_for_issue<'a>(
    app: &'a Tasuke,
    project: &ProjectItem,
    repo: Option<&GitRepoSnapshot>,
    issue_num: u64,
) -> Option<&'a Conversation> {
    // Direct title match against active local conversations in this project.
    if let Some(conv) = app
        .conversations
        .iter()
        .find(|c| {
            !c.is_remote()
                && !c.completed
                && c.project.as_deref() == Some(project.id.as_str())
                && contains_issue_hash(&c.title, issue_num)
        })
    {
        return Some(conv);
    }
    // Otherwise check conversations attached to the linked branch/PR.
    let repo = repo?;
    let (branch, _) = linked_branch_for_issue(repo, issue_num)?;
    sessions_for_branch(app, project, repo, branch).into_iter().next()
}

pub fn is_issue_mine(issue: &IssueItem, viewer: Option<&str>) -> bool {
    let Some(viewer) = viewer.map(|v| v.trim().trim_start_matches('@')).filter(|v| !v.is_empty()) else {
        return false;
    };
    issue.assignees.iter().any(|a| a.trim().trim_start_matches('@').eq_ignore_ascii_case(viewer))
        || issue.author.trim().trim_start_matches('@').eq_ignore_ascii_case(viewer)
}

pub fn visible_issues<'a>(
    repo_issues: &'a RepoIssues,
    repo_snap: Option<&GitRepoSnapshot>,
    filter: IssueFilter,
    query: &str,
) -> Vec<&'a IssueItem> {
    let needle = query.trim().to_ascii_lowercase();
    let viewer = repo_issues.viewer_login.as_deref();
    repo_issues
        .items
        .iter()
        .filter(|item| match filter {
            IssueFilter::Open => item.state == IssueState::Open,
            IssueFilter::Closed => item.state == IssueState::Closed,
            IssueFilter::Mine => item.state == IssueState::Open && is_issue_mine(item, viewer),
            IssueFilter::Linked => {
                item.state == IssueState::Open && repo_snap.is_some_and(|r| linked_branch_for_issue(r, item.number).is_some())
            }
        })
        .filter(|item| {
            if needle.is_empty() {
                return true;
            }
            let num_tag = format!("#{}", item.number);
            num_tag.contains(&needle)
                || item.number.to_string().contains(&needle)
                || item.title.to_ascii_lowercase().contains(&needle)
                || item.author.to_ascii_lowercase().contains(&needle)
                || item.labels.iter().any(|l| l.to_ascii_lowercase().contains(&needle))
                || item.body.to_ascii_lowercase().contains(&needle)
        })
        .collect()
}

pub fn format_issue_draft(issue: &IssueItem, repo_slug: Option<&str>) -> String {
    let mut out = match repo_slug {
        Some(slug) => format!("Work on {slug} issue #{}: {}", issue.number, issue.title),
        None => format!("Work on issue #{}: {}", issue.number, issue.title),
    };
    if let Some(url) = issue.url.as_deref().filter(|u| !u.trim().is_empty()) {
        out.push_str(&format!("\n{url}"));
    }
    let body = issue.body.trim();
    if !body.is_empty() {
        let excerpt: String = body.chars().take(MAX_DRAFT_BODY_CHARS).collect();
        let ellipsis = if body.chars().count() > MAX_DRAFT_BODY_CHARS { "…" } else { "" };
        out.push_str(&format!("\n\n{excerpt}{ellipsis}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{GitCiState, GitCommitSummary, GitDirtySummary, GitMergeability, GitReviewState};
    use crate::app::PrState;

    #[test]
    fn parses_rfc3339_timestamps() {
        assert_eq!(parse_rfc3339_unix("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_unix("2026-12-18T15:00:00Z"), Some(1_797_606_000));
        assert_eq!(parse_rfc3339_unix("2026-12-18T15:00:00.123Z"), Some(1_797_606_000));
        assert_eq!(parse_rfc3339_unix("2026-12-18T16:00:00+01:00"), Some(1_797_606_000));
        assert_eq!(parse_rfc3339_unix("not-a-date"), None);
    }

    #[test]
    fn extracts_explicit_issue_numbers() {
        assert_eq!(extract_issue_numbers("fix issue/412 and #408"), vec![412, 408]);
        assert_eq!(extract_issue_numbers("feat/issue-99-bar gh-42 #99"), vec![99, 42]);
        assert_eq!(extract_issue_numbers("foo#123 bar issues/77"), vec![77]);
        assert_eq!(extract_issue_numbers("no numbers here 2026"), Vec::<u64>::new());
        assert_eq!(extract_issue_numbers("#12abc #0"), Vec::<u64>::new());
    }

    #[test]
    fn links_issues_branches_and_filters() {
        let mut prs = HashMap::new();
        prs.insert(
            "feat/git-rail".into(),
            GitPrDetail {
                number: 528,
                title: Some("Add slim right Git rail".into()),
                state: PrState::Open,
                head_branch: "feat/git-rail".into(),
                base_branch: Some("main".into()),
                url: None,
                mergeable: GitMergeability::Mergeable,
                review: GitReviewState::None,
                ci: GitCiState::Success,
                ci_passed: 4,
                ci_total: 4,
                failed_checks: Vec::new(),
                linked_issues: vec![412],
            },
        );
        let snap = GitRepoSnapshot {
            root: "/repo".into(),
            common_dir: "/repo/.git".into(),
            repo_slug: Some("bitemyapp/sekka".into()),
            default_branch: "main".into(),
            fingerprint: 1,
            worktrees: Vec::new(),
            branches: vec![
                GitBranch {
                    name: "feat/git-rail".into(),
                    oid: "aaa".into(),
                    parent_branch: Some("main".into()),
                    depth: 1,
                    ahead: 1,
                    behind: 0,
                    upstream: None,
                    upstream_ahead: 0,
                    upstream_behind: 0,
                    committer_unix: 1,
                    subject: "rail".into(),
                    worktree_path: None,
                    recent_commits: Vec::new(),
                    is_trunk: false,
                },
                GitBranch {
                    name: "fix/issue-408".into(),
                    oid: "bbb".into(),
                    parent_branch: Some("main".into()),
                    depth: 1,
                    ahead: 1,
                    behind: 0,
                    upstream: None,
                    upstream_ahead: 0,
                    upstream_behind: 0,
                    committer_unix: 1,
                    subject: "fix".into(),
                    worktree_path: None,
                    recent_commits: vec![GitCommitSummary {
                        sha: "bbb".into(),
                        subject: "fixes #408".into(),
                        committer_unix: 1,
                    }],
                    is_trunk: false,
                },
            ],
            fetched_at_secs: 0,
            prs,
        };
        let repo_issues = RepoIssues {
            root: "/repo".into(),
            repo_slug: Some("bitemyapp/sekka".into()),
            viewer_login: Some("scott".into()),
            fetched_at_secs: 0,
            error: None,
            items: vec![
                IssueItem {
                    number: 412,
                    title: "Git rail issues".into(),
                    state: IssueState::Open,
                    author: "scott".into(),
                    assignees: vec!["scott".into()],
                    labels: vec!["tasuke".into()],
                    body: "Add Page::Issues".into(),
                    url: Some("https://github.com/bitemyapp/sekka/issues/412".into()),
                    created_at_secs: 1,
                    updated_at_secs: 2,
                    comments: Vec::new(),
                    comment_count: 0,
                },
                IssueItem {
                    number: 408,
                    title: "BIOS 4Kn hang".into(),
                    state: IssueState::Open,
                    author: "dev".into(),
                    assignees: Vec::new(),
                    labels: vec!["bug".into()],
                    body: "Check sector size".into(),
                    url: None,
                    created_at_secs: 1,
                    updated_at_secs: 2,
                    comments: Vec::new(),
                    comment_count: 0,
                },
                IssueItem {
                    number: 419,
                    title: "gh auth hint".into(),
                    state: IssueState::Open,
                    author: "mika".into(),
                    assignees: Vec::new(),
                    labels: vec!["dx".into()],
                    body: "Hint when logged out".into(),
                    url: None,
                    created_at_secs: 1,
                    updated_at_secs: 2,
                    comments: Vec::new(),
                    comment_count: 0,
                },
                IssueItem {
                    number: 401,
                    title: "Old closed issue".into(),
                    state: IssueState::Closed,
                    author: "scott".into(),
                    assignees: Vec::new(),
                    labels: Vec::new(),
                    body: String::new(),
                    url: None,
                    created_at_secs: 1,
                    updated_at_secs: 2,
                    comments: Vec::new(),
                    comment_count: 0,
                },
            ],
        };

        assert_eq!(linked_branch_for_issue(&snap, 412).map(|(b, _)| b.name.as_str()), Some("feat/git-rail"));
        assert_eq!(linked_branch_for_issue(&snap, 408).map(|(b, _)| b.name.as_str()), Some("fix/issue-408"));
        assert_eq!(linked_branch_for_issue(&snap, 419), None);
        assert_eq!(linked_issue_for_branch(&snap.branches[0], snap.prs.get("feat/git-rail"), Some(&repo_issues)), Some(412));
        assert_eq!(linked_issue_for_branch(&snap.branches[1], None, Some(&repo_issues)), Some(408));

        assert_eq!(visible_issues(&repo_issues, Some(&snap), IssueFilter::Open, "").len(), 3);
        assert_eq!(visible_issues(&repo_issues, Some(&snap), IssueFilter::Mine, "").iter().map(|i| i.number).collect::<Vec<_>>(), vec![412]);
        assert_eq!(visible_issues(&repo_issues, Some(&snap), IssueFilter::Linked, "").iter().map(|i| i.number).collect::<Vec<_>>(), vec![412, 408]);
        assert_eq!(visible_issues(&repo_issues, Some(&snap), IssueFilter::Closed, "").iter().map(|i| i.number).collect::<Vec<_>>(), vec![401]);
        assert_eq!(visible_issues(&repo_issues, Some(&snap), IssueFilter::Open, "408").len(), 1);
        assert_eq!(visible_issues(&repo_issues, Some(&snap), IssueFilter::Open, "dx").len(), 1);

        let draft = format_issue_draft(&repo_issues.items[0], Some("bitemyapp/sekka"));
        assert!(draft.contains("bitemyapp/sekka issue #412: Git rail issues"));
        assert!(draft.contains("https://github.com/bitemyapp/sekka/issues/412"));
        let _ = GitDirtySummary::default();
    }
}

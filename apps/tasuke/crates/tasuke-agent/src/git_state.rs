//! Local Git repository, worktree, branch-stack, and dirty-state inspection.
//!
//! Purely read-only and offline: never runs `git fetch` or any mutating/network
//! git command, and sets `GIT_OPTIONAL_LOCKS=0` so background polling never
//! races `.git/index.lock`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::projects::{inspect_git_repo_slug, resolve_git_common_dir, resolve_git_dir};

const MAX_FINGERPRINT_DEPTH: usize = 4;
const MAX_FINGERPRINT_ENTRIES: usize = 128;
const MAX_STACK_SCAN_BRANCHES: usize = 24;
const MAX_COMMIT_LOG_BRANCHES: usize = 12;
const MAX_WORKTREES: usize = 12;
const MAX_DIRTY_FILES: usize = 40;
const MAX_RECENT_COMMITS: usize = 5;
const MAX_TRUNK_COMMITS: usize = 10;
const MAX_STACK_DEPTH: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoOperation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    Bisect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirtyKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflicted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirtyFile {
    pub path: String,
    pub status: DirtyKind,
    pub staged: bool,
    pub added: Option<usize>,
    pub removed: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirtySummary {
    pub staged: usize,
    pub modified: usize,
    pub untracked: usize,
    pub conflicted: usize,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub files: Vec<DirtyFile>,
}

impl DirtySummary {
    pub fn total_files(&self) -> usize {
        self.staged + self.modified + self.untracked + self.conflicted
    }

    pub fn is_clean(&self) -> bool {
        self.total_files() == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitSummary {
    pub sha: String,
    pub subject: String,
    pub committer_unix: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub path: String,
    pub label: String,
    pub is_primary: bool,
    pub branch: Option<String>,
    pub head_oid: String,
    pub locked: bool,
    pub prunable: bool,
    pub operation: Option<RepoOperation>,
    pub dirty: DirtySummary,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchInfo {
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
    pub recent_commits: Vec<CommitSummary>,
    pub is_trunk: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSnapshot {
    pub root: String,
    pub common_dir: String,
    pub repo_slug: Option<String>,
    pub default_branch: String,
    pub fingerprint: u64,
    pub worktrees: Vec<WorktreeInfo>,
    pub branches: Vec<BranchInfo>,
    pub fetched_at_secs: u64,
}

fn fnv1a_bytes(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(0x100000001b3);
    }
}

fn fnv1a_meta(hash: &mut u64, path: &Path) {
    fnv1a_bytes(hash, path.to_string_lossy().as_bytes());
    match std::fs::metadata(path) {
        Ok(meta) => {
            fnv1a_bytes(hash, b"1");
            fnv1a_bytes(hash, &meta.len().to_le_bytes());
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0u128, |d| d.as_nanos());
            fnv1a_bytes(hash, &mtime.to_le_bytes());
        }
        Err(_) => fnv1a_bytes(hash, b"0"),
    }
}

fn fnv1a_dir_entries(hash: &mut u64, dir: &Path, depth: usize, remaining: &mut usize) {
    if depth == 0 || *remaining == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if *remaining == 0 {
            break;
        }
        *remaining -= 1;
        fnv1a_meta(hash, &path);
        if path.is_dir() {
            fnv1a_dir_entries(hash, &path, depth - 1, remaining);
        }
    }
}

fn detect_operation(gitdir: &Path) -> Option<RepoOperation> {
    if gitdir.join("rebase-merge").exists() || gitdir.join("rebase-apply").exists() {
        Some(RepoOperation::Rebase)
    } else if gitdir.join("MERGE_HEAD").exists() {
        Some(RepoOperation::Merge)
    } else if gitdir.join("CHERRY_PICK_HEAD").exists() {
        Some(RepoOperation::CherryPick)
    } else if gitdir.join("REVERT_HEAD").exists() {
        Some(RepoOperation::Revert)
    } else if gitdir.join("BISECT_LOG").exists() {
        Some(RepoOperation::Bisect)
    } else {
        None
    }
}

/// Fast, zero-subprocess fingerprint of repository refs, worktrees, index,
/// and active merge/rebase sentinel files.
pub fn git_fingerprint(root: &Path) -> Option<u64> {
    let gitdir = resolve_git_dir(root)?;
    let common_dir = resolve_git_common_dir(&gitdir);
    let mut hash: u64 = 0xcbf29ce484222325;

    for rel in ["HEAD", "index", "MERGE_HEAD", "rebase-merge", "rebase-apply", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG"] {
        fnv1a_meta(&mut hash, &gitdir.join(rel));
    }
    fnv1a_meta(&mut hash, &common_dir.join("packed-refs"));

    let mut remaining = MAX_FINGERPRINT_ENTRIES;
    fnv1a_dir_entries(&mut hash, &common_dir.join("refs").join("heads"), MAX_FINGERPRINT_DEPTH, &mut remaining);

    let wt_dir = common_dir.join("worktrees");
    if let Ok(rd) = std::fs::read_dir(&wt_dir) {
        let mut names: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        names.sort();
        for wt in names.into_iter().take(MAX_WORKTREES) {
            fnv1a_meta(&mut hash, &wt.join("HEAD"));
            fnv1a_meta(&mut hash, &wt.join("index"));
            for rel in ["MERGE_HEAD", "rebase-merge", "rebase-apply", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG"] {
                fnv1a_meta(&mut hash, &wt.join(rel));
            }
        }
    }

    Some(hash)
}

#[cfg(test)]
thread_local! {
    /// The git commands this thread has run, for tests of what a look costs.
    static GIT_RUNS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn git_cmd(dir: &Path, args: &[&str]) -> Option<String> {
    #[cfg(test)]
    GIT_RUNS.with_borrow_mut(|r| r.push(args.join(" ")));
    let out = Command::new("git")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Answers of [`git_fixed`] kept before starting over.
const MAX_FIXED_ANSWERS: usize = 1024;

/// Run a git command whose answer can't change, and remember it: one about
/// commits named by their full hashes. The rail looks every few seconds, and
/// most branches haven't moved since the last look.
fn git_fixed(dir: &Path, args: &[&str]) -> Option<String> {
    static ANSWERS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
    let key = args.join("\0");
    let known = |m: &Option<HashMap<String, String>>| m.as_ref().and_then(|m| m.get(&key).cloned());
    if let Some(out) = known(&ANSWERS.lock().unwrap_or_else(|e| e.into_inner())) {
        return Some(out);
    }
    let out = git_cmd(dir, args)?;
    let mut answers = ANSWERS.lock().unwrap_or_else(|e| e.into_inner());
    let answers = answers.get_or_insert_default();
    if answers.len() >= MAX_FIXED_ANSWERS {
        answers.clear();
    }
    answers.insert(key, out.clone());
    Some(out)
}

/// The Git directory `root` shares with its repository's other worktrees.
pub fn common_dir(root: &Path) -> Option<PathBuf> {
    let dir = resolve_git_common_dir(&resolve_git_dir(root)?);
    Some(dir.canonicalize().unwrap_or(dir))
}

#[derive(Default)]
struct RawWorktree {
    path: String,
    head_oid: String,
    branch: Option<String>,
    bare: bool,
    locked: bool,
    prunable: bool,
}

fn parse_worktrees(porcelain: &str) -> Vec<RawWorktree> {
    let mut out = Vec::new();
    let mut cur: Option<RawWorktree> = None;

    for line in porcelain.lines() {
        if line.is_empty() {
            if let Some(wt) = cur.take()
                && !wt.path.is_empty()
            {
                out.push(wt);
            }
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(wt) = cur.take()
                && !wt.path.is_empty()
            {
                out.push(wt);
            }
            cur = Some(RawWorktree { path: path.to_owned(), ..RawWorktree::default() });
        } else if let Some(wt) = cur.as_mut() {
            if let Some(oid) = line.strip_prefix("HEAD ") {
                wt.head_oid = oid.trim().to_owned();
            } else if let Some(branch) = line.strip_prefix("branch refs/heads/") {
                wt.branch = Some(branch.trim().to_owned());
            } else if line == "bare" {
                wt.bare = true;
            } else if line == "locked" || line.starts_with("locked ") {
                wt.locked = true;
            } else if line == "prunable" || line.starts_with("prunable ") {
                wt.prunable = true;
            }
        }
    }
    if let Some(wt) = cur
        && !wt.path.is_empty()
    {
        out.push(wt);
    }
    out
}

fn parse_numstat(output: &str, out: &mut HashMap<String, (usize, usize)>) {
    for line in output.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(add_s), Some(del_s), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let (Ok(add), Ok(del)) = (add_s.parse::<usize>(), del_s.parse::<usize>()) else {
            continue;
        };
        // Rename format in numstat can look like `dir/{old => new}` or `old => new`; keep literal path match fallback.
        let entry = out.entry(path.to_owned()).or_insert((0, 0));
        entry.0 += add;
        entry.1 += del;
    }
}

fn inspect_dirty(wt_path: &Path) -> DirtySummary {
    let mut summary = DirtySummary::default();
    let Some(status_out) = git_cmd(wt_path, &["status", "--porcelain=v2", "--branch", "-uall"]) else {
        return summary;
    };

    let mut numstat: HashMap<String, (usize, usize)> = HashMap::new();
    // Lines are counted only where the status has some: most worktrees are clean.
    let (mut in_index, mut in_worktree) = (false, false);
    for line in status_out.lines() {
        match line.as_bytes() {
            [b'1' | b'2', b' ', x, y, ..] => {
                in_index |= *x != b'.';
                in_worktree |= *y != b'.';
            }
            [b'u', b' ', ..] => (in_index, in_worktree) = (true, true),
            _ => {}
        }
    }
    if in_worktree
        && let Some(unstaged) = git_cmd(wt_path, &["diff", "--numstat"])
    {
        parse_numstat(&unstaged, &mut numstat);
    }
    if in_index
        && let Some(staged) = git_cmd(wt_path, &["diff", "--cached", "--numstat"])
    {
        parse_numstat(&staged, &mut numstat);
    }

    for (add, del) in numstat.values() {
        summary.added_lines += add;
        summary.removed_lines += del;
    }

    let push_file = |summary: &mut DirtySummary, path: String, status: DirtyKind, staged: bool| {
        if summary.files.len() >= MAX_DIRTY_FILES {
            return;
        }
        let (added, removed) = numstat
            .get(&path)
            .copied()
            .map_or((None, None), |(a, r)| (Some(a), Some(r)));
        summary.files.push(DirtyFile { path, status, staged, added, removed });
    };

    let char_to_kind = |c: char| match c {
        'A' => DirtyKind::Added,
        'D' => DirtyKind::Deleted,
        'R' | 'C' => DirtyKind::Renamed,
        _ => DirtyKind::Modified,
    };

    for line in status_out.lines() {
        if let Some(rest) = line.strip_prefix("1 ") {
            let mut cols = rest.splitn(8, ' ');
            let (Some(xy), _, _, _, _, _, _, Some(path)) = (
                cols.next(),
                cols.next(),
                cols.next(),
                cols.next(),
                cols.next(),
                cols.next(),
                cols.next(),
                cols.next(),
            ) else {
                continue;
            };
            let mut chars = xy.chars();
            let x = chars.next().unwrap_or('.');
            let y = chars.next().unwrap_or('.');
            let is_staged = x != '.';
            let is_wt = y != '.';
            if is_staged {
                summary.staged += 1;
            }
            if is_wt {
                summary.modified += 1;
            }
            let kind = if is_wt { char_to_kind(y) } else { char_to_kind(x) };
            push_file(&mut summary, path.to_owned(), kind, is_staged);
        } else if let Some(rest) = line.strip_prefix("2 ") {
            let mut cols = rest.splitn(9, ' ');
            let (Some(xy), _, _, _, _, _, _, _, Some(paths)) = (
                cols.next(),
                cols.next(),
                cols.next(),
                cols.next(),
                cols.next(),
                cols.next(),
                cols.next(),
                cols.next(),
                cols.next(),
            ) else {
                continue;
            };
            let path = paths.split('\t').next().unwrap_or(paths).to_owned();
            let mut chars = xy.chars();
            let x = chars.next().unwrap_or('.');
            let y = chars.next().unwrap_or('.');
            let is_staged = x != '.';
            let is_wt = y != '.';
            if is_staged {
                summary.staged += 1;
            }
            if is_wt {
                summary.modified += 1;
            }
            push_file(&mut summary, path, DirtyKind::Renamed, is_staged);
        } else if let Some(rest) = line.strip_prefix("u ") {
            let mut cols = rest.splitn(10, ' ');
            if let Some(path) = cols.nth(9) {
                summary.conflicted += 1;
                push_file(&mut summary, path.to_owned(), DirtyKind::Conflicted, false);
            }
        } else if let Some(path) = line.strip_prefix("? ") {
            summary.untracked += 1;
            push_file(&mut summary, path.to_owned(), DirtyKind::Untracked, false);
        }
    }

    summary
}

fn parse_upstream_track(track: &str) -> (u32, u32) {
    let mut ahead = 0u32;
    let mut behind = 0u32;
    for part in track.split(',').map(str::trim) {
        if let Some(n) = part.strip_prefix("ahead ") {
            ahead = n.trim().parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            behind = n.trim().parse().unwrap_or(0);
        }
    }
    (ahead, behind)
}

fn parse_ahead_behind(output: &str) -> (u32, u32) {
    let mut parts = output.split_whitespace();
    let behind = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let ahead = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (ahead, behind)
}

struct RawBranch {
    name: String,
    full_oid: String,
    short_oid: String,
    committer_unix: i64,
    upstream: Option<String>,
    upstream_ahead: u32,
    upstream_behind: u32,
    subject: String,
}

fn parse_branches(output: &str) -> Vec<RawBranch> {
    let mut out = Vec::new();
    for line in output.lines() {
        let cols: Vec<&str> = line.split('\x1f').collect();
        if cols.len() < 7 {
            continue;
        }
        let name = cols[0].trim();
        if name.is_empty() {
            continue;
        }
        let upstream = {
            let u = cols[4].trim();
            (!u.is_empty()).then(|| u.to_owned())
        };
        let (upstream_ahead, upstream_behind) = parse_upstream_track(cols[5]);
        out.push(RawBranch {
            name: name.to_owned(),
            full_oid: cols[1].trim().to_owned(),
            short_oid: cols[2].trim().to_owned(),
            committer_unix: cols[3].trim().parse().unwrap_or(0),
            upstream,
            upstream_ahead,
            upstream_behind,
            subject: cols[6..].join(" ").trim().to_owned(),
        });
    }
    out
}

fn break_cycles(parents: &mut HashMap<String, Option<String>>, trunk: &str) {
    let names: Vec<String> = parents.keys().cloned().collect();
    for name in names {
        if name == trunk {
            parents.insert(name, None);
            continue;
        }
        let mut seen = HashSet::new();
        seen.insert(name.clone());
        let mut cur = parents.get(&name).and_then(|p| p.clone());
        let mut cyclic = false;
        while let Some(next) = cur {
            if !seen.insert(next.clone()) {
                cyclic = true;
                break;
            }
            if next == trunk {
                break;
            }
            cur = parents.get(&next).and_then(|p| p.clone());
        }
        if cyclic {
            parents.insert(name, Some(trunk.to_owned()));
        }
    }
}

fn branch_depth(name: &str, trunk: &str, parents: &HashMap<String, Option<String>>) -> u8 {
    if name == trunk {
        return 0;
    }
    let mut depth = 0u8;
    let mut cur = Some(name.to_owned());
    let mut seen = HashSet::new();
    while let Some(b) = cur {
        if b == trunk || !seen.insert(b.clone()) {
            break;
        }
        depth = depth.saturating_add(1).min(MAX_STACK_DEPTH);
        cur = parents.get(&b).and_then(|p| p.clone());
    }
    depth.max(1)
}

fn order_branches_for_graph(
    mut branches: Vec<BranchInfo>,
    trunk: &str,
    primary_branch: Option<&str>,
) -> Vec<BranchInfo> {
    if branches.is_empty() {
        return branches;
    }
    let by_name: HashMap<String, BranchInfo> = branches.drain(..).map(|b| (b.name.clone(), b)).collect();
    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    let mut roots: Vec<String> = Vec::new();
    for b in by_name.values() {
        if b.name == trunk {
            continue;
        }
        if let Some(parent) = b.parent_branch.as_deref()
            && by_name.contains_key(parent)
            && parent != b.name
        {
            children.entry(parent.to_owned()).or_default().push(b.name.clone());
        } else {
            roots.push(b.name.clone());
        }
    }

    let sort_key = |name: &str| {
        let b = &by_name[name];
        let is_primary = primary_branch == Some(name);
        let has_wt = b.worktree_path.is_some();
        (!is_primary, !has_wt, std::cmp::Reverse(b.committer_unix), b.name.clone())
    };
    for list in children.values_mut() {
        list.sort_by_key(|n| sort_key(n));
    }
    roots.sort_by_key(|n| sort_key(n));

    let mut ordered_names = Vec::with_capacity(by_name.len());
    let mut visited = HashSet::new();

    fn visit(
        name: &str,
        children: &HashMap<String, Vec<String>>,
        visited: &mut HashSet<String>,
        out: &mut Vec<String>,
    ) {
        if !visited.insert(name.to_owned()) {
            return;
        }
        if let Some(kids) = children.get(name) {
            for kid in kids {
                visit(kid, children, visited, out);
            }
        }
        out.push(name.to_owned());
    }

    for r in &roots {
        visit(r, &children, &mut visited, &mut ordered_names);
    }
    if by_name.contains_key(trunk) {
        visit(trunk, &children, &mut visited, &mut ordered_names);
    }
    // Ensure no branch is dropped even if an unusual topology existed.
    let mut leftovers: Vec<String> = by_name.keys().filter(|k| !visited.contains(*k)).cloned().collect();
    leftovers.sort_by_key(|n| sort_key(n));
    for name in leftovers {
        ordered_names.push(name);
    }

    let mut by_name = by_name;
    ordered_names.into_iter().filter_map(|n| by_name.remove(&n)).collect()
}

/// Inspect a local git repository, all of its linked worktrees, branch stack
/// topology, ahead/behind counts, and working-tree dirty summaries.
///
/// `pr_bases` optionally maps `head_branch -> base_branch` (from cached PR
/// metadata) to anchor stacked branches accurately even after rebases.
pub fn inspect_repo(root: &Path, pr_bases: &HashMap<String, String>) -> Option<RepoSnapshot> {
    let gitdir = resolve_git_dir(root)?;
    let common_dir = resolve_git_common_dir(&gitdir);
    let fingerprint = git_fingerprint(root).unwrap_or(0);
    let repo_slug = inspect_git_repo_slug(root);

    let wt_out = git_cmd(root, &["worktree", "list", "--porcelain"]).unwrap_or_default();
    let raw_wts = parse_worktrees(&wt_out);

    let mut worktrees = Vec::with_capacity(raw_wts.len().min(MAX_WORKTREES));
    let mut wt_by_branch: HashMap<String, String> = HashMap::new();
    let mut primary_branch: Option<String> = None;

    for (idx, rwt) in raw_wts.into_iter().take(MAX_WORKTREES).enumerate() {
        let is_primary = idx == 0;
        let path_buf = PathBuf::from(&rwt.path);
        let label = if is_primary {
            "main".to_owned()
        } else {
            path_buf
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&rwt.path)
                .to_owned()
        };
        if is_primary {
            primary_branch.clone_from(&rwt.branch);
        }
        if let Some(br) = &rwt.branch {
            wt_by_branch.entry(br.clone()).or_insert_with(|| rwt.path.clone());
        }
        let (operation, dirty) = if !rwt.bare && path_buf.is_dir() {
            let op = resolve_git_dir(&path_buf).and_then(|d| detect_operation(&d));
            (op, inspect_dirty(&path_buf))
        } else {
            (None, DirtySummary::default())
        };
        worktrees.push(WorktreeInfo {
            path: rwt.path,
            label,
            is_primary,
            branch: rwt.branch,
            head_oid: rwt.head_oid,
            locked: rwt.locked,
            prunable: rwt.prunable,
            operation,
            dirty,
        });
    }

    let ref_out = git_cmd(
        root,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:short)%1f%(objectname)%1f%(objectname:short)%1f%(committerdate:unix)%1f%(upstream:short)%1f%(upstream:track,nobracket)%1f%(contents:subject)",
            "refs/heads",
        ],
    )
    .unwrap_or_default();
    let raw_branches = parse_branches(&ref_out);
    let local_names: HashSet<String> = raw_branches.iter().map(|b| b.name.clone()).collect();
    let oids: HashMap<String, String> = raw_branches.iter().map(|b| (b.name.clone(), b.full_oid.clone())).collect();

    let default_branch = git_cmd(root, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .map(|s| s.trim().strip_prefix("origin/").unwrap_or(s.trim()).to_owned())
        .filter(|s| !s.is_empty() && local_names.contains(s))
        .or_else(|| local_names.contains("main").then(|| "main".to_owned()))
        .or_else(|| local_names.contains("master").then(|| "master".to_owned()))
        .or_else(|| primary_branch.clone().filter(|s| local_names.contains(s)))
        .or_else(|| raw_branches.first().map(|b| b.name.clone()))
        .unwrap_or_else(|| "main".to_owned());

    // Index branch tips by full commit SHA for fast local parent inference.
    let mut tip_map: HashMap<String, Vec<String>> = HashMap::new();
    for b in &raw_branches {
        tip_map.entry(b.full_oid.clone()).or_default().push(b.name.clone());
    }
    let pick_tip_candidate = |self_name: &str, candidates: &[String]| -> Option<String> {
        let mut eligible: Vec<&String> = candidates.iter().filter(|c| c.as_str() != self_name).collect();
        if eligible.is_empty() {
            return None;
        }
        eligible.sort_by_key(|c| (c.as_str() != default_branch, !wt_by_branch.contains_key(*c), c.as_str()));
        Some(eligible[0].clone())
    };

    // Prioritize checked-out branches when scanning rev-list for stack parents.
    let mut scan_order: Vec<&RawBranch> = raw_branches.iter().collect();
    scan_order.sort_by_key(|b| (b.name != default_branch, !wt_by_branch.contains_key(&b.name), std::cmp::Reverse(b.committer_unix)));
    let scan_set: HashSet<&str> = scan_order
        .iter()
        .take(MAX_STACK_SCAN_BRANCHES)
        .map(|b| b.name.as_str())
        .collect();

    let mut parents: HashMap<String, Option<String>> = HashMap::new();
    for b in &raw_branches {
        if b.name == default_branch {
            parents.insert(b.name.clone(), None);
            continue;
        }
        if let Some(base) = pr_bases.get(&b.name)
            && base != &b.name
            && (local_names.contains(base) || base == &default_branch)
        {
            parents.insert(b.name.clone(), Some(base.clone()));
            continue;
        }
        if !scan_set.contains(b.name.as_str()) {
            parents.insert(b.name.clone(), Some(default_branch.clone()));
            continue;
        }
        let mut inferred: Option<String> = None;
        if let Some(rev_out) = git_fixed(root, &["rev-list", "--first-parent", "--max-count=60", &b.full_oid]) {
            let oids: Vec<&str> = rev_out.lines().map(str::trim).filter(|s| !s.is_empty()).collect();
            // Prefer exact-same-commit trunk or checked-out parent at index 0 only if trunk matches; otherwise walk ancestors.
            if let Some(first) = oids.first()
                && let Some(cands) = tip_map.get(*first)
                && cands.iter().any(|c| c == &default_branch)
            {
                inferred = Some(default_branch.clone());
            }
            if inferred.is_none() {
                for oid in oids.iter().skip(1) {
                    if let Some(cands) = tip_map.get(*oid)
                        && let Some(parent) = pick_tip_candidate(&b.name, cands)
                    {
                        inferred = Some(parent);
                        break;
                    }
                }
            }
        }
        parents.insert(b.name.clone(), Some(inferred.unwrap_or_else(|| default_branch.clone())));
    }
    break_cycles(&mut parents, &default_branch);

    let mut branches = Vec::with_capacity(raw_branches.len());
    let mut commit_logs_fetched = 0usize;
    for b in raw_branches {
        let is_trunk = b.name == default_branch;
        let parent_branch = if is_trunk { None } else { parents.get(&b.name).and_then(|p| p.clone()) };
        let depth = branch_depth(&b.name, &default_branch, &parents);
        let worktree_path = wt_by_branch.get(&b.name).cloned();

        let (ahead, behind) = if is_trunk {
            (b.upstream_ahead, b.upstream_behind)
        } else if let Some(parent) = parent_branch.as_deref()
            && let Some(parent) = oids.get(parent)
        {
            let range = format!("{parent}...{}", b.full_oid);
            git_fixed(root, &["rev-list", "--left-right", "--count", &range])
                .map(|o| parse_ahead_behind(&o))
                .unwrap_or((0, 0))
        } else {
            (0, 0)
        };

        let mut recent_commits = Vec::new();
        if is_trunk {
            if let Some(log_out) = git_fixed(
                root,
                &["log", &format!("-n{MAX_TRUNK_COMMITS}"), "--format=%h%x1f%ct%x1f%s", &b.full_oid],
            ) {
                for line in log_out.lines() {
                    let cols: Vec<&str> = line.split('\x1f').collect();
                    if cols.len() >= 3 {
                        recent_commits.push(CommitSummary {
                            sha: cols[0].trim().to_owned(),
                            committer_unix: cols[1].trim().parse().unwrap_or(0),
                            subject: cols[2..].join(" ").trim().to_owned(),
                        });
                    }
                }
            }
        } else if commit_logs_fetched < MAX_COMMIT_LOG_BRANCHES
            && (worktree_path.is_some() || ahead > 0)
            && let Some(parent) = parent_branch.as_deref()
            && let Some(parent) = oids.get(parent)
        {
            let range = format!("{parent}..{}", b.full_oid);
            if let Some(log_out) = git_fixed(
                root,
                &["log", &format!("-n{MAX_RECENT_COMMITS}"), "--format=%h%x1f%ct%x1f%s", &range],
            ) {
                for line in log_out.lines() {
                    let cols: Vec<&str> = line.split('\x1f').collect();
                    if cols.len() >= 3 {
                        recent_commits.push(CommitSummary {
                            sha: cols[0].trim().to_owned(),
                            committer_unix: cols[1].trim().parse().unwrap_or(0),
                            subject: cols[2..].join(" ").trim().to_owned(),
                        });
                    }
                }
            }
            commit_logs_fetched += 1;
        }

        branches.push(BranchInfo {
            name: b.name,
            oid: b.short_oid,
            parent_branch,
            depth,
            ahead,
            behind,
            upstream: b.upstream,
            upstream_ahead: b.upstream_ahead,
            upstream_behind: b.upstream_behind,
            committer_unix: b.committer_unix,
            subject: b.subject,
            worktree_path,
            recent_commits,
            is_trunk,
        });
    }

    let branches = order_branches_for_graph(branches, &default_branch, primary_branch.as_deref());
    let fetched_at_secs = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());

    Some(RepoSnapshot {
        root: root.display().to_string(),
        common_dir: common_dir.display().to_string(),
        repo_slug,
        default_branch,
        fingerprint,
        worktrees,
        branches,
        fetched_at_secs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("git command should run");
        assert!(status.success(), "git {args:?} failed in {}", dir.display());
    }

    #[test]
    fn inspects_stacked_branches_worktrees_dirty_and_fingerprint() {
        let base = std::env::temp_dir().join(format!("tasuke-git-state-{}", crate::ids::random_hex(4)));
        let repo = base.join("repo");
        let wt_path = base.join("wt-iso");
        std::fs::create_dir_all(&repo).unwrap();

        run_git(&repo, &["init", "-b", "main"]);
        run_git(&repo, &["config", "user.email", "test@example.com"]);
        run_git(&repo, &["config", "user.name", "Test"]);
        run_git(&repo, &["remote", "add", "origin", "git@github.com:bitemyapp/sekka.git"]);

        std::fs::write(repo.join("README.md"), "line1\nline2\n").unwrap();
        run_git(&repo, &["add", "."]);
        run_git(&repo, &["commit", "-m", "initial"]);

        // Create stacked branches: main -> feat/a -> feat/b
        run_git(&repo, &["checkout", "-b", "feat/a"]);
        std::fs::write(repo.join("a.txt"), "alpha\n").unwrap();
        run_git(&repo, &["add", "a.txt"]);
        run_git(&repo, &["commit", "-m", "feat a"]);

        run_git(&repo, &["checkout", "-b", "feat/b"]);
        std::fs::write(repo.join("b.txt"), "beta\n").unwrap();
        run_git(&repo, &["add", "b.txt"]);
        run_git(&repo, &["commit", "-m", "feat b"]);

        // Create sibling branch in linked worktree off main
        run_git(&repo, &["worktree", "add", "-b", "fix/iso", wt_path.to_str().unwrap(), "main"]);
        std::fs::write(wt_path.join("iso.txt"), "fix\n").unwrap();
        run_git(&wt_path, &["add", "iso.txt"]);
        run_git(&wt_path, &["commit", "-m", "iso fix"]);

        let fp_clean = git_fingerprint(&repo).expect("fingerprint");

        // Dirty primary worktree with one modified tracked file and one untracked file
        std::fs::write(repo.join("README.md"), "line1\nline2 changed\nline3\n").unwrap();
        std::fs::write(repo.join("new.rs"), "fn main() {}\n").unwrap();

        let fp_dirty = git_fingerprint(&repo).expect("fingerprint after edit");
        // Untracked file doesn't touch index, so at least snapshot still inspects dirty files.
        let snap = inspect_repo(&repo, &HashMap::new()).expect("repo snapshot");
        assert_eq!(snap.repo_slug.as_deref(), Some("bitemyapp/sekka"));
        assert_eq!(snap.default_branch, "main");
        assert_eq!(snap.worktrees.len(), 2);

        let primary_wt = snap.worktrees.iter().find(|w| w.is_primary).expect("primary wt");
        assert_eq!(primary_wt.label, "main");
        assert_eq!(primary_wt.branch.as_deref(), Some("feat/b"));
        assert_eq!(primary_wt.dirty.modified, 1);
        assert_eq!(primary_wt.dirty.untracked, 1);
        assert_eq!(primary_wt.dirty.added_lines, 2);
        assert_eq!(primary_wt.dirty.removed_lines, 1);
        assert!(primary_wt.dirty.files.iter().any(|f| f.path == "README.md" && f.status == DirtyKind::Modified));
        assert!(primary_wt.dirty.files.iter().any(|f| f.path == "new.rs" && f.status == DirtyKind::Untracked));

        let iso_wt = snap.worktrees.iter().find(|w| !w.is_primary).expect("linked wt");
        assert_eq!(iso_wt.label, "wt-iso");
        assert_eq!(iso_wt.branch.as_deref(), Some("fix/iso"));
        assert!(iso_wt.dirty.is_clean());

        let br_a = snap.branches.iter().find(|b| b.name == "feat/a").expect("feat/a");
        let br_b = snap.branches.iter().find(|b| b.name == "feat/b").expect("feat/b");
        let br_iso = snap.branches.iter().find(|b| b.name == "fix/iso").expect("fix/iso");
        let br_main = snap.branches.iter().find(|b| b.name == "main").expect("main");

        assert_eq!(br_a.parent_branch.as_deref(), Some("main"));
        assert_eq!(br_a.depth, 1);
        assert_eq!(br_a.ahead, 1);

        assert_eq!(br_b.parent_branch.as_deref(), Some("feat/a"));
        assert_eq!(br_b.depth, 2);
        assert_eq!(br_b.ahead, 1);
        assert_eq!(br_b.recent_commits.len(), 1);
        assert_eq!(br_b.recent_commits[0].subject, "feat b");

        assert_eq!(br_iso.parent_branch.as_deref(), Some("main"));
        assert_eq!(br_iso.depth, 1);
        assert!(br_iso.worktree_path.is_some());

        assert!(br_main.is_trunk);
        assert_eq!(br_main.depth, 0);

        // feat/b should precede feat/a, and main should be last.
        let pos = |n: &str| snap.branches.iter().position(|b| b.name == n).unwrap();
        assert!(pos("feat/b") < pos("feat/a"), "child precedes parent: {:?}", snap.branches);
        assert_eq!(pos("main"), snap.branches.len() - 1, "trunk is last: {:?}", snap.branches);

        // Staging changes the index and therefore must change the fingerprint.
        run_git(&repo, &["add", "README.md"]);
        let fp_staged = git_fingerprint(&repo).expect("fingerprint after stage");
        assert_ne!(fp_clean, fp_staged);
        let _ = fp_dirty;

        let _ = std::fs::remove_dir_all(&base);
    }

    /// The rail looks again every few seconds: what can't have changed isn't
    /// asked of git again, and a clean worktree is one command.
    #[test]
    fn looking_again_asks_git_only_what_can_have_changed() {
        let base = std::env::temp_dir().join(format!("tasuke-git-again-{}", crate::ids::random_hex(4)));
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "-b", "main"]);
        run_git(&repo, &["config", "user.email", "test@example.com"]);
        run_git(&repo, &["config", "user.name", "Test"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        run_git(&repo, &["add", "."]);
        run_git(&repo, &["commit", "-m", "first"]);
        for i in 0..4 {
            let (wt, branch) = (base.join(format!("wt{i}")), format!("feat/{i}"));
            run_git(&repo, &["worktree", "add", "-b", &branch, wt.to_str().unwrap(), "main"]);
            std::fs::write(wt.join("b.txt"), format!("{i}\n")).unwrap();
            run_git(&wt, &["add", "."]);
            run_git(&wt, &["commit", "-m", &format!("work {i}")]);
        }
        let look = || {
            GIT_RUNS.with_borrow_mut(Vec::clear);
            let snap = inspect_repo(&repo, &HashMap::new()).expect("a snapshot");
            (snap, GIT_RUNS.with_borrow(Vec::clone))
        };
        let (first, _) = look();
        let (again, runs) = look();
        assert_eq!(first.branches, again.branches);
        assert_eq!(first.worktrees, again.worktrees);
        let count = |cmd: &str| runs.iter().filter(|r| r.starts_with(cmd)).count();
        assert_eq!(count("status"), 5, "each worktree is looked at: {runs:?}");
        assert_eq!(count("diff"), 0, "clean worktrees have no lines to count: {runs:?}");
        assert_eq!(count("rev-list") + count("log"), 0, "no branch moved: {runs:?}");

        // An edit that isn't staged and a new commit are both still seen.
        std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
        let wt = base.join("wt0");
        std::fs::write(wt.join("c.txt"), "c\n").unwrap();
        run_git(&wt, &["add", "."]);
        run_git(&wt, &["commit", "-m", "more work"]);
        let (moved, runs) = look();
        assert_eq!((moved.worktrees[0].dirty.modified, moved.worktrees[0].dirty.added_lines), (1, 1));
        let b = moved.branches.iter().find(|b| b.name == "feat/0").unwrap();
        assert_eq!((b.ahead, b.behind, b.recent_commits[0].subject.as_str()), (2, 0, "more work"));
        assert_eq!(runs.iter().filter(|r| r.starts_with("diff")).count(), 1, "{runs:?}");

        // Staged lines are counted too.
        run_git(&repo, &["add", "a.txt"]);
        let (staged, _) = look();
        assert_eq!((staged.worktrees[0].dirty.staged, staged.worktrees[0].dirty.added_lines), (1, 1));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn handles_non_git_and_empty_repo_gracefully() {
        let base = std::env::temp_dir().join(format!("tasuke-git-empty-{}", crate::ids::random_hex(4)));
        let plain = base.join("plain");
        let empty = base.join("empty");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::create_dir_all(&empty).unwrap();

        assert_eq!(git_fingerprint(&plain), None);
        assert!(inspect_repo(&plain, &HashMap::new()).is_none());

        run_git(&empty, &["init", "-b", "main"]);
        let snap = inspect_repo(&empty, &HashMap::new()).expect("empty repo snapshot");
        assert_eq!(snap.default_branch, "main");
        assert!(snap.branches.is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }
}

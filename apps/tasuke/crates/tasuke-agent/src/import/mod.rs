//! Unified read-only importer for external coding-agent apps and CLIs:
//! - T3 Code (`~/.t3/userdata/statev2.sqlite`)
//! - Claude Code (`~/.claude/projects/**/*.jsonl`)
//! - Codex (`~/.codex/state_*.sqlite` + `session_index.jsonl` + `sessions/**/*.jsonl`)
//! - Antigravity / AGY (`~/.gemini/antigravity/` and `~/.gemini/antigravity-cli/`)
//!
//! All sources are opened strictly read-only so importing is safe while the
//! source app is running. Sessions are written as canonical Tasuke transcripts
//! (`Record::User`, `Record::Message`, `Record::Event`) tagged with
//! `Record::ImportedFrom { source, external_id }` so re-runs are idempotent and
//! any imported conversation can be continued with any provider in Tasuke.

pub mod antigravity;
pub mod claude_code;
pub mod codex;
pub mod t3code;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tasuke_models::CloudProvider;

use crate::chat::Message;
use crate::event::{Event, FinishReason, Usage};
use crate::ids::{Timestamp, TurnNumber};
use crate::memory::Memory;
use crate::options::{DataDir, home_dir};
use crate::projects::{
    Project, expand_project_path, inspect_git_repo_slug, normalize_project_id, parse_git_remote_slug,
    resolve_git_common_dir, resolve_git_dir,
};
use crate::session::{Record, Session};

/// External application or CLI that Tasuke can import sessions from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ImportSource {
    #[default]
    T3Code,
    ClaudeCode,
    Codex,
    Antigravity,
}

impl ImportSource {
    pub const ALL: [ImportSource; 4] = [
        ImportSource::T3Code,
        ImportSource::ClaudeCode,
        ImportSource::Codex,
        ImportSource::Antigravity,
    ];

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "t3code" | "t3-code" | "t3" => Some(Self::T3Code),
            "claude" | "claude-code" | "claudecode" => Some(Self::ClaudeCode),
            "codex" | "openai-codex" => Some(Self::Codex),
            "antigravity" | "agy" | "gemini-antigravity" => Some(Self::Antigravity),
            _ => None,
        }
    }

    /// Canonical `source` value persisted in `Record::ImportedFrom`.
    pub fn source_id(self) -> &'static str {
        match self {
            Self::T3Code => "t3code",
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
        }
    }

    /// Short CLI subcommand token (`tasuke import <cli_name>`).
    pub fn cli_name(self) -> &'static str {
        match self {
            Self::T3Code => "t3code",
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
        }
    }

    /// Human-readable label shown in UI and reports.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::T3Code => "T3 Code",
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
        }
    }

    /// Whether this source can contain sessions launched via T3 Code that may
    /// overlap with `ImportSource::T3Code`.
    pub fn may_overlap_t3code(self) -> bool {
        matches!(self, Self::ClaudeCode | Self::Codex | Self::Antigravity)
    }
}

/// Which conversations to bring over alongside selected projects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadScope {
    /// Import only projects; leave conversation history out.
    None,
    /// Import active (unsettled, unarchived) conversations only.
    #[default]
    ActiveOnly,
    /// Import all non-deleted conversations; settled or archived ones are marked Completed.
    All,
}

impl ThreadScope {
    pub fn parse(raw: &str) -> Option<ThreadScope> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "none" | "projects_only" | "off" => Some(ThreadScope::None),
            "active" | "active_only" => Some(ThreadScope::ActiveOnly),
            "all" => Some(ThreadScope::All),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ThreadScope::None => "Projects only",
            ThreadScope::ActiveOnly => "Active threads",
            ThreadScope::All => "All threads",
        }
    }
}

/// Scope filters controlling what [`import`] brings over.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportOptions {
    /// Selected external project IDs, normalized slugs, or display names.
    /// Empty means every non-scratch project discovered in the source.
    #[serde(default)]
    pub project_ids: Vec<String>,
    /// Also import unassigned / scratch conversations (attached to no project in Tasuke).
    #[serde(default)]
    pub include_scratch_threads: bool,
    /// Which conversations to import for the selected projects.
    #[serde(default)]
    pub threads: ThreadScope,
    /// For Claude Code / Codex / Antigravity, also include sessions that appear
    /// to have been started by T3 Code (skipped by default to avoid duplicates
    /// with `ImportSource::T3Code`).
    #[serde(default)]
    pub include_t3code_sessions: bool,
    /// Compute counts without modifying `memory.db` or writing session files.
    #[serde(default)]
    pub dry_run: bool,
}

/// Summary of one project (existing or discovered from session working dirs).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportProjectPreview {
    pub external_id: String,
    pub slug: String,
    pub name: String,
    pub paths: Vec<PathBuf>,
    pub is_scratch: bool,
    pub active_threads: usize,
    pub settled_threads: usize,
    pub already_imported_threads: usize,
    pub already_in_tasuke: bool,
}

/// Snapshot of what can be imported from a source before the user confirms.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPreview {
    pub source: ImportSource,
    pub source_path: PathBuf,
    pub projects: Vec<ImportProjectPreview>,
    pub scratch_active_threads: usize,
    pub scratch_settled_threads: usize,
    pub scratch_already_imported: usize,
    #[serde(default)]
    pub skipped_t3code_overlap: usize,
    #[serde(default)]
    pub skipped_native_tasuke: usize,
}

/// Result counts returned by [`import`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    #[serde(default)]
    pub source: ImportSource,
    pub dry_run: bool,
    pub projects_created: usize,
    pub projects_existing: usize,
    pub projects_updated: usize,
    pub sessions_imported: usize,
    pub sessions_skipped_existing: usize,
    pub sessions_skipped_empty: usize,
    pub imported_project_slugs: Vec<String>,
}

/// Default path inspected for `source`.
pub fn default_source_path(source: ImportSource) -> PathBuf {
    match source {
        ImportSource::T3Code => t3code::default_db_path(),
        ImportSource::ClaudeCode => claude_code::default_projects_dir(),
        ImportSource::Codex => codex::default_codex_dir(),
        ImportSource::Antigravity => antigravity::default_antigravity_dir(),
    }
}

/// Whether `source` has detectable local data on this machine.
pub fn is_source_available(source: ImportSource) -> bool {
    match source {
        ImportSource::T3Code => t3code::is_available(),
        ImportSource::ClaudeCode => claude_code::is_available(),
        ImportSource::Codex => codex::is_available(),
        ImportSource::Antigravity => antigravity::is_available(),
    }
}

/// All import sources currently detected on this machine, in display order.
pub fn available_sources() -> Vec<ImportSource> {
    ImportSource::ALL.into_iter().filter(|&s| is_source_available(s)).collect()
}

/// Inspect `source` at `source_path` (or its default location when `None`),
/// comparing discovered projects and sessions against Tasuke's data dir.
pub fn inspect_source(
    source: ImportSource,
    source_path: Option<&Path>,
    data_dir: &DataDir,
    include_t3code_sessions: bool,
) -> Result<ImportPreview, String> {
    let owned_default;
    let path = match source_path {
        Some(p) => p,
        None => {
            owned_default = default_source_path(source);
            owned_default.as_path()
        }
    };
    match source {
        ImportSource::T3Code => t3code::inspect_unified(path, data_dir),
        ImportSource::ClaudeCode => claude_code::inspect(path, data_dir, include_t3code_sessions),
        ImportSource::Codex => codex::inspect(path, data_dir, include_t3code_sessions),
        ImportSource::Antigravity => antigravity::inspect(path, data_dir, include_t3code_sessions),
    }
}

/// Import selected projects and conversations from `source` into Tasuke.
pub fn import_source(
    source: ImportSource,
    source_path: Option<&Path>,
    data_dir: &DataDir,
    opts: &ImportOptions,
) -> Result<ImportReport, String> {
    let owned_default;
    let path = match source_path {
        Some(p) => p,
        None => {
            owned_default = default_source_path(source);
            owned_default.as_path()
        }
    };
    match source {
        ImportSource::T3Code => t3code::import(path, data_dir, opts),
        ImportSource::ClaudeCode => claude_code::import(path, data_dir, opts),
        ImportSource::Codex => codex::import(path, data_dir, opts),
        ImportSource::Antigravity => antigravity::import(path, data_dir, opts),
    }
}

// ---------------------------------------------------------------------------
// Shared internal building blocks for all source adapters
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct RawMessage {
    pub role: String,
    pub text: String,
    pub is_thinking: bool,
    pub created_at: Timestamp,
}

#[derive(Clone, Debug)]
pub(crate) struct CanonicalThreadMeta {
    pub source_id: &'static str,
    pub fallback_user_label: &'static str,
    pub external_id: String,
    pub title: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub settled: bool,
    pub settled_at: Timestamp,
    pub pinned: bool,
    pub pinned_at: Timestamp,
    pub provider: Option<CloudProvider>,
    pub model: Option<String>,
}

/// A discovered session from a cwd-based source (Claude Code, Codex, AGY).
#[derive(Clone, Debug)]
pub(crate) struct DiscoveredSession {
    pub external_id: String,
    pub title: String,
    pub cwd: Option<PathBuf>,
    pub git_remote_slug: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub settled: bool,
    pub settled_at: Timestamp,
    pub pinned: bool,
    pub pinned_at: Timestamp,
    pub provider: Option<CloudProvider>,
    pub model: Option<String>,
    pub messages: Vec<RawMessage>,
}

/// Outcome of scanning a cwd-based source before project sorting.
#[derive(Clone, Debug, Default)]
pub(crate) struct ScanResult {
    pub sessions: Vec<DiscoveredSession>,
    pub skipped_t3code_overlap: usize,
    pub skipped_native_tasuke: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct ResolvedProjectBucket {
    pub external_id: String,
    pub slug: String,
    pub name: String,
    pub paths: Vec<PathBuf>,
    pub already_in_tasuke: bool,
}

/// Sorts session working directories (`cwd` / `workspace_uris`) into either an
/// existing Tasuke project, a suggested new project, or the unassigned scratch
/// bucket.
pub(crate) struct ProjectResolver {
    home: PathBuf,
    existing: Vec<ExistingProjectIndex>,
}

struct ExistingProjectIndex {
    project: Project,
    normalized_paths: Vec<PathBuf>,
    git_common_dirs: Vec<PathBuf>,
    git_repo_slugs: Vec<String>,
}

impl ProjectResolver {
    pub(crate) fn new(existing_projects: &[Project]) -> Self {
        let home = normalize_path(&home_dir());
        let mut existing = Vec::with_capacity(existing_projects.len());
        for p in existing_projects {
            let mut normalized_paths = Vec::new();
            let mut git_common_dirs = Vec::new();
            let mut git_repo_slugs = Vec::new();
            for raw_path in &p.paths {
                let norm = normalize_path(raw_path);
                if norm.as_os_str().is_empty() {
                    continue;
                }
                if let Some(gitdir) = resolve_git_dir(&norm) {
                    let raw_common = resolve_git_common_dir(&gitdir);
                    let common = normalize_path(&std::fs::canonicalize(&raw_common).unwrap_or(raw_common));
                    if !git_common_dirs.contains(&common) {
                        git_common_dirs.push(common);
                    }
                }
                if let Some(slug) = inspect_git_repo_slug(&norm) {
                    let lower = slug.to_ascii_lowercase();
                    if !git_repo_slugs.contains(&lower) {
                        git_repo_slugs.push(lower);
                    }
                }
                if !normalized_paths.contains(&norm) {
                    normalized_paths.push(norm);
                }
            }
            existing.push(ExistingProjectIndex {
                project: p.clone(),
                normalized_paths,
                git_common_dirs,
                git_repo_slugs,
            });
        }
        Self { home, existing }
    }

    /// Resolve a session's `cwd` (and optional git remote URL or `owner/repo`
    /// slug) into a project bucket, or `None` for the scratch/unassigned bucket.
    pub(crate) fn resolve(
        &self,
        cwd: Option<&Path>,
        git_remote: Option<&str>,
    ) -> Option<ResolvedProjectBucket> {
        let remote_slug = git_remote
            .and_then(|r| parse_git_remote_slug(r).or_else(|| {
                let t = r.trim();
                (t.contains('/') && !t.contains(' ')).then(|| t.to_owned())
            }))
            .map(|s| s.to_ascii_lowercase());

        let Some(raw_cwd) = cwd.filter(|p| !p.as_os_str().is_empty()) else {
            return remote_slug.as_deref().and_then(|s| self.match_existing_by_remote(s));
        };
        let expanded = expand_project_path(&raw_cwd.to_string_lossy());
        let norm = normalize_path(&expanded);
        if norm.as_os_str().is_empty() || is_scratch_cwd(&norm, &self.home) {
            return None;
        }

        // 1. Longest-prefix exact or ancestor match against existing Tasuke projects.
        if let Some(matched) = self.match_existing_by_path(&norm) {
            return Some(matched);
        }

        // 2. Worktree directory name hint (e.g. `~/.t3/worktrees/<slug>/...` or
        //    `~/.codex/worktrees/<slug>/...`) matching an existing Tasuke project.
        if let Some(wt_slug) = worktree_project_slug_hint(&norm)
            && let Some(idx) = self.existing.iter().find(|e| e.project.id == wt_slug)
        {
            return Some(bucket_from_existing(&idx.project));
        }

        // 3. Git repository / worktree commondir + remote slug resolution.
        let repo_root = find_git_repo_root(&norm, &self.home);
        let common_dir = repo_root
            .as_deref()
            .and_then(resolve_git_dir)
            .map(|gd| {
                let raw_common = resolve_git_common_dir(&gd);
                normalize_path(&std::fs::canonicalize(&raw_common).unwrap_or(raw_common))
            });
        let detected_remote = repo_root
            .as_deref()
            .and_then(inspect_git_repo_slug)
            .map(|s| s.to_ascii_lowercase())
            .or(remote_slug);

        if let Some(ref common) = common_dir
            && let Some(idx) = self.existing.iter().find(|e| e.git_common_dirs.iter().any(|c| c == common))
        {
            return Some(bucket_from_existing(&idx.project));
        }
        if let Some(ref slug) = detected_remote
            && let Some(matched) = self.match_existing_by_remote(slug)
        {
            return Some(matched);
        }

        // 4. Unmatched session: propose a new project for real directories on disk
        //    (collapsing ephemeral worktrees back to their main checkout root).
        let candidate_root = if let Some(ref root) = repo_root {
            if is_ephemeral_worktree_path(root)
                && let Some(main_root) = main_checkout_from_common_dir(common_dir.as_deref())
                && main_root.is_dir()
            {
                main_root
            } else {
                root.clone()
            }
        } else if norm.is_dir() && !is_ephemeral_worktree_path(&norm) {
            norm
        } else {
            return None;
        };

        if is_scratch_cwd(&candidate_root, &self.home) {
            return None;
        }
        let name = candidate_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.trim().is_empty())?;
        let slug = normalize_project_id(&name);
        if slug.is_empty() {
            return None;
        }
        // Check if slug collides with an existing Tasuke project.
        if let Some(idx) = self.existing.iter().find(|e| e.project.id == slug) {
            return Some(bucket_from_existing(&idx.project));
        }
        Some(ResolvedProjectBucket {
            external_id: candidate_root.display().to_string(),
            slug,
            name,
            paths: vec![candidate_root],
            already_in_tasuke: false,
        })
    }

    fn match_existing_by_path(&self, norm: &Path) -> Option<ResolvedProjectBucket> {
        let mut best: Option<(usize, &Project)> = None;
        for idx in &self.existing {
            for proj_path in &idx.normalized_paths {
                if norm == proj_path || norm.starts_with(proj_path) {
                    let depth = proj_path.components().count();
                    if best.is_none_or(|(best_depth, _)| depth > best_depth) {
                        best = Some((depth, &idx.project));
                    }
                }
            }
        }
        best.map(|(_, p)| bucket_from_existing(p))
    }

    fn match_existing_by_remote(&self, remote_lower: &str) -> Option<ResolvedProjectBucket> {
        // Only match by remote when unambiguous (exactly one existing project shares that remote).
        let mut matches = self
            .existing
            .iter()
            .filter(|e| e.git_repo_slugs.iter().any(|s| s == remote_lower));
        let first = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some(bucket_from_existing(&first.project))
    }
}

fn bucket_from_existing(p: &Project) -> ResolvedProjectBucket {
    ResolvedProjectBucket {
        external_id: format!("tasuke:{}", p.id),
        slug: p.id.clone(),
        name: p.name.clone(),
        paths: p.paths.clone(),
        already_in_tasuke: true,
    }
}

pub(crate) fn normalize_path(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return PathBuf::new();
    }
    let stripped = if trimmed.len() > 1 { trimmed.trim_end_matches('/') } else { trimmed };
    PathBuf::from(stripped)
}

fn is_scratch_cwd(path: &Path, home: &Path) -> bool {
    if path == Path::new("/")
        || path == home
        || path == Path::new("/tmp")
        || path == Path::new("/var/tmp")
        || path == Path::new("/private/tmp")
    {
        return true;
    }
    let s = path.to_string_lossy();
    s.starts_with("/tmp/t3code-")
        || s.starts_with("/var/tmp/t3code-")
        || s.ends_with("/.t3/scratch")
        || s.contains("/.t3/scratch/")
        || s.ends_with("\\.t3\\scratch")
        || s.contains("\\.t3\\scratch\\")
}

fn is_ephemeral_worktree_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.contains("/.t3/worktrees/") || s.contains("/.codex/worktrees/") || s.contains("/.claude/worktrees/")
}

fn worktree_project_slug_hint(path: &Path) -> Option<String> {
    let s = path.to_string_lossy();
    for marker in ["/.t3/worktrees/", "/.codex/worktrees/", "/.claude/worktrees/"] {
        if let Some((_, rest)) = s.split_once(marker)
            && let Some(first) = rest.split('/').next()
        {
            let slug = normalize_project_id(first);
            if !slug.is_empty() {
                return Some(slug);
            }
        }
    }
    None
}

fn find_git_repo_root(cwd: &Path, home: &Path) -> Option<PathBuf> {
    let mut cur = if cwd.is_dir() { cwd.to_path_buf() } else { return None };
    loop {
        if cur == Path::new("/") || cur == home {
            return None;
        }
        if cur.join(".git").exists() {
            return Some(cur);
        }
        if !cur.pop() {
            return None;
        }
    }
}

fn main_checkout_from_common_dir(common_dir: Option<&Path>) -> Option<PathBuf> {
    let common = common_dir?;
    let canon = std::fs::canonicalize(common).unwrap_or_else(|_| common.to_path_buf());
    if canon.file_name().and_then(|n| n.to_str()) == Some(".git") {
        return canon.parent().map(normalize_path);
    }
    None
}

/// Shared inspect implementation for cwd-based sources (Claude Code, Codex, AGY).
pub(crate) fn build_preview_from_scan(
    source: ImportSource,
    source_path: PathBuf,
    data_dir: &DataDir,
    scan: ScanResult,
) -> ImportPreview {
    let existing_projects = Memory::load(data_dir).map(|m| m.projects().to_vec()).unwrap_or_default();
    let imported_ids = Session::imported_external_ids(data_dir, source.source_id());
    let resolver = ProjectResolver::new(&existing_projects);

    let mut buckets: HashMap<String, (ResolvedProjectBucket, usize, usize, usize, Timestamp)> = HashMap::new();
    let mut scratch_active = 0usize;
    let mut scratch_settled = 0usize;
    let mut scratch_imported = 0usize;

    for sess in &scan.sessions {
        let already = imported_ids.contains(&sess.external_id);
        match resolver.resolve(sess.cwd.as_deref(), sess.git_remote_slug.as_deref()) {
            Some(bucket) => {
                let entry = buckets
                    .entry(bucket.external_id.clone())
                    .or_insert_with(|| (bucket, 0, 0, 0, Timestamp(0)));
                if already {
                    entry.3 += 1;
                }
                if sess.settled {
                    entry.2 += 1;
                } else {
                    entry.1 += 1;
                }
                if sess.updated_at > entry.4 {
                    entry.4 = sess.updated_at;
                }
            }
            None => {
                if already {
                    scratch_imported += 1;
                }
                if sess.settled {
                    scratch_settled += 1;
                } else {
                    scratch_active += 1;
                }
            }
        }
    }

    let mut ranked: Vec<(bool, Timestamp, ImportProjectPreview)> = buckets
        .into_values()
        .map(|(b, active, settled, already, latest)| {
            let in_tasuke = b.already_in_tasuke;
            (
                in_tasuke,
                latest,
                ImportProjectPreview {
                    external_id: b.external_id,
                    slug: b.slug,
                    name: b.name,
                    paths: b.paths,
                    is_scratch: false,
                    active_threads: active,
                    settled_threads: settled,
                    already_imported_threads: already,
                    already_in_tasuke: in_tasuke,
                },
            )
        })
        .collect();
    // Show matched Tasuke projects first, then most recently active.
    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.name.to_ascii_lowercase().cmp(&b.2.name.to_ascii_lowercase()))
    });

    ImportPreview {
        source,
        source_path,
        projects: ranked.into_iter().map(|(_, _, p)| p).collect(),
        scratch_active_threads: scratch_active,
        scratch_settled_threads: scratch_settled,
        scratch_already_imported: scratch_imported,
        skipped_t3code_overlap: scan.skipped_t3code_overlap,
        skipped_native_tasuke: scan.skipped_native_tasuke,
    }
}

/// Shared import implementation for cwd-based sources (Claude Code, Codex, AGY).
pub(crate) fn run_import_from_scan(
    source: ImportSource,
    fallback_user_label: &'static str,
    data_dir: &DataDir,
    opts: &ImportOptions,
    scan: ScanResult,
) -> Result<ImportReport, String> {
    let mut mem = Memory::load(data_dir).map_err(|e| format!("opening Tasuke memory.db: {e}"))?;
    let mut imported_ids = Session::imported_external_ids(data_dir, source.source_id());
    let resolver = ProjectResolver::new(mem.projects());

    let mut report = ImportReport { source, dry_run: opts.dry_run, ..ImportReport::default() };

    // Resolve every session up front so we know all project buckets cleanly.
    let mut resolved_sessions: Vec<(Option<ResolvedProjectBucket>, DiscoveredSession)> =
        Vec::with_capacity(scan.sessions.len());
    let mut unique_buckets: HashMap<String, ResolvedProjectBucket> = HashMap::new();
    for sess in scan.sessions {
        let bucket = resolver.resolve(sess.cwd.as_deref(), sess.git_remote_slug.as_deref());
        if let Some(ref b) = bucket {
            unique_buckets.entry(b.external_id.clone()).or_insert_with(|| b.clone());
        }
        resolved_sessions.push((bucket, sess));
    }

    // Create / merge selected projects.
    let mut bucket_to_tasuke_slug: HashMap<String, String> = HashMap::new();
    let mut ordered_buckets: Vec<ResolvedProjectBucket> = unique_buckets.into_values().collect();
    ordered_buckets.sort_by(|a, b| a.slug.cmp(&b.slug));

    for bucket in &ordered_buckets {
        if !bucket_selected(bucket, &opts.project_ids) {
            continue;
        }
        if let Some(existing) = find_matching_tasuke_project(mem.projects(), &bucket.slug, &bucket.paths).cloned() {
            let mut merged_paths = existing.paths.clone();
            let mut changed = false;
            for p in &bucket.paths {
                if !merged_paths.contains(p) {
                    merged_paths.push(p.clone());
                    changed = true;
                }
            }
            if changed {
                if !opts.dry_run {
                    mem.upsert_project(&existing.id, &existing.name, &merged_paths, &existing.description)
                        .map_err(|e| format!("updating project {}: {e}", existing.id))?;
                }
                report.projects_updated += 1;
            } else {
                report.projects_existing += 1;
            }
            bucket_to_tasuke_slug.insert(bucket.external_id.clone(), existing.id.clone());
            report.imported_project_slugs.push(existing.id);
        } else {
            if !opts.dry_run {
                let created = mem
                    .upsert_project(&bucket.slug, &bucket.name, &bucket.paths, "")
                    .map_err(|e| format!("creating project {}: {e}", bucket.slug))?;
                bucket_to_tasuke_slug.insert(bucket.external_id.clone(), created.id.clone());
                report.imported_project_slugs.push(created.id);
            } else {
                bucket_to_tasuke_slug.insert(bucket.external_id.clone(), bucket.slug.clone());
                report.imported_project_slugs.push(bucket.slug.clone());
            }
            report.projects_created += 1;
        }
    }

    if opts.threads == ThreadScope::None {
        return Ok(report);
    }

    for (bucket, sess) in resolved_sessions {
        if opts.threads == ThreadScope::ActiveOnly && sess.settled {
            continue;
        }
        let tasuke_project: Option<String> = match bucket {
            Some(b) => {
                let Some(slug) = bucket_to_tasuke_slug.get(&b.external_id) else {
                    continue;
                };
                Some(slug.clone())
            }
            None => {
                if !opts.include_scratch_threads {
                    continue;
                }
                None
            }
        };

        if imported_ids.contains(&sess.external_id) {
            report.sessions_skipped_existing += 1;
            continue;
        }

        let meta = CanonicalThreadMeta {
            source_id: source.source_id(),
            fallback_user_label,
            external_id: sess.external_id.clone(),
            title: sess.title,
            created_at: sess.created_at,
            updated_at: sess.updated_at,
            settled: sess.settled,
            settled_at: sess.settled_at,
            pinned: sess.pinned,
            pinned_at: sess.pinned_at,
            provider: sess.provider,
            model: sess.model,
        };
        let records = build_session_records(&meta, tasuke_project.as_deref(), &sess.messages);
        let has_turns = records.iter().any(|r| matches!(r, Record::User { .. }));
        if !has_turns {
            report.sessions_skipped_empty += 1;
            continue;
        }

        if !opts.dry_run {
            Session::create_imported(data_dir, meta.created_at, meta.updated_at, &records)
                .map_err(|e| format!("writing imported session for {}: {e}", meta.external_id))?;
        }
        imported_ids.insert(meta.external_id);
        report.sessions_imported += 1;
    }

    Ok(report)
}

pub(crate) fn find_matching_tasuke_project<'a>(
    existing: &'a [Project],
    slug: &str,
    paths: &[PathBuf],
) -> Option<&'a Project> {
    if let Some(p) = existing.iter().find(|p| p.id == slug) {
        return Some(p);
    }
    let primary = paths.first()?;
    existing.iter().find(|p| p.paths.iter().any(|ep| ep == primary))
}

fn bucket_selected(bucket: &ResolvedProjectBucket, filters: &[String]) -> bool {
    if filters.is_empty() {
        return true;
    }
    filters.iter().any(|f| {
        let trimmed = f.trim();
        let norm = normalize_project_id(trimmed);
        trimmed == bucket.external_id
            || (!norm.is_empty() && norm == bucket.slug)
            || trimmed.eq_ignore_ascii_case(&bucket.name)
    })
}

pub(crate) fn build_session_records(
    meta: &CanonicalThreadMeta,
    project_slug: Option<&str>,
    msgs: &[RawMessage],
) -> Vec<Record> {
    let mut records = Vec::new();
    records.push(Record::ImportedFrom {
        source: meta.source_id.to_owned(),
        external_id: meta.external_id.clone(),
        at: Timestamp::now(),
    });
    if let Some(slug) = project_slug {
        records.push(Record::Project { project: Some(slug.to_owned()), at: meta.created_at });
    }
    if !meta.title.trim().is_empty() {
        records.push(Record::Title { title: meta.title.trim().to_owned(), auto: false });
    }

    struct TurnAcc {
        user_text: String,
        user_at: Timestamp,
        reasoning: Vec<String>,
        replies: Vec<String>,
    }

    let mut turns: Vec<TurnAcc> = Vec::new();
    for m in msgs {
        if m.role == "user" {
            if let Some(last) = turns.last_mut()
                && last.replies.is_empty()
                && last.reasoning.is_empty()
            {
                if !last.user_text.is_empty() {
                    last.user_text.push_str("\n\n");
                }
                last.user_text.push_str(&m.text);
            } else {
                turns.push(TurnAcc {
                    user_text: m.text.clone(),
                    user_at: m.created_at,
                    reasoning: Vec::new(),
                    replies: Vec::new(),
                });
            }
        } else if m.role == "assistant" {
            if turns.is_empty() {
                turns.push(TurnAcc {
                    user_text: meta.fallback_user_label.into(),
                    user_at: m.created_at,
                    reasoning: Vec::new(),
                    replies: Vec::new(),
                });
            }
            let last = turns.last_mut().unwrap();
            if m.is_thinking {
                last.reasoning.push(m.text.clone());
            } else {
                last.replies.push(m.text.clone());
            }
        }
    }

    for (idx, t) in turns.into_iter().enumerate() {
        let turn = TurnNumber((idx as u32) + 1);
        records.push(Record::User {
            turn,
            text: t.user_text.clone(),
            attachments: Vec::new(),
            at: t.user_at,
        });
        records.push(Record::Message { message: Message::user(t.user_text) });
        records.push(Record::Event {
            turn,
            event: Event::TurnStarted {
                turn,
                provider: meta.provider,
                model: meta.model.clone(),
                host: None,
            },
        });
        for thought in t.reasoning {
            records.push(Record::Event { turn, event: Event::ReasoningDelta { text: thought } });
        }
        let reply = t.replies.join("\n\n");
        if !reply.is_empty() {
            records.push(Record::Event { turn, event: Event::TextDelta { text: reply.clone() } });
            records.push(Record::Message { message: Message::assistant(reply) });
        }
        records.push(Record::Event {
            turn,
            event: Event::TurnFinished {
                reason: FinishReason::Answered,
                usage: Usage::default(),
                decode_tps: None,
                resolved_model: meta.model.clone(),
            },
        });
    }

    if meta.pinned {
        records.push(Record::Pinned { pinned: true, at: meta.pinned_at });
    }
    if meta.settled {
        records.push(Record::Completed { completed: true, at: meta.settled_at });
    }

    records
}

/// Parse an ISO-8601 UTC timestamp like `2026-12-17T21:41:09.123Z` into Unix seconds.
pub(crate) fn parse_iso8601_utc(raw: &str) -> Option<Timestamp> {
    let s = raw.trim();
    if s.len() < 19 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: u32 = s[11..13].parse().ok()?;
    let minute: u32 = s[14..16].parse().ok()?;
    let second: u32 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second.min(59));
    if secs < 0 {
        return None;
    }
    Some(Timestamp(secs as u64))
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Read file mtime as a Tasuke `Timestamp`, falling back to `Timestamp::now()`.
pub(crate) fn file_mtime_timestamp(path: &Path) -> Timestamp {
    std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| Timestamp(d.as_secs()))
        .unwrap_or_else(Timestamp::now)
}

/// Open a SQLite database strictly read-only with a short busy timeout so
/// concurrent writers in the source app are never blocked or mutated.
pub(crate) fn open_sqlite_readonly(db_path: &Path, label: &str) -> Result<rusqlite::Connection, String> {
    if !db_path.is_file() {
        return Err(format!("{label} database not found at {}", db_path.display()));
    }
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = rusqlite::Connection::open_with_flags(db_path, flags)
        .map_err(|e| format!("opening {label} database {}: {e}", db_path.display()))?;
    let _ = conn.busy_timeout(std::time::Duration::from_secs(2));
    let _ = conn.execute_batch("PRAGMA query_only = ON;");
    Ok(conn)
}

pub(crate) fn sqlite_table_exists(conn: &rusqlite::Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
        [name],
        |_| Ok(()),
    )
    .is_ok()
}

pub(crate) fn sqlite_column_exists(conn: &rusqlite::Connection, table: &str, column: &str) -> bool {
    let sql = format!("PRAGMA table_info({table})");
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return false;
    };
    let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) else {
        return false;
    };
    rows.flatten().any(|name| name == column)
}

/// Detect T3 Code prompt wrappers injected when T3 Code drives Claude/Codex/AGY.
pub(crate) fn text_has_t3code_marker(text: &str) -> bool {
    text.contains("<t3_code_instructions>")
        || text.starts_with("[T3 Code:")
        || text.contains("\n[T3 Code:")
}

/// Check whether `dir` contains at least one `.jsonl` file (up to `max_depth`).
pub(crate) fn dir_has_jsonl(dir: &Path, max_depth: usize, skip_tmp_dirs: bool) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for e in entries.filter_map(Result::ok) {
        let p = e.path();
        if p.is_file() && p.extension().and_then(|x| x.to_str()) == Some("jsonl") {
            return true;
        }
        if max_depth > 0 && p.is_dir() {
            if skip_tmp_dirs
                && let Some(name) = p.file_name().and_then(|n| n.to_str())
                && (name.starts_with("-tmp-") || name.starts_with("-var-folders-"))
            {
                continue;
            }
            if dir_has_jsonl(&p, max_depth - 1, false) {
                return true;
            }
        }
    }
    false
}

/// Keep a set of already-seen IDs small when scanning multiple AGY roots.
pub(crate) fn dedup_sessions(sessions: Vec<DiscoveredSession>) -> Vec<DiscoveredSession> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(sessions.len());
    for s in sessions {
        if seen.insert(s.external_id.clone()) {
            out.push(s);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::random_hex;

    #[test]
    fn resolver_sorts_exact_subdir_worktree_and_new_repo() {
        let root = std::env::temp_dir().join(format!("tasuke-resolver-{}", random_hex(6)));
        let sekka = root.join("sekka");
        let sekka_sub = sekka.join("desktop/aizome");
        let worktree = root.join(".t3/worktrees/sekka/feat-x");
        let new_repo = root.join("space_game");
        std::fs::create_dir_all(sekka.join(".git")).unwrap();
        std::fs::create_dir_all(&sekka_sub).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(new_repo.join(".git")).unwrap();

        let existing = vec![Project {
            id: "sekka".into(),
            name: "Sekka".into(),
            paths: vec![sekka.clone()],
            description: String::new(),
            created: Timestamp(1),
            updated: Timestamp(1),
        }];
        let resolver = ProjectResolver::new(&existing);

        // Subdirectory of existing project -> matches existing project.
        let r_sub = resolver.resolve(Some(&sekka_sub), None).expect("subdir match");
        assert_eq!(r_sub.slug, "sekka");
        assert!(r_sub.already_in_tasuke);

        // T3 worktree path -> matches existing project by worktree slug hint.
        let r_wt = resolver.resolve(Some(&worktree), None).expect("worktree match");
        assert_eq!(r_wt.slug, "sekka");
        assert!(r_wt.already_in_tasuke);

        // Separate git repo -> proposed new project.
        let r_new = resolver.resolve(Some(&new_repo), None).expect("new repo");
        assert_eq!(r_new.slug, "space_game");
        assert!(!r_new.already_in_tasuke);
        assert_eq!(r_new.paths, vec![new_repo]);

        // Unmatched ephemeral worktree with relative `../..` commondir collapses to main checkout.
        let main_repo = root.join("alpha");
        let wt_gitdir = main_repo.join(".git/worktrees/feat-wt");
        let wt_dir = root.join(".t3/worktrees/alpha/feat-wt");
        std::fs::create_dir_all(&wt_gitdir).unwrap();
        std::fs::create_dir_all(&wt_dir).unwrap();
        std::fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();
        std::fs::write(wt_dir.join(".git"), format!("gitdir: {}\n", wt_gitdir.display())).unwrap();
        let r_collapsed = resolver.resolve(Some(&wt_dir), None).expect("collapsed worktree");
        assert_eq!(r_collapsed.slug, "alpha");
        assert_eq!(r_collapsed.paths, vec![main_repo]);

        // /tmp, ephemeral t3code temp dirs, scratch subdirs, and home -> scratch (None).
        assert!(resolver.resolve(Some(Path::new("/tmp")), None).is_none());
        assert!(resolver.resolve(Some(Path::new("/tmp/t3code-claude-title-abc")), None).is_none());
        assert!(resolver.resolve(Some(Path::new("/home/alice/.t3/scratch/2026-12-18-foo")), None).is_none());
        assert!(resolver.resolve(Some(&home_dir()), None).is_none());

        let _ = std::fs::remove_dir_all(&root);
    }
}

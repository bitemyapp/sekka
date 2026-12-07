//! Antigravity-style Projects for Tasuke: named workspaces grouping one or more
//! code repositories/directories so sessions automatically know relevant paths,
//! git branches, top-level files, and project-scoped memories.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ids::Timestamp;
use crate::options::home_dir;

/// Maximum characters emitted by [`project_context_block`].
const MAX_PROJECT_BLOCK_CHARS: usize = 1600;
/// Maximum top-level entries shown per repository path.
const MAX_TOP_ENTRIES: usize = 16;

/// A named project stored in `memory.db` (`projects` table).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    /// Normalized slug (e.g. `"sekka"`, `"wow-quest-pilot"`).
    pub id: String,
    /// Human display name (e.g. `"Sekka"`, `"WoW Quest Pilot"`).
    pub name: String,
    /// One or more workspace / repository root directories.
    #[serde(default)]
    pub paths: Vec<PathBuf>,
    /// Optional concise summary of what this project is about.
    #[serde(default)]
    pub description: String,
    pub created: Timestamp,
    pub updated: Timestamp,
}

impl Project {
    /// First attached path that currently exists as a directory on disk.
    pub fn primary_dir(&self) -> Option<&Path> {
        self.paths.iter().map(PathBuf::as_path).find(|p| p.is_dir())
    }
}

/// Normalize a user/model project identifier into a safe slug (`a-z0-9-_`).
pub fn normalize_project_id(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for c in raw.trim().to_ascii_lowercase().chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
            last_dash = false;
        } else if (c == '-' || c.is_whitespace() || c == '/' || c == '.') && !out.is_empty() && !last_dash {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    out.trim_matches('-').to_owned()
}

/// Expand leading `~` or `~/` in a project directory path cleanly.
pub fn expand_project_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home_dir();
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    PathBuf::from(trimmed)
}

/// Read the active git branch or short commit hash from `.git/HEAD` (supports
/// both standard repositories and git worktrees where `.git` is a `gitdir:`
/// pointer file). Pure filesystem read: zero subprocess overhead.
pub fn inspect_git_branch(root: &Path) -> Option<String> {
    let dot_git = root.join(".git");
    let head_path = if dot_git.is_dir() {
        dot_git.join("HEAD")
    } else if dot_git.is_file() {
        let raw = std::fs::read_to_string(&dot_git).ok()?;
        let target = raw.lines().next()?.trim().strip_prefix("gitdir:")?.trim();
        let gitdir = if Path::new(target).is_absolute() {
            PathBuf::from(target)
        } else {
            root.join(target)
        };
        gitdir.join("HEAD")
    } else {
        return None;
    };
    let head = std::fs::read_to_string(head_path).ok()?;
    let line = head.lines().next()?.trim();
    if let Some(branch) = line.strip_prefix("ref: refs/heads/") {
        Some(branch.to_owned())
    } else if let Some(refname) = line.strip_prefix("ref: ") {
        Some(refname.to_owned())
    } else if line.len() >= 7 && line.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(format!("detached@{}", &line[..8.min(line.len())]))
    } else {
        None
    }
}

/// Build a concise, cache-stable system-prompt block describing the active
/// session's project, its repository roots, git branches, key guides, and
/// top-level layout.
pub fn project_context_block(project: &Project) -> String {
    let mut lines = Vec::new();
    lines.push(format!("Active project: {} (id: {})", project.name, project.id));
    if !project.description.trim().is_empty() {
        lines.push(format!("About: {}", project.description.trim()));
    }
    if let Some(cwd) = project.primary_dir() {
        lines.push(format!("Default command working directory: {}", cwd.display()));
    }
    if !project.paths.is_empty() {
        lines.push("Project workspaces & repositories:".to_owned());
        for p in &project.paths {
            let mut summary = format!("- {}", p.display());
            if !p.exists() {
                summary.push_str(" (path not found)");
                lines.push(summary);
                continue;
            }
            if !p.is_dir() {
                lines.push(summary);
                continue;
            }
            if let Some(branch) = inspect_git_branch(p) {
                summary.push_str(&format!(" [git: {branch}]"));
            }
            let (guides, entries) = scan_top_level(p);
            lines.push(summary);
            if !guides.is_empty() {
                lines.push(format!("  Key docs/manifests: {}", guides.join(", ")));
            }
            if !entries.is_empty() {
                lines.push(format!("  Top-level: {}", entries.join(", ")));
            }
        }
    }

    let mut out = String::new();
    for line in lines {
        if out.len() + line.len() + 1 > MAX_PROJECT_BLOCK_CHARS {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&line);
    }
    out
}

fn scan_top_level(root: &Path) -> (Vec<String>, Vec<String>) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return (Vec::new(), Vec::new());
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut guides = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || matches!(name.as_str(), "target" | "node_modules" | "dist" | "build" | "__pycache__")
            || name.starts_with("result")
        {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            dirs.push(format!("{name}/"));
        } else {
            if is_key_guide_or_manifest(&name) {
                guides.push(name.clone());
            }
            files.push(name);
        }
    }
    dirs.sort();
    files.sort();
    guides.sort();
    guides.truncate(8);

    let mut combined = Vec::new();
    for d in dirs {
        if combined.len() >= MAX_TOP_ENTRIES {
            break;
        }
        combined.push(d);
    }
    for f in files {
        if combined.len() >= MAX_TOP_ENTRIES {
            break;
        }
        combined.push(f);
    }
    (guides, combined)
}

fn is_key_guide_or_manifest(name: &str) -> bool {
    matches!(
        name,
        "AGENTS.md"
            | "CLAUDE.md"
            | "DEVELOPERS.md"
            | "README.md"
            | "DESIGN.md"
            | "Cargo.toml"
            | "flake.nix"
            | "package.json"
            | "pyproject.toml"
            | "go.mod"
            | "Makefile"
            | "Justfile"
            | "justfile"
    ) || name.ends_with(".toc")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_slugs_and_inspect_git_and_worktrees() {
        assert_eq!(normalize_project_id("WoW Quest Pilot!"), "wow-quest-pilot");
        assert_eq!(normalize_project_id("  sekka/main  "), "sekka-main");
        assert_eq!(normalize_project_id("my_app_2"), "my_app_2");

        let dir = std::env::temp_dir().join(format!("tasuke-proj-test-{}", crate::ids::random_hex(4)));
        let repo = dir.join("my-repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::create_dir_all(repo.join("target")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feat/projects\n").unwrap();
        std::fs::write(repo.join("AGENTS.md"), "# Guide\n").unwrap();
        std::fs::write(repo.join("Cargo.toml"), "[package]\n").unwrap();

        assert_eq!(inspect_git_branch(&repo).as_deref(), Some("feat/projects"));

        // Worktree `.git` pointer file works too.
        let wt = dir.join("my-wt");
        let gitdir = dir.join("wt-gitdir");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::create_dir_all(&gitdir).unwrap();
        std::fs::write(gitdir.join("HEAD"), "ref: refs/heads/worktree-branch\n").unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
        assert_eq!(inspect_git_branch(&wt).as_deref(), Some("worktree-branch"));

        let proj = Project {
            id: "my-repo".into(),
            name: "My Repo".into(),
            paths: vec![repo.clone()],
            description: "Sample project".into(),
            created: Timestamp(1),
            updated: Timestamp(1),
        };
        let block = project_context_block(&proj);
        assert!(block.contains("Active project: My Repo (id: my-repo)"), "{block}");
        assert!(block.contains("[git: feat/projects]"), "{block}");
        assert!(block.contains("AGENTS.md"), "{block}");
        assert!(block.contains("src/"), "{block}");
        assert!(!block.contains("target/"), "{block}");

        std::fs::remove_dir_all(dir).unwrap();
    }
}

//! A mix of local and cloud threads, including an active daemon session.
use tasuke_models::{CloudModelRef, CloudProvider};
use tasuke_window::app::{ModelChoice, Page, PrInfo, PrState, ProjectItem, ProjectPathItem, Tasuke};

pub fn project_threads() -> Tasuke {
    let mut app = Tasuke::fixture("home").unwrap();
    let now = app.now();
    let root = |name: &str, branch: &str, repo: Option<&str>| ProjectPathItem {
        path: format!("/home/sam/work/{name}"),
        exists: true,
        git_branch: Some(branch.into()),
        git_repo: repo.map(str::to_owned),
        git_pr: None,
    };
    app.projects = vec![
        ProjectItem {
            id: "docs".into(),
            name: "Desktop guides".into(),
            paths: vec![root("docs", "main", None)],
            description: String::new(),
            last_used: now,
        },
        ProjectItem {
            id: "os".into(),
            name: "Sekka".into(),
            paths: vec![root("sekka", "feat/desktop", Some("bitemyapp/sekka")), root("themes", "main", None)],
            description: String::new(),
            last_used: now - 60_000,
        },
    ];
    let settled: Vec<_> = app.recent().into_iter().filter(|c| !c.is_busy()).map(|c| c.id).collect();
    let waiting = app.recent().into_iter().find(|c| c.needs_you()).unwrap().id;
    app.conversation_mut(waiting).unwrap().project = Some("docs".into());
    {
        let c = app.conversation_mut(settled[0]).unwrap();
        c.project = Some("os".into());
        c.pr = Some(PrInfo { number: 525, state: PrState::Open });
    }
    let reply = app.conversation_mut(settled[1]).unwrap();
    reply.project = Some("docs".into());
    reply.unseen_reply = true;
    let working = app.conversation_mut(settled[2]).unwrap();
    working.project = Some("os".into());
    working.daemon_running = true;
    working.transcript.model =
        Some(ModelChoice::Cloud(CloudModelRef { provider: CloudProvider::Google, id: "Gemini Pro".into() }));
    app.voice.voice_session = Some(format!("conv-{}", working.id.0));
    app.page = Page::Conversation(settled[0]);
    app
}

pub fn git_rail_app() -> Tasuke {
    use std::collections::HashMap;
    use tasuke_window::git::{
        GitBranch, GitCiState, GitCommitSummary, GitDirtyFile, GitDirtyKind, GitDirtySummary, GitMergeability,
        GitPrDetail, GitRepoSnapshot, GitReviewState, GitWorktree,
    };

    let mut app = project_threads();
    app.voice.voice_session = None;
    let now_secs = (app.now() / 1000).max(0);
    let now_ms = app.now();

    let sekka_root = "/home/sam/work/sekka";
    let wt_iso = "/home/sam/work/wt-iso";
    let docs_root = "/home/sam/work/docs";

    let mut sekka_prs = HashMap::new();
    sekka_prs.insert(
        "feat/git-rail".into(),
        GitPrDetail {
            number: 528,
            state: PrState::Open,
            head_branch: "feat/git-rail".into(),
            base_branch: Some("feat/tasuke-qol".into()),
            url: Some("https://github.com/bitemyapp/sekka/pull/528".into()),
            mergeable: GitMergeability::Mergeable,
            review: GitReviewState::None,
            ci: GitCiState::Success,
            ci_passed: 4,
            ci_total: 4,
            failed_checks: Vec::new(),
        },
    );
    sekka_prs.insert(
        "feat/tasuke-qol".into(),
        GitPrDetail {
            number: 525,
            state: PrState::Open,
            head_branch: "feat/tasuke-qol".into(),
            base_branch: Some("main".into()),
            url: Some("https://github.com/bitemyapp/sekka/pull/525".into()),
            mergeable: GitMergeability::Mergeable,
            review: GitReviewState::Approved,
            ci: GitCiState::Success,
            ci_passed: 4,
            ci_total: 4,
            failed_checks: Vec::new(),
        },
    );
    sekka_prs.insert(
        "fix/iso-boot-grub".into(),
        GitPrDetail {
            number: 531,
            state: PrState::Open,
            head_branch: "fix/iso-boot-grub".into(),
            base_branch: Some("main".into()),
            url: Some("https://github.com/bitemyapp/sekka/pull/531".into()),
            mergeable: GitMergeability::Mergeable,
            review: GitReviewState::None,
            ci: GitCiState::Failure,
            ci_passed: 3,
            ci_total: 4,
            failed_checks: vec!["iso-vm-smoke".into()],
        },
    );

    let sekka_snap = GitRepoSnapshot {
        root: sekka_root.into(),
        common_dir: format!("{sekka_root}/.git"),
        repo_slug: Some("bitemyapp/sekka".into()),
        default_branch: "main".into(),
        fingerprint: 11,
        worktrees: vec![
            GitWorktree {
                path: sekka_root.into(),
                label: "main".into(),
                is_primary: true,
                branch: Some("feat/git-rail".into()),
                head_oid: "9a3f21c".into(),
                locked: false,
                prunable: false,
                operation: None,
                dirty: GitDirtySummary {
                    staged: 0,
                    modified: 2,
                    untracked: 1,
                    conflicted: 0,
                    added_lines: 64,
                    removed_lines: 11,
                    files: vec![
                        GitDirtyFile {
                            path: "desktop/aizome/apps/tasuke/src/ui/mod.rs".into(),
                            status: GitDirtyKind::Modified,
                            staged: false,
                            added: Some(38),
                            removed: Some(7),
                        },
                        GitDirtyFile {
                            path: "desktop/aizome/apps/tasuke/src/ui/git_rail.rs".into(),
                            status: GitDirtyKind::Modified,
                            staged: false,
                            added: Some(26),
                            removed: Some(4),
                        },
                        GitDirtyFile {
                            path: "apps/tasuke/crates/tasuke-agent/src/git_state.rs".into(),
                            status: GitDirtyKind::Untracked,
                            staged: false,
                            added: None,
                            removed: None,
                        },
                    ],
                },
            },
            GitWorktree {
                path: wt_iso.into(),
                label: "wt-iso".into(),
                is_primary: false,
                branch: Some("fix/iso-boot-grub".into()),
                head_oid: "4c12e0b".into(),
                locked: false,
                prunable: false,
                operation: None,
                dirty: GitDirtySummary::default(),
            },
        ],
        branches: vec![
            GitBranch {
                name: "feat/git-rail".into(),
                oid: "9a3f21c".into(),
                parent_branch: Some("feat/tasuke-qol".into()),
                depth: 2,
                ahead: 2,
                behind: 0,
                upstream: Some("origin/feat/git-rail".into()),
                upstream_ahead: 0,
                upstream_behind: 0,
                committer_unix: now_secs - 600,
                subject: "add slim right git rail".into(),
                worktree_path: Some(sekka_root.into()),
                recent_commits: vec![
                    GitCommitSummary {
                        sha: "9a3f21c".into(),
                        subject: "slim quiet rail layout".into(),
                        committer_unix: now_secs - 600,
                    },
                    GitCommitSummary {
                        sha: "51bc0d2".into(),
                        subject: "batched gh PR status".into(),
                        committer_unix: now_secs - 2400,
                    },
                ],
                is_trunk: false,
            },
            GitBranch {
                name: "feat/tasuke-qol".into(),
                oid: "06ed76c".into(),
                parent_branch: Some("main".into()),
                depth: 1,
                ahead: 5,
                behind: 1,
                upstream: Some("origin/feat/tasuke-qol".into()),
                upstream_ahead: 0,
                upstream_behind: 0,
                committer_unix: now_secs - 7200,
                subject: "sidebar hanko & PR badges".into(),
                worktree_path: None,
                recent_commits: vec![GitCommitSummary {
                    sha: "06ed76c".into(),
                    subject: "sidebar hanko & PR badges".into(),
                    committer_unix: now_secs - 7200,
                }],
                is_trunk: false,
            },
            GitBranch {
                name: "fix/iso-boot-grub".into(),
                oid: "4c12e0b".into(),
                parent_branch: Some("main".into()),
                depth: 1,
                ahead: 1,
                behind: 3,
                upstream: Some("origin/fix/iso-boot-grub".into()),
                upstream_ahead: 0,
                upstream_behind: 0,
                committer_unix: now_secs - 10800,
                subject: "efi fallback loader".into(),
                worktree_path: Some(wt_iso.into()),
                recent_commits: vec![GitCommitSummary {
                    sha: "4c12e0b".into(),
                    subject: "efi fallback loader".into(),
                    committer_unix: now_secs - 10800,
                }],
                is_trunk: false,
            },
            GitBranch {
                name: "old/legacy-theme".into(),
                oid: "12ab34c".into(),
                parent_branch: Some("main".into()),
                depth: 1,
                ahead: 0,
                behind: 18,
                upstream: None,
                upstream_ahead: 0,
                upstream_behind: 0,
                committer_unix: now_secs - 30 * 86_400,
                subject: "old theme spike".into(),
                worktree_path: None,
                recent_commits: Vec::new(),
                is_trunk: false,
            },
            GitBranch {
                name: "main".into(),
                oid: "3f8a19c".into(),
                parent_branch: None,
                depth: 0,
                ahead: 0,
                behind: 0,
                upstream: Some("origin/main".into()),
                upstream_ahead: 0,
                upstream_behind: 0,
                committer_unix: now_secs - 3600,
                subject: "merge PR #520".into(),
                worktree_path: None,
                recent_commits: Vec::new(),
                is_trunk: true,
            },
        ],
        fetched_at_secs: now_secs as u64,
        prs: sekka_prs,
    };

    let docs_snap = GitRepoSnapshot {
        root: docs_root.into(),
        common_dir: format!("{docs_root}/.git"),
        repo_slug: None,
        default_branch: "main".into(),
        fingerprint: 22,
        worktrees: vec![GitWorktree {
            path: docs_root.into(),
            label: "main".into(),
            is_primary: true,
            branch: Some("main".into()),
            head_oid: "77dde01".into(),
            locked: false,
            prunable: false,
            operation: None,
            dirty: GitDirtySummary::default(),
        }],
        branches: vec![GitBranch {
            name: "main".into(),
            oid: "77dde01".into(),
            parent_branch: None,
            depth: 0,
            ahead: 0,
            behind: 0,
            upstream: Some("origin/main".into()),
            upstream_ahead: 0,
            upstream_behind: 0,
            committer_unix: now_secs - 5000,
            subject: "docs polish".into(),
            worktree_path: Some(docs_root.into()),
            recent_commits: Vec::new(),
            is_trunk: true,
        }],
        fetched_at_secs: now_secs as u64,
        prs: HashMap::new(),
    };

    app.git_rail.repos.insert(sekka_root.into(), sekka_snap);
    app.git_rail.repos.insert(docs_root.into(), docs_snap);
    if let Some(os_proj) = app.projects.iter_mut().find(|p| p.id == "os")
        && let Some(first) = os_proj.paths.first_mut()
    {
        first.git_branch = Some("feat/git-rail".into());
    }
    // Two active local sessions on "os" triggers the quiet collision strip.
    if let Page::Conversation(cur_id) = app.page
        && let Some(c) = app.conversation_mut(cur_id)
    {
        c.daemon_running = true;
        c.updated = now_ms;
    }
    app
}

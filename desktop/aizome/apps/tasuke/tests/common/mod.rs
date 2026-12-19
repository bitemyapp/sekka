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
            title: Some("Add slim right Git visualizer rail".into()),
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
            linked_issues: Vec::new(),
        },
    );
    sekka_prs.insert(
        "feat/tasuke-qol".into(),
        GitPrDetail {
            number: 525,
            title: Some("Sidebar hanko badges and PR pills".into()),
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
            linked_issues: Vec::new(),
        },
    );
    sekka_prs.insert(
        "fix/iso-boot-grub".into(),
        GitPrDetail {
            number: 531,
            title: Some("Fix GRUB EFI fallback loader on ISO boot".into()),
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
            linked_issues: Vec::new(),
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

pub fn issues_app() -> Tasuke {
    use tasuke_window::issues::{IssueComment, IssueItem, IssueState, RepoIssues};

    let mut app = git_rail_app();
    let now_secs = (app.now() / 1000).max(0) as u64;
    let sekka_root = "/home/sam/work/sekka";

    if let Some(snap) = app.git_rail.repos.get_mut(sekka_root) {
        if let Some(pr) = snap.prs.get_mut("feat/git-rail") {
            pr.linked_issues = vec![412];
        }
        if let Some(pr) = snap.prs.get_mut("fix/iso-boot-grub") {
            pr.linked_issues = vec![408];
        }
    }

    let items = vec![
        IssueItem {
            number: 412,
            title: "Git rail: surface open issues & PR links".into(),
            state: IssueState::Open,
            author: "scott".into(),
            assignees: vec!["scott".into()],
            labels: vec!["tasuke".into(), "ui".into()],
            body: "Keep `git_rail.rs` slim for local Git state, and open a full center `Page::Issues` pane when inspecting or triaging issues.\n\n- [x] Batch `gh issue list` off the UI thread\n- [x] Link matching branch & PR rows via `#N`\n- [ ] Add `Page::Issues` with `Back` takeover in the bottom bar".into(),
            url: Some("https://github.com/bitemyapp/sekka/issues/412".into()),
            created_at_secs: now_secs - 7_200,
            updated_at_secs: now_secs - 1_800,
            comments: vec![
                IssueComment {
                    author: "scott".into(),
                    body: "Full pane beats cramming descriptions into a 240pt rail — clicking Back right back to the thread feels effortless.".into(),
                    created_at_secs: now_secs - 3_600,
                },
                IssueComment {
                    author: "mika".into(),
                    body: "Reuse `return_page` so `Esc` and the bottom Back button restore both page and right-rail state.".into(),
                    created_at_secs: now_secs - 1_900,
                },
            ],
            comment_count: 2,
        },
        IssueItem {
            number: 408,
            title: "BIOS boot hangs on 4Kn NVMe in QEMU".into(),
            state: IssueState::Open,
            author: "dev".into(),
            assignees: Vec::new(),
            labels: vec!["installer".into(), "bug".into()],
            body: "Genkan refuses BIOS installation to native 4K sector disks, but `iso-vm-smoke` fails when checking sector boundaries.".into(),
            url: Some("https://github.com/bitemyapp/sekka/issues/408".into()),
            created_at_secs: now_secs - 18_000,
            updated_at_secs: now_secs - 10_800,
            comments: vec![IssueComment {
                author: "dev".into(),
                body: "CI check failed on PR #531 — log attached on GitHub.".into(),
                created_at_secs: now_secs - 7_200,
            }],
            comment_count: 1,
        },
        IssueItem {
            number: 419,
            title: "Show gh auth hint when unauthenticated".into(),
            state: IssueState::Open,
            author: "mika".into(),
            assignees: Vec::new(),
            labels: vec!["tasuke".into(), "dx".into()],
            body: "When `gh` is missing or logged out, surface a quiet one-line hint instead of an empty list inside `Page::Issues`.".into(),
            url: Some("https://github.com/bitemyapp/sekka/issues/419".into()),
            created_at_secs: now_secs - 86_400,
            updated_at_secs: now_secs - 43_200,
            comments: Vec::new(),
            comment_count: 0,
        },
        IssueItem {
            number: 403,
            title: "Keyboard Alt/Super swap lost after sleep".into(),
            state: IssueState::Open,
            author: "scott".into(),
            assignees: vec!["scott".into()],
            labels: vec!["aizome".into(), "bug".into()],
            body: "Per-keyboard modifier profiles configured in Settei reset after suspend/resume on Wayland.".into(),
            url: Some("https://github.com/bitemyapp/sekka/issues/403".into()),
            created_at_secs: now_secs - 3 * 86_400,
            updated_at_secs: now_secs - 2 * 86_400,
            comments: Vec::new(),
            comment_count: 0,
        },
        IssueItem {
            number: 395,
            title: "Add tasuke bench JSON summary table".into(),
            state: IssueState::Open,
            author: "mika".into(),
            assignees: Vec::new(),
            labels: vec!["cli".into()],
            body: "Include prompt-eval tok/s alongside decode tok/s in `tasuke bench --json`.".into(),
            url: Some("https://github.com/bitemyapp/sekka/issues/395".into()),
            created_at_secs: now_secs - 6 * 86_400,
            updated_at_secs: now_secs - 5 * 86_400,
            comments: Vec::new(),
            comment_count: 0,
        },
        IssueItem {
            number: 401,
            title: "Fold stale branches after 14 days".into(),
            state: IssueState::Closed,
            author: "scott".into(),
            assignees: vec!["scott".into()],
            labels: vec!["tasuke".into()],
            body: "Hide inactive branches behind `Show N stale`.".into(),
            url: Some("https://github.com/bitemyapp/sekka/issues/401".into()),
            created_at_secs: now_secs - 9 * 86_400,
            updated_at_secs: now_secs - 4 * 86_400,
            comments: Vec::new(),
            comment_count: 0,
        },
    ];

    app.issues.repos.insert(
        sekka_root.into(),
        RepoIssues {
            root: sekka_root.into(),
            repo_slug: Some("bitemyapp/sekka".into()),
            items,
            viewer_login: Some("scott".into()),
            fetched_at_secs: now_secs,
            error: None,
        },
    );
    app
}

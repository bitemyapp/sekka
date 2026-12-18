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

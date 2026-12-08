//! The window driven as a person would: a suggestion sent and played
//! from its script, a card answered, a turn stopped, pages switched with
//! each conversation's draft kept.

use std::time::Duration;

use aizome_kit::testing::Harness;
use aizome_kit::theme::Appearance;
use tasuke_window::agent::Decision;
use tasuke_window::app::{Msg, Page, Tasuke};
use tasuke_window::transcript::{Body, ToolState};

fn harness(fixture: &str) -> Harness<Tasuke> {
    Harness::with(Tasuke::fixture(fixture).expect("a fixture"), Appearance::default(), false)
}

fn current(h: &Harness<Tasuke>) -> tasuke_window::app::ConvId {
    match h.program().page {
        Page::Conversation(id) => id,
        other => panic!("on {other:?}"),
    }
}

#[test]
fn a_suggestion_plays_its_turn_and_waits_on_the_card() {
    let mut h = harness("home");
    let w = h.window();
    // The sidebar has a conversation of that name too: press the suggestion.
    let id = current(&h);
    h.send(Msg::Suggest(id, "My sound stopped working".into()));
    assert_eq!(current(&h), id);
    // Streaming: the turn runs, then stops at the card.
    h.advance(Duration::from_secs(20));
    let c = h.program().conversation(id).unwrap();
    assert_eq!(c.title, "My sound stopped working");
    let pending = c.transcript.pending_approval().map(|t| t.call_id.clone()).expect("the card waits");
    assert!(h.texts(w).iter().any(|t| t == "Run this command?"), "{:?}", h.texts(w));
    // Return in the composer sends nothing while a turn runs, and no key
    // answers the card.
    h.type_text(w, "\n");
    assert!(h.program().conversation(id).unwrap().transcript.pending_approval().is_some());
    assert!(h.click_text(w, "Run"));
    h.advance(Duration::from_secs(20));
    let c = h.program().conversation(id).unwrap();
    assert!(c.turn.is_none() && !c.transcript.busy, "the turn ended");
    assert_eq!(c.transcript.tool(&pending).unwrap().state, ToolState::Done { exit: Some(0) });
    assert!(h.texts(w).iter().any(|t| t.starts_with("You chose Run")), "the decision stays: {:?}", h.texts(w));
    let Some(Body::Answer(a)) = c.transcript.items.last().map(|i| &i.body) else { panic!() };
    assert!(a.text.starts_with("Sound is back"));
}

#[test]
fn dont_run_is_kept_and_nothing_runs() {
    let mut h = harness("diagnose");
    let w = h.window();
    let id = current(&h);
    assert!(h.click_text(w, "Don't run"));
    h.advance(Duration::from_secs(10));
    let c = h.program().conversation(id).unwrap();
    assert!(!c.transcript.busy);
    assert!(h.texts(w).iter().any(|t| t.starts_with("You chose Don't run")), "{:?}", h.texts(w));
    let Some(Body::Answer(a)) = c.transcript.items.last().map(|i| &i.body) else { panic!() };
    assert!(a.text.starts_with("All right, nothing was deleted"));
}

#[test]
fn stop_ends_a_turn_and_withdraws_its_card() {
    let mut h = harness("root-approval");
    let w = h.window();
    let id = current(&h);
    assert!(h.click_text(w, "Stop"));
    let c = h.program().conversation(id).unwrap();
    assert!(c.turn.is_none() && c.transcript.pending_approval().is_none());
    assert!(h.texts(w).iter().any(|t| t.starts_with("The turn ended before you answered")), "{:?}", h.texts(w));
}

#[test]
fn drafts_and_pages_are_kept_when_switching() {
    let mut h = harness("diagnose");
    let w = h.window();
    let first = current(&h);
    let field = h.find_id(w, "composer").expect("the composer");
    h.click(w, field.center());
    h.type_text(w, "and the Downloads folder?");
    h.send(Msg::Show(Page::Models));
    assert!(h.texts(w).iter().any(|t| t == "This computer" || t == "THIS COMPUTER"), "{:?}", h.texts(w));
    h.send(Msg::Show(Page::Conversation(first)));
    assert_eq!(h.program().conversation(first).unwrap().draft.text(), "and the Downloads folder?");
}

#[test]
fn a_download_runs_to_the_end_and_is_used() {
    let mut h = harness("first-run");
    let w = h.window();
    let download = h.texts(w).into_iter().find(|t| t.starts_with("Download ")).expect("the download button");
    assert!(h.click_text(w, &download));
    h.advance(Duration::from_secs(2));
    assert!(h.texts(w).iter().any(|t| t.contains("left")), "{:?}", h.texts(w));
    h.advance(Duration::from_secs(1200));
    assert!(h.texts(w).iter().any(|t| t == "Ready."), "{:?}", h.texts(w));
    assert!(h.program().models.in_use.is_some());
    assert!(h.click_text(w, "Say hello"));
    assert!(h.program().first_run.is_none());
    let _ = Decision::Allow;
}

#[test]
fn a_server_that_cant_be_reached_offers_retry_and_the_error_stays() {
    let mut h = harness("server-down");
    let w = h.window();
    let id = current(&h);
    let texts = h.texts(w);
    assert!(texts.iter().any(|t| t == "The model server can't be reached"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Connection refused (os error 111)"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Starting the model server…"), "it failed, so it isn't 'started': {texts:?}");
    assert_eq!(h.program().window_title(), "Is my graphics card running hot? — Tasuke");
    assert!(h.click_text(w, "Retry"));
    for _ in 0..100 {
        h.advance(Duration::from_millis(100));
    }
    let c = h.program().conversation(id).unwrap();
    assert!(c.turn.is_none());
    let Some(Body::Answer(a)) = c.transcript.items.last().map(|i| &i.body) else { panic!() };
    assert!(a.text.starts_with("No: it's at **41 °C**"), "{}", a.text);
    let texts = h.texts(w);
    assert!(texts.iter().any(|t| t == "The model server can't be reached"), "what went wrong stays");
    assert!(!texts.iter().any(|t| t == "Retry"), "Retry only on the last thing said: {texts:?}");
}

#[test]
fn a_check_up_looks_at_a_dozen_things_and_reports_problems_first() {
    let mut h = harness("home");
    let w = h.window();
    let id = current(&h);
    h.send(Msg::Suggest(id, "Give my computer a check-up".into()));
    for _ in 0..400 {
        h.advance(Duration::from_millis(100));
    }
    let c = h.program().conversation(id).unwrap();
    assert!(c.turn.is_none());
    assert!(c.transcript.pending_approval().is_none(), "a check-up only looks");
    let texts = h.texts(w);
    assert!(texts.iter().any(|t| t.starts_with("Looked at 11 things")), "{texts:?}");
    let Some(Body::Answer(a)) = c.transcript.items.last().map(|i| &i.body) else { panic!() };
    let lines: Vec<&str> = a.text.lines().filter(|l| !l.is_empty()).collect();
    assert_eq!(lines[0], "Two things need attention.");
    assert!(lines[1].starts_with('✕') && lines[2].starts_with('⚠') && lines[3].starts_with('✓'));
    assert!(lines.iter().filter(|l| l.starts_with(char::is_numeric)).count() <= 3, "at most three fixes");
}

#[test]
fn voice_and_memory_pages_expose_jarvis_controls() {
    let mut h = harness("voice");
    let w = h.window();
    assert!(h.texts(w).iter().any(|t| t == "Voice & HUD"), "{:?}", h.texts(w));
    assert!(h.texts(w).iter().any(|t| t.contains("Kokoro (CPU)")), "{:?}", h.texts(w));
    h.send(Msg::VoiceTrigger(2));
    assert_eq!(h.program().voice.trigger, 2);
    h.send(Msg::VoiceChimeStyle(2));
    assert_eq!(h.program().voice.chime_style, 2);
    h.send(Msg::VoiceChimeVolume(2));
    assert_eq!(h.program().voice.chime_volume_index, 2);
    h.send(Msg::VoiceTestChime(true));
    assert!(h.program().voice.notice.as_deref().is_some_and(|n| n.contains("start listening chime")));
    h.send(Msg::VoiceKokoroSpeaker("bm_george".into()));
    assert_eq!(h.program().voice.kokoro_voice, "bm_george");
    h.send(Msg::VoiceSpeakTest);
    assert!(h.program().voice.notice.as_deref().is_some_and(|n| n.contains("George")));

    // Record a standalone Push-to-Talk key (Pause), hit a conflict with Interrupt, replace, and clear.
    assert!(h.texts(w).iter().any(|t| t == "KEYBOARD SHORTCUTS"), "{:?}", h.texts(w));
    assert_eq!(h.program().voice.shortcuts.push_to_talk.as_deref(), Some("Alt+Super+T"));
    h.send(Msg::VoiceRecordShortcut(tasuke_window::shortcuts::ShortcutAction::PushToTalk));
    assert_eq!(h.focused_name(w).as_deref(), Some("voice-shortcut-recorder"));
    h.key(w, aizome_kit::sidestep_ui::Key::Named(aizome_kit::sidestep_ui::NamedKey::Pause), aizome_kit::sidestep_ui::Modifiers::NONE);
    assert_eq!(h.program().voice.shortcuts.push_to_talk.as_deref(), Some("Pause"));
    // Attempting to bind Push-to-Talk onto Interrupt's chord shows inline conflict confirmation.
    h.send(Msg::VoiceRecordShortcut(tasuke_window::shortcuts::ShortcutAction::PushToTalk));
    h.key(
        w,
        aizome_kit::sidestep_ui::Key::Character("s".into()),
        aizome_kit::sidestep_ui::Modifiers::ALT | aizome_kit::sidestep_ui::Modifiers::SUPER,
    );
    assert!(h.program().voice.shortcut_conflict.is_some());
    assert!(h.texts(w).iter().any(|t| t == "Replace"), "{:?}", h.texts(w));
    h.send(Msg::VoiceShortcutConfirmReplace);
    assert_eq!(h.program().voice.shortcuts.push_to_talk.as_deref(), Some("Alt+Super+S"));
    assert_eq!(h.program().voice.shortcuts.interrupt, None);
    h.send(Msg::VoiceShortcutClear(tasuke_window::shortcuts::ShortcutAction::PushToTalk));
    assert_eq!(h.program().voice.shortcuts.push_to_talk, None);

    // Explicit voice target pinning: switching between conversations never hijacks the pin.
    let convs: Vec<_> = h.program().recent().iter().map(|c| c.id).collect();
    assert!(convs.len() >= 2, "voice fixture should have existing conversations");
    let first = convs[0];
    let second = convs[1];
    h.send(Msg::Show(Page::Conversation(first)));
    assert!(h.texts(w).iter().any(|t| t == "Use for voice"), "{:?}", h.texts(w));
    h.send(Msg::VoicePinConversation(first));
    assert!(h.program().is_voice_target(h.program().conversation(first).unwrap()));
    assert!(h.texts(w).iter().any(|t| t == "Voice target"), "{:?}", h.texts(w));
    // Reading another conversation leaves the pin untouched on `first`.
    h.send(Msg::Show(Page::Conversation(second)));
    assert!(h.program().is_voice_target(h.program().conversation(first).unwrap()));
    assert!(!h.program().is_voice_target(h.program().conversation(second).unwrap()));
    assert!(h.texts(w).iter().any(|t| t == "Use for voice"), "{:?}", h.texts(w));
    // Composer Clipboard chip starts off and stays per-conversation (does not overwrite global default).
    assert!(!h.program().conversation(second).unwrap().clipboard);
    h.send(Msg::Clipboard(second, true));
    assert!(h.program().conversation(second).unwrap().clipboard);
    assert!(!h.program().tools_panel.clipboard_default);
    assert!(h.texts(w).iter().any(|t| t == "Clipboard"), "{:?}", h.texts(w));
    // Unified CommandMode switch updates both act and auto_approve cleanly.
    h.send(Msg::CommandMode(second, 0));
    assert!(!h.program().conversation(second).unwrap().act);
    assert!(!h.program().conversation(second).unwrap().auto_approve);
    h.send(Msg::CommandMode(second, 2));
    assert!(h.program().conversation(second).unwrap().act);
    assert!(h.program().conversation(second).unwrap().auto_approve);
    h.send(Msg::CommandMode(second, 1));
    assert!(h.program().conversation(second).unwrap().act);
    assert!(!h.program().conversation(second).unwrap().auto_approve);
    // Voice & HUD page shows the pinned target and clears target on New Voice Chat.
    h.send(Msg::Show(Page::Voice));
    assert!(h.texts(w).iter().any(|t| t.starts_with("Voice target:")), "{:?}", h.texts(w));
    h.send(Msg::VoiceNewSession);
    assert!(h.program().voice.voice_session.is_none());

    h.send(Msg::Show(Page::Memory));
    let before = h.program().notes.len();
    h.send(Msg::MemoryDraft("Prefers Frost spec for leveling".into()));
    h.send(Msg::MemoryAdd);
    assert_eq!(h.program().notes.len(), before + 1);
    h.send(Msg::MemorySearch("Frost spec".into()));
    assert!(h.texts(w).iter().any(|t| t.contains("Prefers Frost spec")), "{:?}", h.texts(w));
    h.send(Msg::MemorySaveSnapshot);
    assert_eq!(h.program().snapshots.len(), 1);
    assert!(h.texts(w).iter().any(|t| t.contains("manual-snapshot-1.db")), "{:?}", h.texts(w));

    // Projects page: pick a folder via Hako picker, save a project, edit it, start a project chat, and filter Memory.
    h.send(Msg::Show(Page::Projects));
    assert!(h.texts(w).iter().any(|t| t == "Add your first project"), "{:?}", h.texts(w));
    assert!(h.texts(w).iter().any(|t| t == "Choose folder…"), "{:?}", h.texts(w));
    h.send(Msg::ProjectPickFolders(tasuke_window::app::PickFolderTarget::Draft));
    assert!(h.program().project_editor_open);
    assert_eq!(h.program().project_draft_name, "Wow Quest Pilot");
    assert_eq!(h.program().project_draft_folders.len(), 1);
    h.send(Msg::ProjectDraftName("WoW Quest Pilot".into()));
    h.send(Msg::ProjectDraftDesc("Classic WoW leveling addons".into()));
    h.send(Msg::ProjectCreate);
    assert!(!h.program().project_editor_open);
    assert_eq!(h.program().projects.len(), 1);
    assert_eq!(h.program().projects[0].id, "wow-quest-pilot");
    assert!(h.texts(w).iter().any(|t| t == "WoW Quest Pilot"), "{:?}", h.texts(w));

    h.send(Msg::ProjectEdit("wow-quest-pilot".into()));
    assert!(h.program().project_editor_open);
    assert_eq!(h.program().project_editing_id.as_deref(), Some("wow-quest-pilot"));
    h.send(Msg::ProjectCancelEdit);
    assert!(!h.program().project_editor_open);

    h.send(Msg::NewProjectConversation("wow-quest-pilot".into()));
    let Page::Conversation(pconv) = h.program().page else { panic!("expected project conversation") };
    assert_eq!(h.program().conversation(pconv).unwrap().project.as_deref(), Some("wow-quest-pilot"));
    assert!(h.find_id(w, "project-selector-trigger").is_some());
    assert!(h.texts(w).iter().any(|t| t == "WoW Quest Pilot"), "{:?}", h.texts(w));

    // Adding a project-scoped note on Memory and filtering to @wow-quest-pilot works.
    h.send(Msg::Show(Page::Memory));
    h.send(Msg::MemorySearch(String::new()));
    h.send(Msg::MemoryDraftProject(Some("wow-quest-pilot".into())));
    h.send(Msg::MemoryDraft("Stockades addon uses SavedVariables".into()));
    h.send(Msg::MemoryAdd);
    h.send(Msg::MemoryScopeFilter(Some("wow-quest-pilot".into())));
    assert!(h.texts(w).iter().any(|t| t.contains("Stockades addon")), "{:?}", h.texts(w));
    assert!(!h.texts(w).iter().any(|t| t.contains("Prefers Frost spec")), "{:?}", h.texts(w));

    // Composer Auto-run toggle + Tools & Permissions settings page.
    h.send(Msg::Show(Page::Conversation(pconv)));
    h.send(Msg::Act(pconv, false));
    assert!(!h.program().conversation(pconv).unwrap().act);
    assert!(!h.program().conversation(pconv).unwrap().auto_approve);
    h.send(Msg::AutoApprove(pconv, true));
    assert!(h.program().conversation(pconv).unwrap().act);
    assert!(h.program().conversation(pconv).unwrap().auto_approve);
    h.send(Msg::Act(pconv, false));
    assert!(!h.program().conversation(pconv).unwrap().auto_approve);

    h.send(Msg::Show(Page::Tools));
    assert!(h.texts(w).iter().any(|t| t == "Tools & Permissions"), "{:?}", h.texts(w));
    assert!(h.texts(w).iter().any(|t| t == "Auto-run commands"), "{:?}", h.texts(w));
    h.send(Msg::ToolsToggleGeneric("memory_sql", false));
    h.send(Msg::ToolsToggleOpenAi("code_interpreter", true));
    h.send(Msg::ToolsToggleAnthropic("code_execution", true));
    assert!(!h.program().tools_panel.config.generic.memory_sql);
    assert!(h.program().tools_panel.config.openai.code_interpreter);
    assert!(h.program().tools_panel.config.anthropic.code_execution);

    h.send(Msg::ToolsField(tasuke_window::app::ToolsField::OpenAiMcpLabel, "docs".into()));
    h.send(Msg::ToolsField(tasuke_window::app::ToolsField::OpenAiMcpUrl, "https://mcp.example.com".into()));
    h.send(Msg::ToolsField(tasuke_window::app::ToolsField::OpenAiMcpToken, "secret-token".into()));
    h.send(Msg::ToolsAddMcp(tasuke_models::CloudProvider::OpenAi));
    assert_eq!(h.program().tools_panel.config.openai.mcp_servers.len(), 1);
    assert!(h.program().tools_panel.config.openai.mcp_servers[0].token_in_keyring);
    assert!(h.program().tools_panel.config.openai.mcp_servers[0].authorization_token.is_none());

    // Reset requires confirmation and preserves remote MCP servers.
    h.send(Msg::ToolsRequestReset);
    assert!(h.program().tools_panel.confirm_reset);
    h.send(Msg::ToolsConfirmReset);
    assert!(!h.program().tools_panel.confirm_reset);
    assert!(h.program().tools_panel.config.generic.memory_sql);
    assert!(!h.program().tools_panel.config.openai.code_interpreter);
    assert_eq!(h.program().tools_panel.config.openai.mcp_servers.len(), 1);

    h.send(Msg::ToolsRemoveMcp(tasuke_models::CloudProvider::OpenAi, "docs".into()));
    assert!(h.program().tools_panel.config.openai.mcp_servers.is_empty());
}

#[test]
fn project_selector_scales_with_mru_order_and_live_filtering() {
    use tasuke_window::app::{ProjectItem, ProjectPathItem, ProjectPickerTarget};

    let mut app = Tasuke::fixture("home").expect("home fixture");
    let now = app.now();
    // Seed 14 projects with oldest-to-newest timestamps so MRU is unmistakable.
    let specs = [
        ("alpha-api", "Alpha API", "/home/alice/work/alpha-api", Some("main"), 14),
        ("billing-svc", "Billing Service", "/home/alice/work/billing", Some("release"), 13),
        ("core-kernel", "Core Kernel", "/home/alice/work/kernel", Some("next"), 12),
        ("design-tokens", "Design Tokens", "/home/alice/work/tokens", None, 11),
        ("edge-proxy", "Edge Proxy", "/home/alice/work/edge", Some("main"), 10),
        ("fleet-ops", "Fleet Ops", "/home/alice/work/fleet", Some("ops"), 9),
        ("graph-index", "Graph Index", "/home/alice/work/graph", Some("main"), 8),
        ("hako-files", "Hako Files", "/home/alice/work/hako", Some("feat/picker"), 7),
        ("koe-voice", "Koe Voice", "/home/alice/work/koe", Some("main"), 6),
        ("media-pipe", "Media Pipeline", "/home/alice/work/media", Some("dev"), 5),
        ("quest-tracker", "Quest Tracker", "/home/alice/work/quest-tracker", Some("main"), 4),
        ("sekka-os", "Sekka OS", "/home/alice/work/sekka", Some("codex/tasuke"), 3),
        ("tasuke-agent", "Tasuke Agent", "/home/alice/work/tasuke", Some("main"), 2),
        ("wow-quest-pilot", "WoW Quest Pilot", "/home/alice/work/wow-quest-pilot", Some("main"), 1),
    ];
    for (id, name, path, branch, hours_ago) in specs {
        app.projects.push(ProjectItem {
            id: id.into(),
            name: name.into(),
            paths: vec![ProjectPathItem {
                path: path.into(),
                exists: true,
                git_branch: branch.map(str::to_owned),
            }],
            description: format!("{name} workspace"),
            last_used: now - hours_ago * 3_600_000,
        });
    }

    let mut h = Harness::with(app, Appearance::default(), false);
    let w = h.window();
    let cid = current(&h);

    // Header stays compact (constant-width trigger, never dumps all 14 project buttons into the bar).
    assert!(h.find_id(w, "project-selector-trigger").is_some());
    assert!(h.texts(w).iter().any(|t| t == "No project"), "{:?}", h.texts(w));
    assert!(!h.texts(w).iter().any(|t| t == "Alpha API"), "inactive projects stay inside the popover");

    // Initial MRU order puts the most recently used project first.
    let mru_initial: Vec<String> = h.program().projects_mru("").into_iter().map(|p| p.id.clone()).collect();
    assert_eq!(mru_initial.len(), 14);
    assert_eq!(mru_initial[0], "wow-quest-pilot");
    assert_eq!(mru_initial[1], "tasuke-agent");
    assert_eq!(mru_initial[13], "alpha-api");

    // Opening the picker auto-focuses the filter input and shows the floating list.
    h.send(Msg::ProjectPickerOpen(ProjectPickerTarget::Conversation(cid)));
    assert_eq!(h.focused_name(w).as_deref(), Some("project-picker-search"));
    assert!(h.texts(w).iter().any(|t| t == "PROJECTS"), "{:?}", h.texts(w));

    // Typing filters live by name and ranks prefix/word matches cleanly in MRU order.
    h.send(Msg::ProjectPickerQuery("alpha".into()));
    let filtered: Vec<String> = h.program().projects_mru("alpha").into_iter().map(|p| p.id.clone()).collect();
    assert_eq!(filtered, vec!["alpha-api"]);
    assert!(h.texts(w).iter().any(|t| t == "Alpha API"), "{:?}", h.texts(w));
    assert!(h.texts(w).iter().any(|t| t == "1 of 14 projects"), "{:?}", h.texts(w));

    // Pressing Return selects the top matching project, closes the picker, and floats Alpha API to #1 in MRU!
    h.send(Msg::ProjectPickerSubmit);
    assert!(h.program().project_picker.is_none());
    assert_eq!(h.program().conversation(cid).unwrap().project.as_deref(), Some("alpha-api"));
    let mru_after: Vec<String> = h.program().projects_mru("").into_iter().map(|p| p.id.clone()).collect();
    assert_eq!(mru_after[0], "alpha-api");
    assert_eq!(mru_after[1], "wow-quest-pilot");
    assert!(h.texts(w).iter().any(|t| t == "Alpha API"), "trigger updates to active project");

    // Multi-match query preserves MRU ordering among matching projects (`quest` -> WoW Quest Pilot before Quest Tracker,
    // wait: Quest Tracker starts with `quest` so prefix tier 1 beats word-start tier 2; let's verify exact ranking!).
    let quest_hits: Vec<String> = h.program().projects_mru("quest").into_iter().map(|p| p.id.clone()).collect();
    assert_eq!(quest_hits, vec!["quest-tracker", "wow-quest-pilot"]);

    // Escape closes the picker when query is empty (and clears query first when non-empty).
    h.send(Msg::ProjectPickerOpen(ProjectPickerTarget::Conversation(cid)));
    h.send(Msg::ProjectPickerQuery("sek".into()));
    h.key(w, aizome_kit::sidestep_ui::Key::Named(aizome_kit::sidestep_ui::NamedKey::Escape), aizome_kit::sidestep_ui::Modifiers::NONE);
    assert!(h.program().project_picker.is_some());
    assert_eq!(h.program().project_picker.as_ref().unwrap().query, "");
    h.key(w, aizome_kit::sidestep_ui::Key::Named(aizome_kit::sidestep_ui::NamedKey::Escape), aizome_kit::sidestep_ui::Modifiers::NONE);
    assert!(h.program().project_picker.is_none());

    // Detaching via typing "none" + Enter clears the conversation project cleanly.
    h.send(Msg::ProjectPickerOpen(ProjectPickerTarget::Conversation(cid)));
    h.send(Msg::ProjectPickerQuery("none".into()));
    h.send(Msg::ProjectPickerSubmit);
    assert_eq!(h.program().conversation(cid).unwrap().project, None);

    // Memory page uses the same scalable picker for both draft target and filter scope.
    h.send(Msg::Show(Page::Memory));
    assert!(h.find_id(w, "memory-draft-project-trigger").is_some());
    assert!(h.find_id(w, "memory-filter-project-trigger").is_some());
    h.send(Msg::ProjectPickerOpen(ProjectPickerTarget::MemoryDraft));
    h.send(Msg::ProjectPickerQuery("sekka".into()));
    h.send(Msg::ProjectPickerSubmit);
    assert_eq!(h.program().memory_draft_project.as_deref(), Some("sekka-os"));
    assert_eq!(h.program().projects_mru("")[0].id, "sekka-os");

    // Projects page also filters cards by name in MRU order.
    h.send(Msg::Show(Page::Projects));
    h.send(Msg::ProjectListFilter("hako".into()));
    assert!(h.texts(w).iter().any(|t| t == "Hako Files"), "{:?}", h.texts(w));
    assert!(h.texts(w).iter().any(|t| t == "1 of 14 projects"), "{:?}", h.texts(w));
    assert!(!h.texts(w).iter().any(|t| t == "Alpha API"), "{:?}", h.texts(w));
}

#[test]
fn voice_openai_shows_openai_voices_and_surfaces_missing_api_key() {
    use tasuke_models::CloudProvider;
    use tasuke_window::app::Account;

    let mut app = Tasuke::fixture("voice").expect("voice fixture");
    app.models.set_account(
        CloudProvider::OpenAi,
        Account::Subscription { label: "alice@example.com".into(), plan_usage: true, api_key_hint: None },
    );
    let mut h = Harness::with(app, Appearance::default(), false);
    let w = h.window();

    // Default Auto (Kokoro) shows Kokoro voice picker.
    assert!(h.texts(w).iter().any(|t| t == "Kokoro voice"), "{:?}", h.texts(w));

    // Switching across the 4 new local TTS engines updates the voice picker and selection.
    h.send(Msg::VoiceTtsBackend(2));
    assert!(h.texts(w).iter().any(|t| t == "Pocket voice"), "{:?}", h.texts(w));
    h.send(Msg::VoicePocketSpeaker("alba".into()));
    assert_eq!(h.program().voice.pocket_voice, "alba");

    h.send(Msg::VoiceTtsBackend(3));
    assert!(h.texts(w).iter().any(|t| t == "Phonon voice"), "{:?}", h.texts(w));
    h.send(Msg::VoicePhononSpeaker("Easton".into()));
    assert_eq!(h.program().voice.phonon_voice, "Easton");

    h.send(Msg::VoiceTtsBackend(4));
    assert!(h.texts(w).iter().any(|t| t == "Qwen3 voice"), "{:?}", h.texts(w));
    h.send(Msg::VoiceQwen3Speaker("serena".into()));
    assert_eq!(h.program().voice.qwen3_voice, "serena");

    h.send(Msg::VoiceTtsBackend(5));
    assert!(h.texts(w).iter().any(|t| t == "Chatterbox voice"), "{:?}", h.texts(w));
    h.send(Msg::VoiceChatterboxSpeaker("trevor".into()));
    assert_eq!(h.program().voice.chatterbox_voice, "trevor");

    // Switching Speech engine to OpenAI switches to OpenAI voices and warns that
    // ChatGPT subscription alone cannot call /v1/audio/speech.
    h.send(Msg::VoiceTtsBackend(6));
    assert!(h.texts(w).iter().any(|t| t == "OpenAI voice"), "{:?}", h.texts(w));
    assert!(!h.texts(w).iter().any(|t| t == "Kokoro voice"), "{:?}", h.texts(w));
    assert!(
        h.texts(w).iter().any(|t| t.contains("ChatGPT subscription sign-in covers GPT chat models only")),
        "{:?}",
        h.texts(w)
    );
    assert!(h.find_id(w, "voice-add-openai-key").is_some());

    // Picking an OpenAI voice updates openai_voice (not kokoro_voice).
    h.send(Msg::VoiceOpenAiSpeaker("coral".into()));
    assert_eq!(h.program().voice.openai_voice, "coral");
    assert_eq!(h.program().voice.kokoro_voice, "af_heart");

    // Clicking Test Voice without an API key flags an error notice instead of succeeding silently.
    h.send(Msg::VoiceSpeakTest);
    assert!(h.program().voice.notice_is_error);
    assert!(
        h.program().voice.notice.as_deref().unwrap_or("").contains("OpenAI Platform API key"),
        "{:?}",
        h.program().voice.notice
    );

    // Once an OpenAI API key is connected alongside ChatGPT subscription, the warning clears,
    // the ChatGPT subscription remains active, and previewing reports the selected OpenAI voice.
    h.send(Msg::VoiceConnectOpenAiKey);
    assert!(h.program().connect.is_some());
    h.send(Msg::ConnectKey("sk-test-openai-key-1234".into()));
    h.send(Msg::ConnectCheck);
    h.settle(Duration::from_secs(2), |t| {
        matches!(t.models.account(CloudProvider::OpenAi), Account::Subscription { api_key_hint: Some(_), .. })
    });
    assert!(
        matches!(
            h.program().models.account(CloudProvider::OpenAi),
            Account::Subscription { plan_usage: true, api_key_hint: Some(_), .. }
        ),
        "ChatGPT subscription must remain active when adding an OpenAI API key"
    );
    assert!(h.find_id(w, "voice-add-openai-key").is_none());
    h.send(Msg::VoiceSpeakTest);
    assert!(!h.program().voice.notice_is_error);
    assert!(h.program().voice.notice_in_speech);
    assert_eq!(h.program().voice.notice.as_deref(), Some("Previewing with Coral."));
    assert!(h.find_id(w, "voice-speech-notice").is_some());
    assert!(h.find_id(w, "voice-page-notice").is_none());

    // Page-level notices render in the sticky top bar outside the scroll region and can be dismissed.
    h.send(Msg::VoiceSaveConfig);
    assert!(!h.program().voice.notice_in_speech);
    assert!(h.find_id(w, "voice-page-notice").is_some());
    assert!(h.find_id(w, "voice-speech-notice").is_none());
    h.send(Msg::VoiceDismissNotice);
    assert!(h.program().voice.notice.is_none());
    assert!(h.find_id(w, "voice-page-notice").is_none());
}

#[test]
fn round1_review_safety_and_ux_invariants() {
    use aizome_kit::sidestep_ui::{Key, Modifiers, NamedKey};
    use tasuke_models::CloudProvider;
    use tasuke_window::app::{Account, Note, PickFolderTarget, ProjectPickerTarget, VoiceStatus};
    use tasuke_window::shortcuts::ShortcutAction;

    // 1. Memory @project / #tag token search + Forget Undo.
    let mut app = Tasuke::fixture("home").expect("home fixture");
    app.notes.push(Note {
        id: "n-quest".into(),
        text: "Stockades addon tracks quests".into(),
        created: app.now(),
        category: "addon".into(),
        tags: vec!["lua".into(), "wow".into()],
        pinned: false,
        global: false,
        projects: vec!["wow-quest-pilot".into()],
        sessions: Vec::new(),
    });
    let mut h = Harness::with(app, Appearance::default(), false);
    let w = h.window();
    h.send(Msg::Show(Page::Memory));
    h.send(Msg::MemorySearch("@wow-quest-pilot #lua".into()));
    assert!(h.texts(w).iter().any(|t| t.contains("Stockades addon")), "{:?}", h.texts(w));
    h.send(Msg::MemorySearch("@sekka #lua".into()));
    assert!(h.texts(w).iter().any(|t| t == "No notes match that search."), "{:?}", h.texts(w));
    h.send(Msg::MemorySearch(String::new()));
    let before = h.program().notes.len();
    h.send(Msg::Forget("n-quest".into()));
    assert_eq!(h.program().notes.len(), before - 1);
    assert!(h.program().memory_undo.is_some());
    h.send(Msg::MemoryUndo);
    assert_eq!(h.program().notes.len(), before);
    assert!(h.program().memory_undo.is_none());

    // 2. Project duplicate slug rejected while keeping editor + draft intact; delete requires confirm.
    h.send(Msg::Show(Page::Projects));
    h.send(Msg::ProjectPickFolders(PickFolderTarget::Draft));
    h.send(Msg::ProjectDraftName("WoW Quest Pilot".into()));
    h.send(Msg::ProjectDraftDesc("First desc".into()));
    h.send(Msg::ProjectCreate);
    assert_eq!(h.program().projects.len(), 1);
    h.send(Msg::ProjectOpenNew);
    h.send(Msg::ProjectDraftName("wow quest pilot".into()));
    h.send(Msg::ProjectDraftDesc("Duplicate attempt".into()));
    h.send(Msg::ProjectCreate);
    assert!(h.program().project_editor_open, "editor must stay open on duplicate error");
    assert_eq!(h.program().project_draft_desc, "Duplicate attempt");
    assert_eq!(h.program().projects[0].description, "First desc");
    h.send(Msg::ProjectCancelEdit);

    h.send(Msg::ProjectDelete("wow-quest-pilot".into()));
    assert_eq!(h.program().project_pending_delete.as_deref(), Some("wow-quest-pilot"));
    assert_eq!(h.program().projects.len(), 1, "project must not be deleted before confirm");
    h.send(Msg::ProjectDeleteCancel);
    assert!(h.program().project_pending_delete.is_none());
    assert_eq!(h.program().projects.len(), 1);
    h.send(Msg::ProjectDelete("wow-quest-pilot".into()));
    h.send(Msg::ProjectDeleteConfirm("wow-quest-pilot".into()));
    assert!(h.program().projects.is_empty());

    // 3. Global defaults in Tools do NOT mutate existing conversations.
    let existing = h.program().recent()[0].id;
    assert!(!h.program().conversation(existing).unwrap().auto_approve);
    assert!(!h.program().conversation(existing).unwrap().clipboard);
    h.send(Msg::ToolsSetDefaultAutoApprove(true));
    h.send(Msg::ToolsSetDefaultClipboard(true));
    assert!(!h.program().conversation(existing).unwrap().auto_approve);
    assert!(!h.program().conversation(existing).unwrap().clipboard);
    // New conversation inherits the new defaults.
    h.send(Msg::NewConversation);
    let Page::Conversation(fresh) = h.program().page else { panic!("expected conversation") };
    if fresh != existing {
        // Fixture "home" already had a blank conversation, so start a project conversation to verify fresh defaults.
        h.send(Msg::NewProjectConversation("fresh".into()));
        let Page::Conversation(brand_new) = h.program().page else { panic!() };
        assert!(h.program().conversation(brand_new).unwrap().auto_approve);
        assert!(h.program().conversation(brand_new).unwrap().clipboard);
    }

    // 4. Voice tts_error stays separate from notice and respects dismissal across 5s polls.
    let mut voice_app = Tasuke::fixture("voice").expect("voice fixture");
    voice_app.models.set_account(
        CloudProvider::OpenAi,
        Account::Subscription {
            label: "alice@example.com".into(),
            plan_usage: true,
            api_key_hint: Some("sk-…1234".into()),
        },
    );
    let mut vh = Harness::with(voice_app, Appearance::default(), false);
    let vw = vh.window();
    vh.send(Msg::VoiceSaveConfig);
    assert_eq!(vh.program().voice.notice.as_deref(), Some("Saved voice settings."));
    let status_with_err = VoiceStatus {
        daemon_running: true,
        tts_error: Some("Kokoro synthesis failed".into()),
        ..VoiceStatus::default()
    };
    vh.send(Msg::VoiceStatusPolled(Box::new(status_with_err.clone())));
    assert_eq!(vh.program().voice.notice.as_deref(), Some("Saved voice settings."), "poll must not overwrite notice");
    assert_eq!(vh.program().voice.tts_error.as_deref(), Some("Kokoro synthesis failed"));
    vh.send(Msg::VoiceDismissTtsError);
    assert!(vh.program().voice.tts_error.is_none());
    vh.send(Msg::VoiceStatusPolled(Box::new(status_with_err)));
    assert!(vh.program().voice.tts_error.is_none(), "dismissed tts_error must stay dismissed on repeat poll");

    // 5. Shortcut recorder rejects Shift+T and bare F1; notice flags reset cleanly.
    vh.send(Msg::VoiceRecordShortcut(ShortcutAction::PushToTalk));
    vh.key(vw, Key::Character("t".into()), Modifiers::SHIFT);
    assert!(vh.program().voice.notice_is_error);
    assert!(!vh.program().voice.notice_in_speech);
    vh.key(vw, Key::Named(NamedKey::F(1)), Modifiers::NONE);
    assert!(vh.program().voice.notice_is_error);
    vh.key(vw, Key::Named(NamedKey::F(13)), Modifiers::NONE);
    assert!(!vh.program().voice.notice_is_error);
    assert_eq!(vh.program().voice.shortcuts.push_to_talk.as_deref(), Some("F13"));

    // 6. Empty wake phrases rejected on Save.
    vh.send(Msg::VoiceWakePhrases(" ,  ".into()));
    vh.send(Msg::VoiceSaveConfig);
    assert!(vh.program().voice.notice_is_error);
    assert_eq!(vh.program().voice.notice.as_deref(), Some("Enter at least one wake phrase."));

    // 7. ChatGPT Sign out preserves separate OpenAI API key; RemoveApiKey removes only the key.
    vh.send(Msg::RemoveApiKey(CloudProvider::OpenAi));
    assert!(matches!(
        vh.program().models.account(CloudProvider::OpenAi),
        Account::Subscription { api_key_hint: None, .. }
    ));
    vh.program_mut().models.set_account(
        CloudProvider::OpenAi,
        Account::Subscription {
            label: "alice@example.com".into(),
            plan_usage: true,
            api_key_hint: Some("sk-…9999".into()),
        },
    );
    vh.send(Msg::Disconnect(CloudProvider::OpenAi));
    assert!(matches!(
        vh.program().models.account(CloudProvider::OpenAi),
        Account::Connected { hint, from_env: false } if hint == "sk-…9999"
    ));

    // 8. Project picker MemoryFilter does not mutate recency; arrow navigation moves highlighted index.
    vh.program_mut().projects.push(tasuke_window::app::ProjectItem {
        id: "older".into(),
        name: "Older".into(),
        paths: Vec::new(),
        description: String::new(),
        last_used: 100,
    });
    vh.program_mut().projects.push(tasuke_window::app::ProjectItem {
        id: "newer".into(),
        name: "Newer".into(),
        paths: Vec::new(),
        description: String::new(),
        last_used: 200,
    });
    vh.send(Msg::ProjectPickerOpen(ProjectPickerTarget::MemoryFilter));
    vh.send(Msg::ProjectPickerMove(1));
    assert_eq!(vh.program().project_picker.as_ref().unwrap().highlighted, 1);
    vh.send(Msg::ProjectPickerSelect(Some("older".into())));
    assert_eq!(vh.program().projects.iter().find(|p| p.id == "older").unwrap().last_used, 100);
}

#[test]
fn round2_review_daemon_disconnect_picker_memory_and_voice_invariants() {
    use tasuke_models::CloudProvider;
    use tasuke_window::app::{Note, ProjectItem, ProjectPickerTarget, SnapshotItem};

    // 1. Daemon disconnect / Stop Service unsticks a conversation with an active daemon turn.
    let mut app = Tasuke::fixture("voice").expect("voice fixture");
    let cid = app.recent()[0].id;
    {
        let c = app.conversation_mut(cid).unwrap();
        c.turn = None;
        c.daemon_running = true;
        c.transcript.busy = true;
    }
    assert!(app.conversation(cid).unwrap().is_busy());
    let mut h = Harness::with(app, Appearance::default(), false);
    let w = h.window();
    h.send(Msg::DaemonDisconnected);
    assert!(!h.program().voice.daemon_running);
    assert!(!h.program().conversation(cid).unwrap().is_busy(), "conversation must not stay stuck busy");
    assert!(!h.program().conversation(cid).unwrap().transcript.busy);

    // 2. Project picker: typing "a" in MemoryFilter highlights the exact row Enter selects!
    h.program_mut().projects.push(ProjectItem {
        id: "alpha-api".into(),
        name: "Alpha API".into(),
        paths: Vec::new(),
        description: String::new(),
        last_used: 300,
    });
    h.send(Msg::Show(Page::Memory));
    h.send(Msg::ProjectPickerOpen(ProjectPickerTarget::MemoryFilter));
    h.send(Msg::ProjectPickerQuery("a".into()));
    {
        let picker = h.program().project_picker.as_ref().unwrap();
        let choices = h.program().picker_choices(picker);
        let hi = picker.highlighted;
        assert_eq!(
            choices[hi].1.as_deref(),
            Some("alpha-api"),
            "highlighted row must match the first matching project so visual highlight == Enter"
        );
    }
    // Moving up lands on "Global only" (Some("global")); Enter selects the exact highlighted row!
    h.send(Msg::ProjectPickerMove(-1));
    {
        let picker = h.program().project_picker.as_ref().unwrap();
        let choices = h.program().picker_choices(picker);
        assert_eq!(choices[picker.highlighted].1.as_deref(), Some("global"));
    }
    h.send(Msg::ProjectPickerSubmit);
    assert_eq!(h.program().memory_scope_filter.as_deref(), Some("global"));
    h.send(Msg::MemoryScopeFilter(None));

    // 3. Memory search: "o" does NOT match every global note (exact token only for "global"/"scoped").
    let now = h.program().now();
    h.program_mut().notes.clear();
    h.program_mut().notes.push(Note {
        id: "n-plain".into(),
        text: "Rust desk setup".into(),
        created: now,
        category: "gear".into(),
        tags: Vec::new(),
        pinned: false,
        global: true,
        projects: Vec::new(),
        sessions: Vec::new(),
    });
    h.send(Msg::MemorySearch("o".into()));
    assert!(
        h.texts(w).iter().any(|t| t == "No notes match that search."),
        "'o' must not substring-match 'global': {:?}",
        h.texts(w)
    );
    h.send(Msg::MemorySearch("global".into()));
    assert!(h.texts(w).iter().any(|t| t.contains("Rust desk setup")));
    h.send(Msg::MemorySearch(String::new()));

    // 4. Snapshot restore requires explicit inline confirmation.
    let now = h.program().now();
    h.program_mut().snapshots.push(SnapshotItem {
        filename: "daily-2026-12-07.db".into(),
        tier: "daily".into(),
        created: now,
        label: None,
        bytes: 4096,
    });
    h.send(Msg::MemoryRequestRestoreSnapshot("daily-2026-12-07.db".into()));
    assert_eq!(h.program().memory_confirm_restore.as_deref(), Some("daily-2026-12-07.db"));
    assert!(h.texts(w).iter().any(|t| t == "Confirm restore"), "{:?}", h.texts(w));
    h.send(Msg::MemoryCancelRestoreSnapshot);
    assert!(h.program().memory_confirm_restore.is_none());

    // 5. ChatGPT OAuth auth URL surfaces Open & Copy buttons while waiting for browser.
    h.send(Msg::Connect(CloudProvider::OpenAi, None));
    h.send(Msg::ConnectChatGpt(false));
    h.send(Msg::ConnectAuthUrl("https://auth.openai.com/oauth/authorize?state=xyz".into()));
    let sheet = h.program().connect.as_ref().unwrap().sheet;
    assert!(h.find_id(sheet, "connect-chatgpt-open").is_some());
    assert!(h.find_id(sheet, "connect-chatgpt-copy").is_some());
    h.send(Msg::ConnectClose);

    // 6. Half-typed wake phrases stay isolated from wake_phrases_saved until Apply (VoiceSaveConfig).
    h.send(Msg::Show(Page::Voice));
    let saved_before = h.program().voice.wake_phrases_saved.clone();
    h.send(Msg::VoiceWakePhrases("half typed".into()));
    h.send(Msg::VoiceBargeIn(false));
    assert_eq!(h.program().voice.wake_phrases_saved, saved_before);
    h.send(Msg::VoiceSaveConfig);
    assert_eq!(h.program().voice.wake_phrases_saved, "half typed");

    // 7. Speaking pace hidden when Muted, and Auto mode shows Pocket voice picker when active_tts is Pocket.
    h.send(Msg::VoiceTtsBackend(8));
    assert!(!h.texts(w).iter().any(|t| t == "Speaking pace"), "{:?}", h.texts(w));
    h.program_mut().voice.daemon_running = true;
    h.program_mut().voice.active_tts = "Pocket TTS (CPU)".into();
    h.send(Msg::VoiceTtsBackend(0));
    assert!(h.texts(w).iter().any(|t| t == "Pocket voice"), "{:?}", h.texts(w));

    // 8. Tools reset preserves clipboard_default (matching `tasuke tools reset` CLI).
    h.send(Msg::ToolsSetDefaultClipboard(true));
    h.send(Msg::ToolsSetDefaultAutoApprove(true));
    h.send(Msg::ToolsRequestReset);
    h.send(Msg::ToolsConfirmReset);
    assert!(!h.program().tools_panel.auto_approve_default);
    assert!(h.program().tools_panel.clipboard_default);
}

#[test]
fn new_conversation_defaults_to_last_used_or_interacted_project() {
    use tasuke_window::app::{ProjectItem, ProjectPathItem};

    let mut app = Tasuke::fixture("home").expect("home fixture");
    let now = app.now();
    app.projects.push(ProjectItem {
        id: "alpha-api".into(),
        name: "Alpha API".into(),
        paths: vec![ProjectPathItem {
            path: "/home/alice/work/alpha-api".into(),
            exists: true,
            git_branch: Some("main".into()),
        }],
        description: "Alpha service".into(),
        last_used: now - 7_200_000,
    });
    app.projects.push(ProjectItem {
        id: "beta-svc".into(),
        name: "Beta Service".into(),
        paths: vec![ProjectPathItem {
            path: "/home/alice/work/beta-svc".into(),
            exists: true,
            git_branch: Some("main".into()),
        }],
        description: "Beta service".into(),
        last_used: now - 3_600_000,
    });
    // Attach an existing sidebar conversation to beta-svc so we can test opening/interacting with it.
    let beta_existing = app.recent()[0].id;
    app.conversation_mut(beta_existing).unwrap().project = Some("beta-svc".into());

    let mut h = Harness::with(app, Appearance::default(), false);
    let w = h.window();

    // 1. Starting a new conversation from a project sets the remembered default for subsequent New Conversations.
    h.send(Msg::NewProjectConversation("alpha-api".into()));
    let alpha_conv = current(&h);
    assert_eq!(h.program().last_project.as_deref(), Some("alpha-api"));
    assert_eq!(h.program().conversation(alpha_conv).unwrap().project.as_deref(), Some("alpha-api"));
    h.send(Msg::Suggest(alpha_conv, "Check alpha status".into()));
    h.advance(Duration::from_secs(20));

    h.send(Msg::NewConversation);
    let blank1 = current(&h);
    assert_ne!(blank1, alpha_conv);
    assert_eq!(h.program().conversation(blank1).unwrap().project.as_deref(), Some("alpha-api"));
    assert!(h.texts(w).iter().any(|t| t == "Alpha API"), "{:?}", h.texts(w));

    // 2. Interacting with (opening) an existing conversation in beta-svc switches the remembered default,
    //    and clicking New Conversation refreshes the untouched blank conversation to beta-svc.
    h.send(Msg::Show(Page::Conversation(beta_existing)));
    assert_eq!(h.program().last_project.as_deref(), Some("beta-svc"));
    h.send(Msg::NewConversation);
    let blank2 = current(&h);
    assert_eq!(blank2, blank1, "untouched empty conversation is reused");
    assert_eq!(h.program().conversation(blank2).unwrap().project.as_deref(), Some("beta-svc"));
    assert!(h.texts(w).iter().any(|t| t == "Beta Service"), "{:?}", h.texts(w));

    // 3. Explicitly detaching the blank conversation to No project does NOT snap back when revisiting New Conversation.
    h.send(Msg::SetConversationProject(blank2, None));
    assert_eq!(h.program().conversation(blank2).unwrap().project, None);
    h.send(Msg::Show(Page::Models));
    h.send(Msg::NewConversation);
    assert_eq!(current(&h), blank2);
    assert_eq!(h.program().conversation(blank2).unwrap().project, None);
    assert!(h.texts(w).iter().any(|t| t == "No project"), "{:?}", h.texts(w));

    // 4. Sending that one-off No-project chat leaves beta-svc remembered for the next brand-new conversation.
    h.send(Msg::Suggest(blank2, "Quick general question".into()));
    h.advance(Duration::from_secs(20));
    h.send(Msg::NewConversation);
    let blank3 = current(&h);
    assert_ne!(blank3, blank2);
    assert_eq!(h.program().conversation(blank3).unwrap().project.as_deref(), Some("beta-svc"));

    // 5. Picking alpha-api on a conversation updates the default, and an in-progress draft keeps its own project
    //    even if the user peeks at a beta-svc conversation before returning via New Conversation.
    h.send(Msg::SetConversationProject(blank3, Some("alpha-api".into())));
    assert_eq!(h.program().last_project.as_deref(), Some("alpha-api"));
    h.type_text(w, "Draft question for alpha");
    assert!(!h.program().conversation(blank3).unwrap().draft.text().trim().is_empty());
    h.send(Msg::Show(Page::Conversation(beta_existing)));
    assert_eq!(h.program().last_project.as_deref(), Some("beta-svc"));
    h.send(Msg::NewConversation);
    assert_eq!(current(&h), blank3);
    assert_eq!(
        h.program().conversation(blank3).unwrap().project.as_deref(),
        Some("alpha-api"),
        "non-empty draft must keep its project"
    );

    // 6. Deleting the remembered project clears last_project so a subsequent new conversation starts unassigned.
    h.send(Msg::Send(blank3));
    h.advance(Duration::from_secs(20));
    h.send(Msg::Show(Page::Conversation(beta_existing)));
    assert_eq!(h.program().last_project.as_deref(), Some("beta-svc"));
    h.send(Msg::ProjectDeleteConfirm("beta-svc".into()));
    assert_eq!(h.program().last_project, None);
    h.send(Msg::NewConversation);
    let blank4 = current(&h);
    assert_eq!(h.program().conversation(blank4).unwrap().project, None);
}

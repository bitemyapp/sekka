//! The window driven as a person would: a suggestion sent and played
//! from its script, a card answered, a turn stopped, pages switched with
//! each conversation's draft kept.

use std::time::Duration;

use aizome_kit::testing::Harness;
use aizome_kit::theme::Appearance;
use tasuke_models::CloudProvider;
use tasuke_window::agent::Decision;
use tasuke_window::app::{Account, Msg, Page, Tasuke};
use tasuke_window::memory::{Act, Kept};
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
fn finished_background_reply_stays_in_place_when_opened() {
    let mut h = harness("home");
    let w = h.window();
    let id = current(&h);
    h.send(Msg::Suggest(id, "Background reply".into()));
    h.send(Msg::NewConversation);
    h.advance(Duration::from_secs(20));
    let texts_before = h.texts(w);
    assert!(!texts_before.iter().any(|t| t.eq_ignore_ascii_case("Complete")));
    assert!(!texts_before.iter().any(|t| t.eq_ignore_ascii_case("Recent")));
    assert!(h.program().conversation(id).unwrap().unseen_reply);
    let pos_before = texts_before.iter().position(|t| t == "Background reply").expect("in sidebar");

    assert!(h.click_text(w, "Background reply"));
    assert_eq!(current(&h), id);
    assert!(!h.program().conversation(id).unwrap().unseen_reply);

    // Opening the thread clears its unread badge without jumping it elsewhere in the list.
    let texts_after = h.texts(w);
    let pos_after = texts_after.iter().position(|t| t == "Background reply").expect("still in sidebar");
    assert_eq!(pos_before, pos_after);
}

#[test]
fn composer_permissions_stick_across_new_conversations() {
    let mut h = harness("home");
    let first = current(&h);
    // Select Bypass (3) and enable Clipboard on the active conversation.
    h.send(Msg::CommandMode(first, 3));
    h.send(Msg::Clipboard(first, true));
    // Start a turn so `first` is no longer empty, then open a new conversation.
    h.send(Msg::Suggest(first, "Check my config".into()));
    h.send(Msg::NewConversation);
    let second = current(&h);
    assert_ne!(first, second);
    let c2 = h.program().conversation(second).unwrap();
    assert!(c2.act);
    assert_eq!(c2.permission_mode, tasuke_models::PermissionMode::Bypass);
    assert!(c2.clipboard);

    // Toggling Clipboard inside an older Manual conversation updates Clipboard
    // without clobbering the remembered Bypass mode for future chats.
    let older = h
        .program()
        .recent()
        .into_iter()
        .find(|c| c.id != first && c.id != second && c.permission_mode == tasuke_models::PermissionMode::Manual)
        .map(|c| c.id);
    if let Some(old_id) = older {
        h.send(Msg::Clipboard(old_id, false));
        h.send(Msg::NewConversation);
        let third = current(&h);
        let c3 = h.program().conversation(third).unwrap();
        assert_eq!(c3.permission_mode, tasuke_models::PermissionMode::Bypass);
        assert!(!c3.clipboard);
    }
}

#[test]
fn composer_shift_return_continues_numbered_lists_and_undoes_in_one_step() {
    use aizome_kit::sidestep_ui::{Modifiers, NamedKey};

    let mut h = harness("home");
    let w = h.window();
    let id = current(&h);
    let field = h.find_id(w, "composer").expect("the composer");
    h.click(w, field.center());
    h.type_text(w, "1. first");
    h.named(w, NamedKey::Enter, Modifiers::SHIFT);
    h.type_text(w, "second");
    assert_eq!(h.program().conversation(id).unwrap().draft.text(), "1. first\n2. second");

    // Empty item exits the list.
    h.named(w, NamedKey::Enter, Modifiers::SHIFT);
    assert_eq!(h.program().conversation(id).unwrap().draft.text(), "1. first\n2. second\n3. ");
    h.named(w, NamedKey::Enter, Modifiers::SHIFT);
    assert_eq!(h.program().conversation(id).unwrap().draft.text(), "1. first\n2. second\n");

    // Single undo restores the `3. ` marker.
    h.command(w, 'z');
    assert_eq!(h.program().conversation(id).unwrap().draft.text(), "1. first\n2. second\n3. ");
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
fn a_thin_laptop_is_shown_accounts_and_not_told_to_download() {
    let mut h = harness("first-run-laptop");
    let w = h.window();
    let texts = h.texts(w);
    assert!(texts.iter().any(|t| t == "Sign in with ChatGPT"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Claude"), "{texts:?}");
    assert!(!texts.iter().any(|t| t.starts_with("Download")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("slow, and hard on the battery")), "{texts:?}");
    // Running one here is still a press away, after the accounts.
    assert!(h.click_text(w, "See the models"));
    assert!(h.program().first_run.is_none());
    assert_eq!(h.program().page, Page::Models);
    let texts = h.texts(w);
    assert!(texts.iter().any(|t| t.contains("slow, and hard on the battery")), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Best of these"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Download"), "{texts:?}");
    assert!(!texts.iter().any(|t| t.eq_ignore_ascii_case("Recommended")), "{texts:?}");
    h.send(Msg::BrowseModels(None));
    let texts = h.texts(w);
    for company in ["OpenAI", "Anthropic", "Google"] {
        assert!(texts.iter().any(|t| t.contains(company)), "missing {company} in {texts:?}");
    }
}

#[test]
fn signing_in_with_chatgpt_on_the_first_page_ends_in_a_conversation() {
    for name in ["first-run", "first-run-laptop"] {
        let mut h = harness(name);
        let w = h.window();
        assert!(h.click_text(w, "Sign in with ChatGPT"), "{name}");
        let sheet = h.program().connect.as_ref().expect("the sheet says what it waits for").sheet;
        let texts = h.texts(sheet);
        assert!(!texts.iter().any(|t| t == "Paste it here."), "one thing at a time: {texts:?}");
        assert!(h.settle(Duration::from_secs(5), |t| t.first_run.is_none()), "{name}");
        assert!(matches!(h.program().page, Page::Conversation(_)));
        assert_eq!(h.program().models.cloud.as_ref().map(|r| r.id.as_str()), Some("gpt-6.1-terra"));
    }
}

#[test]
fn an_account_connected_before_only_needs_using() {
    let mut h = harness("first-run-laptop");
    let w = h.window();
    h.program_mut()
        .models
        .set_account(CloudProvider::Anthropic, Account::Connected { hint: "sk-ant-…7a3f".into(), from_env: true });
    h.send(Msg::Tick);
    assert!(h.click_text(w, "Use Claude"), "{:?}", h.texts(w));
    assert!(h.program().first_run.is_none() && h.program().connect.is_none());
    assert_eq!(h.program().models.cloud.as_ref().map(|r| r.provider), Some(CloudProvider::Anthropic));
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
    assert!(texts.iter().any(|t| t.starts_with("Worked · 12 steps")), "{texts:?}");
    let Some(Body::Answer(a)) = c.transcript.items.last().map(|i| &i.body) else { panic!() };
    let lines: Vec<&str> = a.text.lines().filter(|l| !l.is_empty()).collect();
    assert_eq!(lines[0], "Two things need attention.");
    assert!(lines[1].starts_with('✕') && lines[2].starts_with('⚠') && lines[3].starts_with('✓'));
    assert!(lines.iter().filter(|l| l.starts_with(char::is_numeric)).count() <= 3, "at most three fixes");
}

#[test]
fn tools_follow_sign_in_without_overwriting_image_preferences() {
    use tasuke_models::{CloudModelRef, CloudProvider};
    use tasuke_window::app::Account;

    let mut h = harness("home");
    let w = h.window();
    let provider = CloudProvider::OpenAi;
    h.program_mut().models.cloud = Some(CloudModelRef { provider, id: "gpt-6.3-astra".into() });
    h.program_mut().models.set_account(
        provider,
        Account::Subscription { label: "ChatGPT".into(), plan_usage: true, api_key_hint: Some("key".into()) },
    );
    h.program_mut().tools_panel.config.openai.image_generation = true;
    h.send(Msg::Show(Page::Tools));
    assert!(h.find_id(w, "tool-openai-web_search").is_some());
    assert!(h.find_id(w, "tool-openai-image_generation").is_none());
    assert!(h.texts(w).iter().any(|t| t.contains("Image generation will turn back on")));
    h.send(Msg::ToolsToggleOpenAi("web_search", false));
    h.send(Msg::Accounts(vec![(provider, Account::Connected { hint: "key".into(), from_env: false })]));
    assert!(h.find_id(w, "tool-openai-image_generation").is_some());
    assert!(h.program().tools_panel.config.openai.image_generation);
    assert!(!h.program().tools_panel.config.openai.web_search);
}

#[test]
fn voice_and_memory_pages_expose_jarvis_controls() {
    let mut h = harness("voice");
    let w = h.window();
    assert!(h.texts(w).iter().any(|t| t == "Talk to Tasuke"), "{:?}", h.texts(w));
    assert!(h.texts(w).iter().any(|t| t == "Speaks with"), "{:?}", h.texts(w));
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
    h.key(
        w,
        aizome_kit::sidestep_ui::Key::Named(aizome_kit::sidestep_ui::NamedKey::Pause),
        aizome_kit::sidestep_ui::Modifiers::NONE,
    );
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
    assert!(h.texts(w).iter().any(|t| t == "Voice continues here"), "{:?}", h.texts(w));
    // Reading another conversation leaves the pin untouched on `first`.
    h.send(Msg::Show(Page::Conversation(second)));
    assert!(h.program().is_voice_target(h.program().conversation(first).unwrap()));
    assert!(!h.program().is_voice_target(h.program().conversation(second).unwrap()));
    assert!(h.texts(w).iter().any(|t| t == "Use for voice"), "{:?}", h.texts(w));
    // Window Clipboard changes leave the agent and voice default alone.
    assert!(!h.program().conversation(second).unwrap().clipboard);
    h.send(Msg::Clipboard(second, true));
    assert!(h.program().conversation(second).unwrap().clipboard);
    assert!(!h.program().tools_panel.clipboard_default);
    h.send(Msg::PermissionsOpen(second));
    assert!(h.find_id(w, "permission-clipboard").is_some());
    h.send(Msg::ComposerPanelClose);
    // Unified CommandMode switch updates act, auto_approve, and permission_mode cleanly.
    h.send(Msg::CommandMode(second, 0));
    assert!(!h.program().conversation(second).unwrap().act);
    assert!(!h.program().conversation(second).unwrap().auto_approve);
    assert_eq!(h.program().conversation(second).unwrap().permission_mode, tasuke_models::PermissionMode::Manual);
    h.send(Msg::CommandMode(second, 2));
    assert!(h.program().conversation(second).unwrap().act);
    assert!(h.program().conversation(second).unwrap().auto_approve);
    assert_eq!(h.program().conversation(second).unwrap().permission_mode, tasuke_models::PermissionMode::Auto);
    h.send(Msg::CommandMode(second, 3));
    assert!(h.program().conversation(second).unwrap().act);
    assert!(h.program().conversation(second).unwrap().auto_approve);
    assert_eq!(h.program().conversation(second).unwrap().permission_mode, tasuke_models::PermissionMode::Bypass);
    h.send(Msg::CommandMode(second, 1));
    assert!(h.program().conversation(second).unwrap().act);
    assert!(!h.program().conversation(second).unwrap().auto_approve);
    assert_eq!(h.program().conversation(second).unwrap().permission_mode, tasuke_models::PermissionMode::Manual);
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
    h.send(Msg::Memory(Act::BackUp));
    assert_eq!(h.program().snapshots.len(), 1);
    // The copies stay folded away until asked for.
    assert!(!h.texts(w).iter().any(|t| t == "The same as now"), "{:?}", h.texts(w));
    h.send(Msg::Fold("backups"));
    assert!(h.texts(w).iter().any(|t| t == "The same as now"), "{:?}", h.texts(w));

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

    // Composer Auto-run toggle + the Permissions page.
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
    assert!(h.texts(w).iter().any(|t| t == "Voice & background permissions"), "{:?}", h.texts(w));
    assert!(h.find_id(w, "tools-permission-mode").is_some(), "expected permission mode segmented control");
    h.send(Msg::ToolsSetDefaultPermissionMode(tasuke_models::PermissionMode::Bypass));
    assert_eq!(h.program().tools_panel.permission_mode_default, tasuke_models::PermissionMode::Bypass);
    assert!(h.program().tools_panel.auto_approve_default);
    h.send(Msg::ToolsSetDefaultPermissionMode(tasuke_models::PermissionMode::Manual));
    assert_eq!(h.program().tools_panel.permission_mode_default, tasuke_models::PermissionMode::Manual);
    assert!(!h.program().tools_panel.auto_approve_default);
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
                git_repo: None,
                git_pr: None,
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
    h.key(
        w,
        aizome_kit::sidestep_ui::Key::Named(aizome_kit::sidestep_ui::NamedKey::Escape),
        aizome_kit::sidestep_ui::Modifiers::NONE,
    );
    assert!(h.program().project_picker.is_some());
    assert_eq!(h.program().project_picker.as_ref().unwrap().query, "");
    h.key(
        w,
        aizome_kit::sidestep_ui::Key::Named(aizome_kit::sidestep_ui::NamedKey::Escape),
        aizome_kit::sidestep_ui::Modifiers::NONE,
    );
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
    assert_eq!(vh.program().voice.notice.as_deref(), Some("It needs at least one wake word."));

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
    use tasuke_window::app::{Note, ProjectItem, ProjectPickerTarget};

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

    // 4. Going back to a backup says what's in it first, and can be undone.
    h.send(Msg::Memory(Act::BackUp));
    let file = h.program().snapshots[0].filename.clone();
    let had = h.program().notes.len();
    h.send(Msg::MemoryDraft("Written after the backup".into()));
    h.send(Msg::MemoryAdd);
    h.send(Msg::Memory(Act::OpenBackup(file.clone())));
    assert_eq!(h.program().page, Page::Backup);
    for words in ["Added since", "Written after the backup"] {
        assert!(h.texts(w).iter().any(|t| t.eq_ignore_ascii_case(words)), "{words}: {:?}", h.texts(w));
    }
    h.send(Msg::Memory(Act::GoBackTo(file)));
    assert_eq!((h.program().page, h.program().notes.len()), (Page::Memory, had));
    h.send(Msg::MemoryUndo);
    assert_eq!(h.program().notes.len(), had + 1);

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

/// First run's way to a cloud account, with the sheet turned to Google: once
/// signed in, its model is Tasuke's and first run is over, so Done leads
/// to a conversation.
#[test]
fn first_run_ends_when_google_is_connected() {
    use tasuke_models::{CloudModelInfo, CloudModelRef, CloudProvider};
    use tasuke_window::app::ModelState;

    let mut h = harness("first-run");
    let w = h.window();
    let google = h.find_id(w, "first-run-google").expect("first-run google").center();
    h.click(w, google);
    h.send(Msg::ConnectProvider(CloudProvider::Google));
    let sheet = h.program().connect.as_ref().unwrap().sheet;
    assert!(h.find_id(sheet, "connect-google-acp").is_some());
    h.send(Msg::ConnectGoogleAcp);
    h.send(Msg::ConnectGoogleAcpDone(Ok((
        "Antigravity ACP Server".into(),
        vec![
            CloudModelInfo { id: "gemini-4-neon-high".into(), name: "Gemini 4 Neon (High)".into(), context: None },
            CloudModelInfo { id: "gemini-4-carbon-high".into(), name: "Gemini 4 Carbon (High)".into(), context: None },
        ],
    ))));
    let neon = CloudModelRef { provider: CloudProvider::Google, id: "gemini-4-neon-high".into() };
    assert_eq!(h.program().models.cloud.as_ref(), Some(&neon));
    assert_eq!(h.program().chip.name, "Gemini 4 Neon (High)");
    assert_eq!(h.program().chip.state, ModelState::Cloud(CloudProvider::Google));
    assert!(
        h.texts(sheet).iter().any(|t| t.starts_with("Tasuke now uses Gemini 4 Neon (High).")),
        "the sheet says so: {:?}",
        h.texts(sheet)
    );
    h.send(Msg::ConnectClose);
    assert!(h.program().connect.is_none());
    assert!(h.program().first_run.is_none(), "first run is over");
    current(&h);
    assert!(!h.texts(w).iter().any(|t| t == "Choose another…"), "{:?}", h.texts(w));
}

/// Looking at Google's side of the sheet doesn't lose that first run is to
/// use what gets connected.
#[test]
fn first_run_still_uses_a_model_after_a_look_at_google() {
    use tasuke_models::CloudProvider;

    let mut h = harness("first-run");
    let w = h.window();
    let google = h.find_id(w, "first-run-google").expect("first-run google").center();
    h.click(w, google);
    for p in [CloudProvider::Google, CloudProvider::OpenAi, CloudProvider::Google, CloudProvider::Anthropic] {
        h.send(Msg::ConnectProvider(p));
        let then_use = h.program().connect.as_ref().unwrap().then_use.clone();
        assert_eq!(then_use.map(|r| r.provider), Some(p));
    }
}

/// Connected from Models, Google starts collapsed with a concise ACP status,
/// expands on toggle to list its models, and keeps the model in use.
#[test]
fn google_connected_from_models_keeps_the_model_in_use() {
    use tasuke_models::{CloudModelInfo, CloudProvider};

    let mut h = harness("home");
    let before = h.program().models.in_use.clone();
    assert!(before.is_some());
    h.send(Msg::Show(Page::Models));
    h.send(Msg::BrowseModels(None));
    h.send(Msg::Connect(CloudProvider::Google, None));
    h.send(Msg::ConnectGoogleAcp);
    h.send(Msg::ConnectGoogleAcpDone(Ok((
        "Antigravity ACP Server".into(),
        vec![CloudModelInfo { id: "gemini-4-neon-high".into(), name: "Gemini 4 Neon (High)".into(), context: None }],
    ))));
    assert!(h.program().models.account(CloudProvider::Google).connected());
    h.send(Msg::ConnectClose);
    let w = h.window();
    // Duplicate "ACP" wording is avoided and model rows stay collapsed until toggled.
    assert!(h.texts(w).iter().any(|t| t == "Connected · official Antigravity ACP"), "{:?}", h.texts(w));
    assert!(!h.texts(w).iter().any(|t| t.contains("ACP Server ACP")), "{:?}", h.texts(w));
    assert!(h.find(w, "Gemini 4 Neon (High)").is_none());
    assert!(h.find(w, "Sign out").is_some());
    let toggle = h.find_id(w, "cloud-models-toggle-google").expect("google model toggle");
    h.click(w, toggle.center());
    assert!(h.find(w, "Gemini 4 Neon (High)").is_some());
    assert_eq!(h.program().models.in_use, before);
    assert_eq!(h.program().models.cloud, None);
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
            git_repo: None,
            git_pr: None,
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
            git_repo: None,
            git_pr: None,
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

/// The message box is in the middle of the first page and at the window's
/// foot in a conversation: whatever moves it there, what's typed next goes
/// in it.
#[test]
fn the_message_box_keeps_the_keyboard_as_it_moves() {
    let mut h = harness("home");
    let w = h.window();
    h.type_text(w, "What's a swap file?");
    h.type_text(w, "\n");
    h.advance(Duration::from_secs(20));
    let id = current(&h);
    assert!(!h.program().conversation(id).unwrap().is_empty());
    h.type_text(w, "And is mine in use?");
    assert_eq!(h.program().conversation(id).unwrap().draft.text().trim(), "And is mine in use?");

    h.send(Msg::NewConversation);
    let fresh = current(&h);
    assert_ne!(fresh, id);
    h.type_text(w, "Hello");
    assert_eq!(h.program().conversation(fresh).unwrap().draft.text().trim(), "Hello");
}

/// Searching the conversations looks in what was said too, and says so
/// when there's nothing.
#[test]
fn the_sidebar_finds_conversations() {
    let mut h = harness("home");
    let w = h.window();
    assert!(h.texts(w).iter().any(|t| t == "WAITING FOR YOU"), "{:?}", h.texts(w));
    h.send(Msg::ConversationSearch("sound".into()));
    let titles = h.texts(w);
    assert!(titles.iter().any(|t| t == "My sound stopped working"), "{titles:?}");
    assert!(!titles.iter().any(|t| t == "Clean up old system versions"), "{titles:?}");
    h.send(Msg::ConversationSearch("zebra".into()));
    assert!(h.texts(w).iter().any(|t| t.contains("zebra")), "{:?}", h.texts(w));
    h.send(Msg::ConversationSearch(String::new()));
    assert!(h.texts(w).iter().any(|t| t == "Clean up old system versions"), "{:?}", h.texts(w));
}

/// Sidebar gear menu opens every settings/navigation section, bottom strip
/// buttons open Usage/Git Activity/Issues, and every page turns the bottom
/// strip into a Back button.
#[test]
fn settings_are_tabs_in_one_place() {
    let mut h = harness("home");
    let w = h.window();
    for (label, expected) in [
        ("Models", Page::Models),
        ("Memory", Page::Memory),
        ("Prompt", Page::Prompt),
        ("Machines", Page::Machines),
        ("Voice & HUD", Page::Voice),
        ("Projects", Page::Projects),
        ("Tools", Page::Tools),
        ("Models", Page::Models),
    ] {
        let gear = h.find_id(w, "sidebar-bar-settings").expect("gear button");
        h.click(w, gear.center());
        assert!(h.click_text(w, label), "sidebar gear link {label}");
        assert_eq!(h.program().page, expected, "{label}");
        let back = h.find_id(w, "sidebar-back").unwrap_or_else(|| panic!("sidebar back on {label}"));
        h.click(w, back.center());
    }
    for (id, expected) in [
        ("sidebar-bar-git-activity", Page::GitActivity),
        ("sidebar-bar-issues", Page::Issues),
        ("sidebar-bar-usage", Page::Usage),
    ] {
        let btn = h.find_id(w, id).unwrap_or_else(|| panic!("sidebar bottom button {id}"));
        h.click(w, btn.center());
        assert_eq!(h.program().page, expected, "{id}");
        let back = h.find_id(w, "sidebar-back").unwrap_or_else(|| panic!("sidebar back on {id}"));
        h.click(w, back.center());
    }
    h.send(Msg::Show(Page::Compare));
    let back = h.find_id(w, "compare-back").expect("a way back");
    h.click(w, back.center());
    assert_eq!(h.program().page, Page::Models);
}

/// Opening the projects over a conversation already in one, then Return:
/// the project used before it, not none.
#[test]
fn switching_projects_is_one_key_and_return() {
    use tasuke_window::app::{ProjectItem, ProjectPickerTarget};
    let mut h = harness("home");
    let w = h.window();
    for (id, at) in [("sekka", 300), ("hako", 200), ("koe", 100)] {
        h.program_mut().projects.push(ProjectItem {
            id: id.into(),
            name: id.into(),
            paths: Vec::new(),
            description: String::new(),
            last_used: at,
        });
    }
    let id = current(&h);
    let project = |h: &Harness<Tasuke>| h.program().conversation(id).unwrap().project.clone();
    h.send(Msg::SetConversationProject(id, Some("sekka".into())));
    h.send(Msg::ProjectPickerOpen(ProjectPickerTarget::Conversation(id)));
    h.type_text(w, "\n");
    assert_eq!(project(&h).as_deref(), Some("hako"));
    h.send(Msg::ProjectPickerOpen(ProjectPickerTarget::Conversation(id)));
    h.type_text(w, "\n");
    assert_eq!(project(&h).as_deref(), Some("sekka"), "and back");
}

/// What's remembered is put right where it's listed, and everything done to
/// it can be undone.
#[test]
fn what_is_remembered_is_changed_where_it_is_listed() {
    use aizome_kit::EditorAction;
    let app = Tasuke::fixture("memory").expect("a fixture");
    let mut h = Harness::with(app, Appearance::default(), false);
    let w = h.window();
    let act = |h: &mut Harness<Tasuke>, a: Act| h.send(Msg::Memory(a));
    let note = |h: &Harness<Tasuke>| h.program().notes.iter().find(|n| n.id == "m3").unwrap().clone();
    let before = note(&h);

    // Pressing a note opens it there, with the caret at its end.
    assert!(h.click_text(w, "Uses fish as their shell."));
    assert!(h.find_id(w, "memory-edit").is_some());
    h.type_text(w, " And tmux.");
    act(&mut h, Act::Tags("#Shell, terminal".into()));
    act(&mut h, Act::Kind("Preference".into()));
    act(&mut h, Act::Pin(true));
    let save = h.find_id(w, "memory-save").expect("a button to keep it");
    h.click(w, save.center());
    let after = note(&h);
    assert_eq!(after.text, "Uses fish as their shell. And tmux.");
    assert_eq!((after.tags.join(" ").as_str(), after.category.as_str(), after.pinned), ("shell terminal", "preference", true));
    assert_eq!((after.created, h.program().looking.edit.is_none()), (before.created, true));
    h.send(Msg::MemoryUndo);
    assert_eq!(note(&h), before);

    // One that's empty, or too long, isn't kept; leaving it alone keeps it.
    act(&mut h, Act::EditNote("m3".into()));
    act(&mut h, Act::Write(EditorAction::SelectAll));
    act(&mut h, Act::Write(EditorAction::Insert("word ".repeat(120))));
    assert!(h.texts(w).iter().any(|t| t == "599 of 500 characters"), "{:?}", h.texts(w));
    act(&mut h, Act::Save);
    assert!(h.program().looking.edit.is_some());
    act(&mut h, Act::Cancel);
    assert_eq!(note(&h), before);

    // What it's in the middle of is changed and cleared the same way.
    let state = |h: &Harness<Tasuke>| h.program().states.first().map(|s| s.value.clone());
    let was = state(&h);
    act(&mut h, Act::EditState("wow".into(), "character".into()));
    h.type_text(w, " in Booty Bay");
    act(&mut h, Act::Save);
    assert!(state(&h).unwrap().ends_with("(42g) in Booty Bay"), "{:?}", state(&h));
    h.send(Msg::MemoryUndo);
    assert_eq!(state(&h), was);
    act(&mut h, Act::ClearState("wow".into(), "character".into()));
    assert_eq!(state(&h), None);
    h.send(Msg::MemoryUndo);
    assert_eq!(state(&h), was);
}

/// The copies of one backup are one line, saying what's different, and it
/// opens to what's in it.
#[test]
fn a_backup_says_what_is_in_it() {
    let app = Tasuke::fixture("memory").expect("a fixture");
    let mut h = Harness::with(app, Appearance::default(), false);
    let w = h.window();
    h.send(Msg::Fold("backups"));
    let all = h.texts(w).join("\n");
    assert_eq!(h.program().snapshots.len(), 6);
    assert_eq!(h.program().looking.moments.len(), 3, "{all}");
    assert!(all.contains("The same as now"), "{all}");
    assert!(all.contains("Since then: 1 note added, 1 forgotten, 1 changed, “character” changed, table quests changed"), "{all}");
    assert!(!all.contains(".db"), "no file's name is shown: {all}");

    h.send(Msg::Memory(Act::OpenBackup(tasuke_window::fixture::BACKUP.into())));
    let all = h.texts(w).join("\n");
    for words in ["The laptop's fan is being replaced on Friday.", "Uses zsh as their shell.", "Uses fish as their shell."] {
        assert!(all.contains(words), "{words}: {all}");
    }
    // One note is brought back without the rest.
    let gone = h.program().looking.read[tasuke_window::fixture::BACKUP].as_ref().unwrap().notes[4].clone();
    h.send(Msg::Memory(Act::BringBack(Box::new(Kept::Note(gone.clone())))));
    assert!(h.program().notes.contains(&gone));
    assert_eq!(h.program().states[0].value, "Level 34 Frost Mage in Stranglethorn Vale (42g)");
    assert_eq!(h.program().page, Page::Backup);

    // One that's changed is put back over what's here, and that's undone.
    let table = h.program().looking.read[tasuke_window::fixture::BACKUP].as_ref().unwrap().tables[0].0.clone();
    h.send(Msg::Memory(Act::BringBack(Box::new(Kept::Table(table)))));
    assert_eq!(h.program().tables[0].row_count, 4);
    h.send(Msg::MemoryUndo);
    assert_eq!(h.program().tables[0].row_count, 7);

    // Its table opens as it was then, to read only.
    h.send(Msg::Memory(Act::OpenTable("quests".into(), Some(tasuke_window::fixture::BACKUP.into()))));
    h.send(Msg::Memory(Act::ChooseRow(Some(0))));
    assert_eq!(h.program().looking.table.as_ref().unwrap().found().unwrap().rows.len(), 4);
    assert!(h.find_id(w, "row-save").is_none() && h.find_id(w, "row-delete").is_none());
    let back = h.find_id(w, "table-back").expect("a way back");
    h.click(w, back.center());
    assert_eq!(h.program().page, Page::Backup);
}

/// A backup with a project in it and no notes says so, and the project opens
/// on its page rather than leading nowhere; so does a note still remembered.
#[test]
fn what_a_backup_has_opens_where_it_is_now() {
    use std::sync::Arc;
    use tasuke_window::app::ProjectItem;
    use tasuke_window::memory::Contents;
    let mut app = Tasuke::fixture("memory").expect("a fixture");
    let file = tasuke_window::fixture::BACKUP;
    let name = "WoW Quest Pilot";
    app.projects = vec![ProjectItem {
        id: "wow-quest-pilot".into(),
        name: name.into(),
        paths: Vec::new(),
        description: "Classic WoW leveling addons".into(),
        last_used: 0,
    }];
    (app.notes, app.states, app.tables) = Default::default();
    app.looking.figures.clear();
    app.snapshots.retain(|s| s.filename == file);
    let then = Contents { projects: app.projects.clone(), ..Contents::default() };
    app.looking.read = [(file.to_owned(), Ok(Arc::new(then)))].into();
    let mut h = Harness::with(app, Appearance::default(), false);
    let w = h.window();
    h.send(Msg::Show(Page::Memory));
    h.send(Msg::Memory(Act::OpenBackup(file.into())));
    let all = h.texts(w).join("\n");
    assert!(all.contains("It's the same as what Tasuke remembers now."), "{all}");
    assert!(all.contains("There were no notes then, only your projects."), "{all}");
    assert!(h.click_text(w, name), "{all}");
    assert_eq!(h.program().page, Page::Projects);
    let all = h.texts(w).join("\n");
    assert!(all.contains(name) && all.contains("New conversation"), "{all}");

    let mut h = harness("memory");
    let w = h.window();
    h.send(Msg::MemorySearch("nothing like it".into()));
    h.send(Msg::Memory(Act::OpenBackup(file.into())));
    assert!(!h.texts(w).join("\n").contains("There were no notes then"));
    h.send(Msg::Fold("backup-same"));
    let note = h.program().notes[0].clone();
    assert!(h.click_text(w, &note.text), "{:?}", h.texts(w));
    assert_eq!(h.program().page, Page::Memory);
    assert!(h.find_id(w, "memory-edit").is_some(), "it's open to be changed: {:?}", h.texts(w));
}

/// A run of looks opens to one line for each, and not its first one's
/// output as well: that opens by itself.
#[test]
fn opening_a_run_of_looks_leaves_each_look_shut() {
    let mut h = harness("checkup");
    let w = h.window();
    let id = current(&h);
    let texts = h.texts(w);
    let line = texts.iter().find(|t| t.starts_with("Worked · 12 steps")).expect("a work-log bundle");
    assert!(h.click_text(w, line));
    assert!(h.texts(w).len() > texts.len());
    let c = h.program().conversation(id).unwrap();
    assert_eq!(c.open.len(), 1, "the run opened");
    assert!(!c.transcript.items.iter().any(|i| c.open.contains(&i.id)), "and a look with it");
}

/// The composer's menus close on outside interaction and give way to one
/// another.
#[test]
fn the_composers_menus_close_for_a_press_elsewhere() {
    use aizome_kit::layout::Point;
    use tasuke_window::app::{ComposerMenu, ComposerPanel};
    let mut h = harness("home");
    let w = h.window();
    let [perms, reach] = ["composer-permissions", "composer-reach"].map(|id| h.find_id(w, id).expect(id).center());
    h.click(w, reach);
    assert_eq!(h.program().composer_menu, Some(ComposerMenu::Reach));
    assert_eq!(h.popups(w).len(), 1);
    h.click(w, Point::new(900.0, 700.0));
    assert_eq!(h.program().composer_menu, None);
    assert!(h.popups(w).is_empty());

    h.click(w, perms);
    assert!(matches!(h.program().composer_panel, Some(ComposerPanel::Permissions(_))));
    h.click(w, reach);
    assert!(h.program().composer_panel.is_none());
    assert_eq!(h.program().composer_menu, Some(ComposerMenu::Reach));
    assert_eq!(h.popups(w).len(), 1);
    // The button that opened it closes it.
    h.click(w, reach);
    assert_eq!(h.program().composer_menu, None);
}

/// A table's row is written over and deleted from its page, and put back.
#[test]
fn a_row_of_a_table_is_changed() {
    use tasuke_window::memory::Cell;
    let app = Tasuke::fixture("memory-table").expect("a fixture");
    let mut h = Harness::with(app, Appearance::default(), false);
    let w = h.window();
    let rows = |h: &Harness<Tasuke>| h.program().looking.table.as_ref().unwrap().found().unwrap().rows.clone();
    let before = rows(&h);
    h.send(Msg::Memory(Act::WriteCell(3, "36".into())));
    h.send(Msg::Memory(Act::WriteCell(4, String::new())));
    let save = h.find_id(w, "row-save").expect("a button to keep it");
    h.click(w, save.center());
    assert_eq!(rows(&h)[4].cells[3..], [Cell::Integer(36), Cell::Text(String::new())]);
    let open = |h: &Harness<Tasuke>| h.program().looking.table.as_ref().unwrap().chosen;
    assert_eq!(open(&h), Some(4), "it's still the row that's open");
    // Its own number isn't for writing.
    h.send(Msg::Memory(Act::WriteCell(0, "12".into())));
    assert!(h.program().looking.table.as_ref().unwrap().rewritten().is_none());
    h.send(Msg::MemoryUndo);
    assert_eq!(rows(&h), before);
    h.send(Msg::Memory(Act::ChooseRow(Some(1))));
    h.send(Msg::Memory(Act::DeleteRow));
    assert_eq!(rows(&h).len(), before.len() - 1);
    h.send(Msg::MemoryUndo);
    assert_eq!(rows(&h), before);
}

/// The system prompt is written over in the settings, and the built-in one
/// gone back to, with the person's own words to be had back.
#[test]
fn the_system_prompt_is_changed_and_gone_back_from() {
    use aizome_kit::EditorAction;
    use tasuke_models::prompt::BUILT_IN;
    use tasuke_window::prompt::Act as Prompt;
    let mut h = harness("prompt");
    let w = h.window();
    let send = |h: &mut Harness<Tasuke>, a: Prompt| h.send(Msg::Prompt(a));
    let there = |h: &Harness<Tasuke>, id: &str| h.find_id(w, id).is_some();
    assert!(h.texts(w).iter().any(|t| t == "Built in"), "{:?}", h.texts(w));
    assert!(h.program().prompt.unsaved().is_none() && !there(&h, "prompt-built-in"));

    send(&mut h, Prompt::Write(EditorAction::SelectAll));
    send(&mut h, Prompt::Write(EditorAction::Insert("Answer in French.".into())));
    assert!(h.texts(w).iter().any(|t| t == "3 words · not saved yet"), "{:?}", h.texts(w));
    // It's still being written after a look at another page.
    h.send(Msg::Show(Page::Tools));
    h.send(Msg::Show(Page::Prompt));
    h.command(w, 's');
    assert_eq!(h.program().prompt.own.as_deref(), Some("Answer in French."));
    assert!(h.texts(w).iter().any(|t| t == "Yours"), "{:?}", h.texts(w));

    let back = h.find_id(w, "prompt-built-in").expect("a way back");
    h.click(w, back.center());
    assert_eq!((h.program().prompt.own.clone(), h.program().prompt.text.text()), (None, BUILT_IN.to_owned()));
    let undo = h.find_id(w, "prompt-undo").expect("and back again");
    h.click(w, undo.center());
    assert_eq!(h.program().prompt.text.text(), "Answer in French.");

    // Nothing at all isn't a prompt, and the built-in words are the built-in one.
    send(&mut h, Prompt::Write(EditorAction::SelectAll));
    send(&mut h, Prompt::Write(EditorAction::Insert(" ".into())));
    send(&mut h, Prompt::Save);
    assert_eq!(h.program().prompt.own.as_deref(), Some("Answer in French."));
    send(&mut h, Prompt::StartOver);
    assert_eq!(h.program().prompt.text.text(), "Answer in French.");
    send(&mut h, Prompt::Write(EditorAction::SelectAll));
    send(&mut h, Prompt::Write(EditorAction::Insert(BUILT_IN.into())));
    send(&mut h, Prompt::Save);
    assert_eq!(h.program().prompt.own, None);
}

#[test]
fn model_tabs_stay_reachable_and_browsing_does_not_switch_models() {
    use aizome_kit::layout::{Point, Vec2};
    use tasuke_models::Role;

    let mut h = harness("models-32gb");
    let w = h.window();
    let in_use = h.program().models.in_use.clone();
    let tabs = h.find_id(w, "model-tabs").unwrap();
    assert_eq!(h.texts(w).iter().filter(|t| *t == "Qwen4 35B-A3B").count(), 1);
    assert!(h.find(w, "Compare all").is_some());
    assert!(h.find(w, "NVIDIA GeForce RTX 5090").is_none());
    assert!(h.click_text(w, "This computer"));
    assert!(h.find(w, "NVIDIA GeForce RTX 5090").is_some());
    assert!(h.click_text(w, "This computer"));

    h.scroll(w, Point::new(800.0, 400.0), Vec2::new(0.0, 4000.0));
    h.settle(Duration::from_millis(250), |_| false);
    assert!(h.find(w, "This computer").is_none());
    assert_eq!(h.find_id(w, "model-tabs"), Some(tabs));
    assert!(h.find(w, "Origins").is_some());
    h.click(w, Point::new(tabs.x1 - 15.0, tabs.center().y));
    assert_eq!(h.program().models.browse_role, None);
    assert!(h.find(w, "Connect…").is_some());
    assert!(!h.texts(w).iter().any(|t| t == "Recommended"));
    h.send(Msg::BrowseModels(Some(Role::Desktop)));
    assert!(h.find(w, "This computer").is_some());
    assert!(h.texts(w).iter().any(|t| t.contains("desktop tasks")));
    h.send(Msg::BrowseModels(Some(Role::Fast)));
    assert!(h.find(w, "gpt-oss 20B").is_some());
    assert_eq!(h.program().models.in_use, in_use);
}

#[test]
fn alternatives_expand_inline_and_keep_their_install_actions() {
    let mut h = harness("models-32gb");
    let w = h.window();
    let has_details = |h: &Harness<Tasuke>| h.texts(w).iter().any(|t| t.starts_with("By OpenAI ·"));
    assert!(!has_details(&h));
    assert!(h.click_text(w, "gpt-oss 20B"));
    assert!(has_details(&h));
    assert!(h.click_text(w, "gpt-oss 20B"));
    assert!(!has_details(&h));
    assert!(h.click_text(w, "Use"));
    assert_eq!(h.program().models.in_use.as_ref().unwrap().as_str(), "gpt-oss-20b");
    assert!(has_details(&h));
    assert_eq!(h.texts(w).iter().filter(|t| *t == "gpt-oss 20B").count(), 1);
}

#[test]
fn origin_filter_and_cloud_keep_an_ongoing_download_accessible() {
    use aizome_kit::sidestep_ui::{Key, Modifiers, NamedKey};

    let mut h = harness("models-32gb");
    let w = h.window();
    assert!(h.click_text(w, "Download"));
    assert!(h.click_text(w, "Origins"));
    let (popup, _) = h.popups(w)[0];
    assert!(h.texts_in(popup).iter().any(|s| s == "China"));
    // Check the first origin, China, in the popup's own coordinates.
    h.click_popup(popup, aizome_kit::layout::Point::new(22.0, 53.0));
    h.popup_keyboard(popup, Key::Named(NamedKey::Escape), Modifiers::NONE);
    assert!(!h.program().models.show_origins);
    assert!(h.find(w, "Origins · 1 hidden").is_some());
    assert!(!h.texts(w).iter().any(|t| t == "Qwen4 35B-A3B"));
    assert!(h.click_text(w, "Pause"));
    h.send(Msg::BrowseModels(None));
    assert!(h.click_text(w, "Resume"));
    assert!(h.click_text(w, "Cancel"));
    assert!(h.program().models.download.is_none());
}

#[test]
fn rename_updates_sidebar_and_window_title() {
    let mut h = harness("home");
    let id = current(&h);
    h.send(Msg::Suggest(id, "My sound stopped working".into()));
    h.send(Msg::Rename(id));
    h.send(Msg::RenameDraft("  Headphones  ".into()));
    let w = h.window();
    assert!(h.click_text(w, "Save"));
    assert_eq!(h.program().window_title(), "Headphones — Tasuke");
    assert!(h.texts(w).iter().any(|t| t == "Headphones"));
}

#[test]
fn inline_picker_preserves_the_draft_selection_attachments_and_focus() {
    use aizome_kit::sidestep_ui::{Modifiers, NamedKey};
    use tasuke_window::attachments::Attachment;
    let mut h = harness("cloud-home");
    let w = h.window();
    let id = current(&h);
    let attachment = Attachment::from_path("Cargo.toml").unwrap();
    h.program_mut().conversation_mut(id).unwrap().draft_attachments.push(attachment.clone());
    h.click(w, h.find_id(w, "composer").unwrap().center());
    h.type_text(w, "hello");
    h.named(w, NamedKey::ArrowLeft, Modifiers::SHIFT);
    let before = h.program().conversation(id).unwrap().draft.selection();
    assert!(h.texts(w).iter().any(|t| t == "Claude Sonnet 5.5 · High ▾"));
    h.click(w, h.find_id(w, "composer-model").unwrap().center());
    assert!(h.find_id(w, "model-picker-search").is_some());
    assert!(h.texts(w).iter().any(|t| t == "Claude Sonnet 5.5 · High ▴"));
    h.type_text(w, "local");
    assert!(!h.texts(w).iter().any(|t| t == "Claude Haiku 5.5"));
    h.named(w, NamedKey::Enter, Modifiers::NONE);
    assert_eq!(current(&h), id);
    assert!(matches!(h.program().composer_panel, Some(tasuke_window::app::ComposerPanel::Models(_))));
    assert_eq!(h.program().models.in_use.as_ref().unwrap().as_str(), "gemma-4-12b");
    assert!(h.texts(w).iter().any(|t| t == "Gemma 4 12B ▴"));
    // Clicking the model selector again collapses the picker and restores composer focus & draft selection.
    h.click(w, h.find_id(w, "composer-model").unwrap().center());
    assert!(h.program().composer_panel.is_none());
    assert!(h.texts(w).iter().any(|t| t == "Gemma 4 12B ▾"));
    let c = h.program().conversation(id).unwrap();
    assert_eq!(c.draft.text(), "hello");
    assert_eq!(c.draft.selection(), before);
    assert_eq!(c.draft_attachments, vec![attachment]);
    h.type_text(w, "!");
    assert_eq!(h.program().conversation(id).unwrap().draft.text(), "hell!");
    h.send(Msg::ModelPickerOpen);
    let anthropic_tab = h.find_id(w, "model-provider-anthropic").expect("anthropic provider tab");
    h.click(w, anthropic_tab.center());
    assert!(h.click_text(w, "Claude Haiku 5.5"));
    assert!(matches!(h.program().composer_panel, Some(tasuke_window::app::ComposerPanel::Models(_))));
    assert_eq!(h.program().models.cloud.as_ref().unwrap().provider, tasuke_models::CloudProvider::Anthropic);
    assert_eq!(h.program().models.recent_models.len(), 3);
    assert_eq!(current(&h), id);
    // Calling Msg::ModelPickerOpen while already open toggles the picker closed.
    h.send(Msg::ModelPickerOpen);
    assert!(h.program().composer_panel.is_none());
    assert!(h.texts(w).iter().any(|t| t == "Claude Haiku 5.5 · High ▾"));
}

#[test]
fn inline_picker_keyboard_and_dismissal_do_not_send_or_change_models() {
    use aizome_kit::sidestep_ui::{Modifiers, NamedKey};
    use tasuke_window::app::ComposerPanel;
    let mut h = harness("home");
    let w = h.window();
    let id = current(&h);
    let initial = h.program().models.current_choice();
    h.key(w, aizome_kit::sidestep_ui::Key::Character("M".into()), Modifiers::SUPER | Modifiers::SHIFT);
    h.type_text(w, "no-such-result");
    h.named(w, NamedKey::Enter, Modifiers::NONE);
    assert!(h.texts(w).iter().any(|t| t == "No matching models"));
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    assert!(h.program().composer_panel.is_none());
    h.send(Msg::ModelPickerOpen);
    h.click(w, aizome_kit::Point::new(900.0, 110.0));
    assert!(h.program().composer_panel.is_none());
    assert_eq!(h.program().models.current_choice(), initial);
    h.click(w, h.find_id(w, "composer-permissions").unwrap().center());
    assert!(matches!(h.program().composer_panel, Some(ComposerPanel::Permissions(_))));
    h.click(w, h.find_id(w, "permission-clipboard").unwrap().center());
    h.click(w, h.find_id(w, "permission-screen").unwrap().center());
    assert!(h.program().conversation(id).unwrap().clipboard);
    assert!(h.program().conversation(id).unwrap().screen_vision);
    assert!(h.click_text(w, "Reset chat defaults"));
    assert!(h.program().tools_panel.chat_defaults.is_none());
    assert!(h.program().conversation(id).unwrap().clipboard);
    h.named(w, NamedKey::Escape, Modifiers::NONE);
    assert!(h.program().composer_panel.is_none());
    assert!(h.program().conversation(id).unwrap().is_empty());
    h.send(Msg::ModelPickerOpen);
    h.named(w, NamedKey::ArrowDown, Modifiers::NONE);
    h.named(w, NamedKey::Enter, Modifiers::NONE);
    assert_eq!(h.program().models.in_use.as_ref().unwrap().as_str(), "gpt-oss-20b");
}

#[test]
fn inline_picker_uses_cached_cloud_models_and_handles_connection_cancel() {
    use tasuke_models::{CloudModelInfo, CloudProvider};
    use tasuke_window::app::Account;
    let mut h = harness("home");
    let w = h.window();
    let id = current(&h);
    let initial = h.program().models.current_choice();
    h.send(Msg::ModelPickerOpen);
    h.type_text(w, "openai");
    assert!(h.click_text(w, "Connect OpenAI…"));
    assert_eq!(h.program().connect.as_ref().unwrap().provider, CloudProvider::OpenAi);
    h.send(Msg::ConnectClose);
    assert_eq!(h.program().models.current_choice(), initial);
    for p in [CloudProvider::OpenAi, CloudProvider::Google] {
        let models = &mut h.program_mut().models;
        let discovered = vec![CloudModelInfo { id: "same-id".into(), name: "Shared model".into(), context: None }];
        if p == CloudProvider::Google {
            models.set_account(
                p,
                Account::Acp {
                    agent_name: "Antigravity".into(),
                    connected: true,
                    binary_missing: false,
                    error: None,
                    models: discovered.clone(),
                },
            );
            models.google_models = discovered;
        } else {
            models.set_account(p, Account::Connected { hint: "test".into(), from_env: false });
            models.openai_models = discovered;
        }
        h.send(Msg::ModelPickerOpen);
        h.type_text(w, "same-id");
        if p == CloudProvider::Google {
            h.named(w, aizome_kit::sidestep_ui::NamedKey::ArrowDown, aizome_kit::sidestep_ui::Modifiers::NONE);
        }
        h.type_text(w, "\n");
        let r = h.program().models.cloud.as_ref().unwrap();
        assert_eq!(r.provider, p);
        assert_eq!(r.id, "same-id");
        assert_eq!(current(&h), id);
        h.send(Msg::ComposerPanelClose);
    }
    assert_eq!(h.program().models.recent_models.len(), 2);
}

#[test]
fn a_late_reply_cannot_overwrite_the_new_models_speed() {
    let mut h = harness("home");
    let id = current(&h);
    h.send(Msg::Suggest(id, "Background reply".into()));
    h.send(Msg::ModelPickerOpen);
    h.type_text(h.window(), "gpt-oss-20b\n");
    h.advance(Duration::from_secs(20));
    assert!(h.program().conversation(id).unwrap().turn.is_none());
    assert_eq!(h.program().models.in_use.as_ref().unwrap().as_str(), "gpt-oss-20b");
    assert_eq!(h.program().speed, None);
}

#[test]
fn picker_reveals_keyboard_selection_and_keeps_search_still() {
    use aizome_kit::sidestep_ui::{Modifiers, NamedKey};
    use tasuke_models::{CloudModelInfo, CloudProvider};
    use tasuke_window::app::Account;
    let mut h = harness("home");
    let w = h.window();
    h.resize(w, aizome_kit::Size::new(760.0, 520.0));
    let models = &mut h.program_mut().models;
    models.set_account(CloudProvider::OpenAi, Account::Connected { hint: "test".into(), from_env: false });
    models.openai_models = (0..40)
        .map(|n| CloudModelInfo { id: format!("special-{n}"), name: format!("Example {n}"), context: None })
        .collect();
    h.send(Msg::ModelPickerOpen);
    let search = h.find_id(w, "model-picker-search").unwrap();
    h.type_text(w, "openai special");
    for _ in 0..32 {
        h.named(w, NamedKey::ArrowDown, Modifiers::NONE);
    }
    assert_eq!(h.find_id(w, "model-picker-search").unwrap(), search);
    let row = h.find(w, "Example 32").unwrap();
    assert!(row.y0 >= search.y1 && row.y1 < h.find(w, "Manage models…").unwrap().y0);
    h.named(w, NamedKey::Enter, Modifiers::NONE);
    assert_eq!(h.program().models.cloud.as_ref().unwrap().id, "special-32");
    assert!(matches!(h.program().composer_panel, Some(tasuke_window::app::ComposerPanel::Models(_))));
    h.send(Msg::Show(Page::Compare));
    assert!(h.program().composer_panel.is_none());
}

mod common;

#[test]
fn project_groups_keep_active_threads_visible_and_ignore_picker_recency() {
    let app = common::project_threads();
    let unread = app.recent().into_iter().find(|c| c.unseen_reply).unwrap().id;
    let active = app.recent().into_iter().find(|c| c.daemon_running).unwrap().id;
    let pending = app.recent().into_iter().find(|c| c.needs_you() && c.project.is_some()).unwrap().id;
    let mut h = Harness::with(app, Appearance::default(), false);
    let w = h.window();
    // Give the 3-row sidebar cards enough vertical room so every group header and row is clickable without scrolling.
    h.resize(w, aizome_kit::Size::new(1160.0, 960.0));
    let row = |h: &Harness<Tasuke>, id: tasuke_window::app::ConvId| h.find_id(w, &format!("thread-{}", id.0));
    let pos = |h: &Harness<Tasuke>, id| h.find_id(w, id).unwrap().y0;
    assert!(row(&h, pending).unwrap().y0 < row(&h, active).unwrap().y0);
    assert!(row(&h, active).unwrap().y0 < pos(&h, "group-os"));
    assert!(pos(&h, "group-os") < pos(&h, "group-docs"));
    assert!(pos(&h, "group-docs") < pos(&h, "group-"));
    assert!(h.texts(w).iter().any(|t| t == "sekka · feat/desktop +1"));
    assert!(
        h.semantics(w)
            .into_iter()
            .filter_map(|(s, _)| s.label)
            .any(|l| l.contains("Gemini Pro")),
        "working row tooltip should carry model name"
    );
    assert!(!h.texts(w).iter().any(|t| t.contains("Antigravity ·")));
    let before = row(&h, unread).unwrap();
    h.click(w, before.center());
    assert_eq!(current(&h), unread);
    assert!(!h.program().conversation(unread).unwrap().unseen_reply);
    assert_eq!(row(&h, unread), Some(before));
    assert!(pos(&h, "group-os") < pos(&h, "group-docs"));
    h.click(w, h.find_id(w, "group-docs").unwrap().center());
    assert!(row(&h, unread).is_none());
    assert!(row(&h, pending).is_some());
    h.send(Msg::Show(Page::Conversation(unread)));
    assert_eq!(row(&h, unread), Some(before));
    h.click(w, h.find_id(w, "group-os").unwrap().center());
    assert!(row(&h, active).is_some());
    h.click(w, h.find_id(w, "new-in-os").unwrap().center());
    assert_eq!(h.program().conversation(current(&h)).unwrap().project.as_deref(), Some("os"));
    assert!(!h.program().collapsed_projects.contains("os"));
    h.click(w, h.find_id(w, "new-in-").unwrap().center());
    assert!(h.program().conversation(current(&h)).unwrap().project.is_none());
}

#[test]
fn unavailable_project_is_readable_and_detaching_reveals_the_destination() {
    let mut app = common::project_threads();
    app.projects.retain(|p| p.id != "os");
    app.collapsed_projects.insert(String::new());
    let mut h = Harness::with(app, Appearance::default(), false);
    let w = h.window();
    assert!(h.texts(w).iter().any(|t| t == "@os · unavailable"));
    assert!(h.find_id(w, "new-in-os").is_none());
    let id = current(&h);
    h.send(Msg::SetConversationProject(id, None));
    assert!(!h.program().collapsed_projects.contains(""));
    assert!(h.find_id(w, &format!("thread-{}", id.0)).is_some());
    h.click(w, h.find_id(w, "rename-thread").unwrap().center());
    assert_eq!(h.focused_name(w).as_deref(), Some("rename-session"));
}

#[test]
fn changing_the_composer_model_only_affects_later_answers() {
    use tasuke_models::ModelId;
    let mut h = harness("home");
    let id = current(&h);
    let first = h.program().models.current_choice();
    h.send(Msg::Suggest(id, "First prompt".into()));
    h.advance(Duration::from_secs(20));
    h.send(Msg::Use(ModelId::new("gpt-oss-20b")));
    let second = h.program().models.current_choice();
    assert_ne!(first, second);
    assert_eq!(h.program().conversation(id).unwrap().latest_model(), first.as_ref());
    h.send(Msg::Suggest(id, "Second prompt".into()));
    h.advance(Duration::from_secs(20));
    let c = h.program().conversation(id).unwrap();
    assert_eq!(c.latest_model(), second.as_ref());
    let answers: Vec<_> = c
        .transcript
        .items
        .iter()
        .filter_map(|item| match &item.body {
            Body::Answer(a) if a.first => Some(a.model.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(answers, [first, second]);
}

#[test]
fn compact_scrolled_sidebar_keeps_the_unread_row_and_its_neighbors_in_place() {
    use aizome_kit::layout::{Point, Vec2};
    let app = common::project_threads();
    let unread = app.recent().into_iter().find(|c| c.unseen_reply).unwrap().id;
    let mut h = Harness::with(app, Appearance::default(), false);
    let w = h.window();
    h.resize(w, aizome_kit::Size::new(760.0, 520.0));
    h.scroll(w, Point::new(150.0, 225.0), Vec2::new(0.0, 1000.0));
    h.settle(Duration::from_millis(500), |_| false);
    let row = format!("thread-{}", unread.0);
    let before = h.find_id(w, &row).unwrap();
    let next_group = h.find_id(w, "group-").unwrap();
    h.click(w, before.center());
    assert_eq!(current(&h), unread);
    assert_eq!(h.find_id(w, &row), Some(before));
    assert_eq!(h.find_id(w, "group-"), Some(next_group));
}

#[test]
fn machines_page_starts_remote_chat_guards_tools_only_and_handles_approvals() {
    use tasuke_window::app::ComposerPanel;
    let mut app = Tasuke::fixture("machines").expect("machines fixture");
    // Simulate a laptop with no local model downloaded: remote chats must still work.
    app.chip.state = tasuke_window::app::ModelState::Missing;
    app.chip.name.clear();
    let mut h = harness_from(app);
    let w = h.window();

    let texts = h.texts(w);
    assert!(texts.iter().any(|t| t == "sekka-5090"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Ready"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "sekka-mini8600"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Tools only"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "work-laptop"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Offline"), "{texts:?}");

    // Tools-only peers open a prefilled local conversation instead of a direct remote chat.
    assert!(h.find_id(w, "machine-chat-sekka-mini8600").is_none());
    let tools_btn = h.find_id(w, "machine-tools-sekka-mini8600").expect("tools-only action");
    h.click(w, tools_btn.center());
    let local_id = current(&h);
    let local_c = h.program().conversation(local_id).unwrap();
    assert!(!local_c.is_remote());
    assert!(local_c.draft.text().contains("sekka-mini8600"));

    // Empty local conversations can open the composer machine picker and switch target in place.
    let machine_btn = h.find_id(w, "composer-machine").expect("composer machine button");
    h.click(w, machine_btn.center());
    assert!(matches!(h.program().composer_panel, Some(ComposerPanel::Machines(id)) if id == local_id));
    let remote_row = h.find_id(w, "composer-machine-sekka-5090").expect("sekka-5090 option");
    h.click(w, remote_row.center());
    assert!(h.program().composer_panel.is_none());
    assert_eq!(h.program().conversation(local_id).unwrap().remote_machine(), Some("sekka-5090"));

    let machine_btn = h.find_id(w, "composer-machine").expect("composer machine button on remote empty chat");
    h.click(w, machine_btn.center());
    assert!(matches!(h.program().composer_panel, Some(ComposerPanel::Machines(id)) if id == local_id));
    let local_row = h.find_id(w, "composer-machine-local").expect("This computer option");
    h.click(w, local_row.center());
    assert!(h.program().composer_panel.is_none());
    assert!(!h.program().conversation(local_id).unwrap().is_remote());

    // Starting a new remote chat from Machines works even when no local model exists.
    h.send(Msg::Show(Page::Machines));
    let chat_btn = h.find_id(w, "machine-chat-sekka-5090").expect("New chat button");
    h.click(w, chat_btn.center());
    let rem_id = current(&h);
    assert_eq!(h.program().conversation(rem_id).unwrap().remote_machine(), Some("sekka-5090"));

    // Remote permissions panel omits Bypass, Screen, Clipboard, and Desktop control,
    // clamps Bypass -> Auto, and leaves local chat defaults untouched.
    h.send(Msg::PermissionsOpen(rem_id));
    assert!(h.find_id(w, "permission-desktop").is_none());
    assert!(h.find_id(w, "permission-screen").is_none());
    h.send(Msg::CommandMode(rem_id, 3));
    let rem_c = h.program().conversation(rem_id).unwrap();
    assert_eq!(rem_c.permission_mode, tasuke_models::PermissionMode::Auto);
    assert!(!rem_c.desktop && !rem_c.screen_vision && !rem_c.clipboard);
    assert!(h.program().tools_panel.chat_defaults.is_none());
    h.send(Msg::ComposerPanelClose);

    // Sending on the remote chat plays through to an approval card and answers Run.
    h.send(Msg::Edit(rem_id, aizome_kit::EditorAction::Insert("Clean old journal logs".into())));
    h.send(Msg::Send(rem_id));
    h.advance(Duration::from_secs(20));
    let pending = h
        .program()
        .conversation(rem_id)
        .unwrap()
        .transcript
        .pending_approval()
        .map(|t| t.call_id.clone())
        .expect("remote approval card");
    assert!(h.click_text(w, "Run"));
    h.advance(Duration::from_secs(20));
    let finished = h.program().conversation(rem_id).unwrap();
    assert!(!finished.is_busy());
    assert_eq!(finished.transcript.tool(&pending).unwrap().state, ToolState::Done { exit: Some(0) });

    // Non-empty remote conversation: picking This computer starts a fresh local chat without altering rem_id.
    let machine_btn = h.find_id(w, "composer-machine").expect("composer machine on non-empty remote chat");
    h.click(w, machine_btn.center());
    assert!(matches!(h.program().composer_panel, Some(ComposerPanel::Machines(id)) if id == rem_id));
    let local_row = h.find_id(w, "composer-machine-local").expect("This computer option");
    h.click(w, local_row.center());
    let fresh_id = current(&h);
    assert_ne!(fresh_id, rem_id);
    assert!(!h.program().conversation(fresh_id).unwrap().is_remote());
    assert_eq!(h.program().conversation(rem_id).unwrap().remote_machine(), Some("sekka-5090"));

    // Picking a tools-only peer from the composer opens a prefilled local conversation.
    h.send(Msg::Edit(fresh_id, aizome_kit::EditorAction::Replace { range: 0..h.program().conversation(fresh_id).unwrap().draft.text().len(), text: String::new() }));
    let machine_btn = h.find_id(w, "composer-machine").expect("composer machine on local chat");
    h.click(w, machine_btn.center());
    let tools_row = h.find_id(w, "composer-machine-sekka-mini8600").expect("tools-only peer row");
    h.click(w, tools_row.center());
    let tools_conv = current(&h);
    assert!(!h.program().conversation(tools_conv).unwrap().is_remote());
    assert!(h.program().conversation(tools_conv).unwrap().draft.text().contains("sekka-mini8600"));
}

#[test]
fn layered_model_picker_company_tabs_google_variants_and_thinking() {
    use tasuke_models::{CloudModelInfo, CloudProvider, ThinkingEffort};
    use tasuke_window::app::{Account, ComposerPanel, PickerProvider};

    let mut h = harness("home");
    let w = h.window();
    let id = current(&h);

    let g_models = vec![
        CloudModelInfo { id: "gemini-4-neon-low".into(), name: "Gemini 4 Neon (Low)".into(), context: None },
        CloudModelInfo { id: "gemini-4-neon-medium".into(), name: "Gemini 4 Neon (Medium)".into(), context: None },
        CloudModelInfo { id: "gemini-4-neon-high".into(), name: "Gemini 4 Neon (High)".into(), context: None },
        CloudModelInfo { id: "gemini-4-neon-xhigh".into(), name: "Gemini 4 Neon (XHigh)".into(), context: None },
        CloudModelInfo { id: "gemini-pro-orchestrator-neon".into(), name: "Orchestrator (Neon)".into(), context: None },
    ];
    {
        let m = &mut h.program_mut().models;
        m.set_account(CloudProvider::OpenAi, Account::Connected { hint: "test".into(), from_env: false });
        m.set_account(CloudProvider::Anthropic, Account::Connected { hint: "test".into(), from_env: false });
        m.set_account(
            CloudProvider::Google,
            Account::Acp {
                agent_name: "Antigravity".into(),
                connected: true,
                binary_missing: false,
                error: None,
                models: g_models.clone(),
            },
        );
        m.google_models = g_models;
    }

    // Open picker from local model -> defaults to Local tab and hides other companies' rows.
    assert!(h.texts(w).iter().any(|t| t == "Gemma 4 31B ▾"));
    h.click(w, h.find_id(w, "composer-model").expect("composer-model").center());
    assert!(matches!(h.program().composer_panel, Some(ComposerPanel::Models(ref p)) if p.provider == PickerProvider::Local));
    assert!(h.texts(w).iter().any(|t| t == "Gemma 4 31B ▴"));
    assert!(h.texts(w).iter().any(|t| t == "Gemma 4 31B"));
    assert!(h.texts(w).iter().any(|t| t == "gpt-oss 20B"));
    assert!(!h.texts(w).iter().any(|t| t == "Gemini 4 Neon" || t == "Claude Sonnet 5.5"));

    // Toggle thinking Off / On on local model directly in the static right column.
    let off_btn = h.find_id(w, "thinking-off").expect("thinking-off");
    h.click(w, off_btn.center());
    assert_eq!(h.program().models.effort, Some(ThinkingEffort::Off));
    assert!(matches!(h.program().composer_panel, Some(ComposerPanel::Models(_))));
    let on_btn = h.find_id(w, "thinking-high").expect("thinking-high");
    h.click(w, on_btn.center());
    assert_eq!(h.program().models.effort, Some(ThinkingEffort::High));
    assert!(matches!(h.program().composer_panel, Some(ComposerPanel::Models(_))));

    // Switch to Anthropic tab -> only Anthropic models show.
    h.click(w, h.find_id(w, "model-provider-anthropic").expect("anthropic tab").center());
    assert!(h.texts(w).iter().any(|t| t == "Claude Sonnet 5.5"));
    assert!(!h.texts(w).iter().any(|t| t == "gpt-oss 20B" || t == "Gemini 4 Neon"));

    // Switch to Google tab -> collapsed Gemini 4 Neon appears once; pick it.
    // Picking a model updates the active model and Thinking column while keeping the picker open.
    h.click(w, h.find_id(w, "model-provider-google").expect("google tab").center());
    let texts = h.texts(w);
    assert_eq!(texts.iter().filter(|t| t.as_str() == "Gemini 4 Neon").count(), 1, "{texts:?}");
    assert!(h.click_text(w, "Gemini 4 Neon"));
    assert!(matches!(h.program().composer_panel, Some(ComposerPanel::Models(ref p)) if p.provider == PickerProvider::Google));
    let chosen = h.program().models.cloud.as_ref().expect("google chosen");
    assert_eq!(chosen.provider, CloudProvider::Google);
    assert_eq!(chosen.id, "gemini-4-neon-high");
    assert_eq!(current(&h), id);
    assert!(h.texts(w).iter().any(|t| t == "Gemini 4 Neon · High ▴"));

    // Immediately switch Thinking variants in the still-open picker without reopening.
    let xhigh_btn = h.find_id(w, "thinking-xhigh").expect("thinking-xhigh");
    h.click(w, xhigh_btn.center());
    assert_eq!(h.program().models.cloud.as_ref().unwrap().id, "gemini-4-neon-xhigh");
    assert!(matches!(h.program().composer_panel, Some(ComposerPanel::Models(_))));
    assert!(h.texts(w).iter().any(|t| t == "Gemini 4 Neon · XHigh ▴"));
    let low_btn = h.find_id(w, "thinking-low").expect("thinking-low");
    h.click(w, low_btn.center());
    assert_eq!(h.program().models.cloud.as_ref().unwrap().id, "gemini-4-neon-low");
    assert!(matches!(h.program().composer_panel, Some(ComposerPanel::Models(_))));
    assert!(h.texts(w).iter().any(|t| t == "Gemini 4 Neon · Low ▴"));

    // Toggling via Msg::ModelPickerOpen closes the picker and flips the caret back down.
    h.send(Msg::ModelPickerOpen);
    assert!(h.program().composer_panel.is_none());
    assert!(h.texts(w).iter().any(|t| t == "Gemini 4 Neon · Low ▾"));
}

#[test]
fn title_generated_updates_window_title_and_respects_manual_rename() {
    let mut h = harness("home");
    let id = current(&h);
    h.send(Msg::Suggest(id, "is the naming convention fixed?".into()));

    // Automatic title applies before any manual rename.
    h.send(Msg::TitleGenerated(id, "Session Autonaming Fix".into(), false));
    assert_eq!(h.program().window_title(), "Session Autonaming Fix — Tasuke");

    // Once the user saves a manual name, non-forced auto-titles are ignored.
    h.send(Msg::Rename(id));
    h.send(Msg::RenameDraft("Custom Thread Name".into()));
    let w = h.window();
    assert!(h.click_text(w, "Save"));
    h.send(Msg::TitleGenerated(id, "Overwrite Attempt".into(), false));
    assert_eq!(h.program().window_title(), "Custom Thread Name — Tasuke");

    // An explicit Regenerate title (`force = true`) replaces the manual title.
    h.send(Msg::TitleGenerated(id, "Regenerated Thread Title".into(), true));
    assert_eq!(h.program().window_title(), "Regenerated Thread Title — Tasuke");
    assert!(!h.program().conversation(id).unwrap().title_manual);
}

#[test]
fn markdown_inline_local_images_load_and_render() {
    use tasuke_window::agent::{Event, FinishReason, Usage};
    use tasuke_window::thumb::Thumb;

    let sample = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots/project-threads-day.png");
    assert!(sample.is_file(), "fixture png should exist: {}", sample.display());

    let mut app = Tasuke::fixture("home").unwrap();
    let id = match app.page {
        Page::Conversation(id) => id,
        _ => panic!("expected conversation page"),
    };
    let md = format!("Here is the preview:\n\n![Day preview](file://{})\n", sample.display());
    {
        let c = app.conversation_mut(id).unwrap();
        c.transcript.apply(Event::TurnStarted { turn: 99, model: None }, 10);
        c.transcript.apply(Event::TextDelta { text: md }, 11);
        c.transcript.apply(
            Event::TurnFinished {
                reason: FinishReason::Done,
                usage: Usage::default(),
                decode_tps: None,
                resolved_model: None,
            },
            12,
        );
    }

    let mut h = harness_from(app);
    h.settle(Duration::from_secs(5), |t| matches!(t.thumb(&sample), Some(Thumb::Ready(_))));
    assert!(matches!(h.program().thumb(&sample), Some(Thumb::Ready(_))));
    let w = h.window();
    // Renders the inline image without falling back to the loading or missing label.
    assert!(h.texts(w).iter().any(|t| t.contains("Here is the preview:")));
    assert!(!h.texts(w).iter().any(|t| t.contains("Loading Day preview")));
}

#[test]
fn completing_a_session_moves_it_to_the_completed_section_and_reopening_restores_it() {
    let mut app = Tasuke::fixture("home").unwrap();
    let target = app.recent().into_iter().find(|c| !c.is_busy() && !c.needs_you()).expect("idle thread").id;
    let title = app.conversation(target).unwrap().title.clone();
    app.page = Page::Conversation(target);

    let mut h = harness_from(app);
    let w = h.window();
    let row_id = format!("thread-{}", target.0);
    assert!(h.find_id(w, &row_id).is_some(), "thread starts visible in active section");
    assert!(h.find_id(w, "group-completed").is_none(), "no Completed section until a session is completed");

    // Mark completed via the header control.
    let btn = h.find_id(w, "complete-thread").expect("complete button in header");
    h.click(w, btn.center());
    assert!(h.program().conversation(target).unwrap().completed);
    assert!(h.find_id(w, "group-completed").is_some(), "Completed section appears");
    assert!(h.find_id(w, &row_id).is_none(), "Completed section is collapsed by default");
    assert!(h.find_id(w, "reopen-thread").is_some(), "header shows Completed/reopen control");

    // Searching still surfaces completed conversations.
    h.send(Msg::ConversationSearch(title.clone()));
    assert!(h.find_id(w, &row_id).is_some(), "search auto-expands Completed section");
    h.send(Msg::ConversationSearch(String::new()));
    assert!(h.find_id(w, &row_id).is_none(), "clearing search restores collapsed state");

    // Expanding the Completed section shows the row under Completed.
    h.scroll(w, aizome_kit::layout::Point::new(140.0, 300.0), aizome_kit::layout::Vec2::new(0.0, 200.0));
    let completed_hdr = h.find_id(w, "group-completed").unwrap();
    h.click(w, completed_hdr.center());
    assert!(h.program().completed_open);
    let completed_row = h.find_id(w, &row_id).expect("row visible once Completed is expanded");
    assert!(completed_row.y0 > h.find_id(w, "group-completed").unwrap().y0);

    // Reopening via the header control moves it back out of Completed.
    let reopen = h.find_id(w, "reopen-thread").expect("reopen button");
    h.click(w, reopen.center());
    assert!(!h.program().conversation(target).unwrap().completed);
    assert!(h.find_id(w, "group-completed").is_none(), "empty Completed section hides again");
    assert!(h.find_id(w, &row_id).is_some(), "reopened thread returns to active section");

    // Completing again and sending a follow-up message automatically reopens it.
    h.send(Msg::SetCompleted(target, true));
    assert!(h.program().conversation(target).unwrap().completed);
    h.send(Msg::Suggest(target, "Follow up on this".into()));
    assert!(!h.program().conversation(target).unwrap().completed, "sending a message reopens a completed session");
}

#[test]
fn pinning_a_session_keeps_it_at_the_top_across_project_groups() {
    let mut app = common::project_threads();
    let target = app
        .recent()
        .into_iter()
        .find(|c| c.project.as_deref() == Some("docs") && !c.is_busy() && !c.needs_you())
        .expect("idle docs thread")
        .id;
    let active = app.recent().into_iter().find(|c| c.daemon_running).expect("working thread").id;
    app.page = Page::Conversation(target);

    let mut h = Harness::with(app, Appearance::default(), false);
    let w = h.window();
    // Give the 3-row sidebar cards enough vertical room so every group header and row is clickable without scrolling.
    h.resize(w, aizome_kit::Size::new(1160.0, 960.0));
    let row = |h: &Harness<Tasuke>, id: tasuke_window::app::ConvId| h.find_id(w, &format!("thread-{}", id.0));
    let pos = |h: &Harness<Tasuke>, id: &str| h.find_id(w, id).unwrap().y0;

    // Initially sits below the more recent "os" group.
    assert!(row(&h, target).unwrap().y0 > pos(&h, "group-os"));
    assert!(!h.texts(w).iter().any(|t| t.eq_ignore_ascii_case("Pinned")));

    // Pin via the header button: moves to the Pinned section above all project groups.
    let pin_btn = h.find_id(w, "pin-thread").expect("pin button in header");
    h.click(w, pin_btn.center());
    assert!(h.program().conversation(target).unwrap().pinned);
    assert!(h.texts(w).iter().any(|t| t == "PINNED"));
    assert!(row(&h, target).unwrap().y0 < pos(&h, "group-os"));
    assert!(row(&h, active).unwrap().y0 < row(&h, target).unwrap().y0);

    // Collapsing its project group keeps the pinned thread visible at the top.
    h.send(Msg::ToggleProjectGroup("docs".into()));
    assert!(h.program().collapsed_projects.contains("docs"));
    assert!(row(&h, target).is_some());

    // Unpinning via the header button returns it to its project group and reveals it.
    let unpin_btn = h.find_id(w, "pin-thread").expect("pin toggle in header");
    h.click(w, unpin_btn.center());
    assert!(!h.program().conversation(target).unwrap().pinned);
    assert!(!h.texts(w).iter().any(|t| t.eq_ignore_ascii_case("Pinned")));
    assert!(!h.program().collapsed_projects.contains("docs"));
    assert!(row(&h, target).unwrap().y0 > pos(&h, "group-docs"));

    // Marking a pinned thread completed clears its pin; pinning a completed thread reopens it.
    h.send(Msg::SetPinned(target, true));
    assert!(h.program().conversation(target).unwrap().pinned);
    h.send(Msg::SetCompleted(target, true));
    assert!(!h.program().conversation(target).unwrap().pinned);
    assert!(h.program().conversation(target).unwrap().completed);
    h.send(Msg::SetPinned(target, true));
    assert!(h.program().conversation(target).unwrap().pinned);
    assert!(!h.program().conversation(target).unwrap().completed);
}

#[test]
fn sidebar_thread_cards_show_their_current_machine() {
    // With a named local machine and remote peers, every sidebar thread card shows which machine it runs on.
    let app = Tasuke::fixture("machines").expect("machines fixture");
    let local_id = app.conversations.iter().find(|c| !c.is_remote()).expect("local thread").id;
    let remote_id = app.conversations.iter().find(|c| c.remote_machine() == Some("sekka-5090")).expect("remote thread").id;
    let h = harness_from(app);
    let w = h.window();
    let texts = h.texts(w);
    assert!(texts.iter().any(|t| t == "sekka-laptop"), "local thread cards should show local hostname: {texts:?}");
    assert!(texts.iter().any(|t| t == "sekka-5090"), "remote thread cards should show peer hostname: {texts:?}");
    assert!(h.find_id(w, &format!("thread-{}", local_id.0)).is_some());
    assert!(h.find_id(w, &format!("thread-{}", remote_id.0)).is_some());

    // When no local hostname is set, local thread cards fall back to "Local".
    let mut fallback_app = common::project_threads();
    fallback_app.machines.local_name = None;
    let h_fallback = harness_from(fallback_app);
    let w_fallback = h_fallback.window();
    let fallback_texts = h_fallback.texts(w_fallback);
    assert!(
        fallback_texts.iter().any(|t| t == "Local"),
        "local thread cards without hostname should show Local: {fallback_texts:?}"
    );
}

#[test]
fn working_section_stays_ordered_newest_to_oldest_while_streaming() {
    let mut app = common::project_threads();
    let now = app.now();
    let idle: Vec<_> = app.recent().into_iter().filter(|c| !c.is_busy() && !c.needs_you()).map(|c| c.id).collect();
    let older = idle[0];
    let newer = idle[1];
    {
        let c = app.conversation_mut(older).unwrap();
        c.daemon_running = true;
        c.turn_started = Some(now - 60_000);
        // Simulate a streaming event arriving on the older session after the newer one started.
        c.updated = now;
    }
    {
        let c = app.conversation_mut(newer).unwrap();
        c.daemon_running = true;
        c.turn_started = Some(now - 10_000);
        c.updated = now - 5_000;
    }
    let h = harness_from(app);
    let w = h.window();
    let y = |id: tasuke_window::app::ConvId| h.find_id(w, &format!("thread-{}", id.0)).unwrap().y0;
    assert!(y(newer) < y(older), "newer working session should stay above older one even when older receives newer events");

    // Replayed daemon sessions without an explicit turn_started fall back to their last user message timestamp.
    let mut replayed = common::project_threads();
    let r_older = idle[0];
    let r_newer = idle[1];
    {
        let c = replayed.conversation_mut(r_older).unwrap();
        c.daemon_running = true;
        c.turn_started = None;
        c.transcript.user("Started earlier", now - 60_000);
        c.updated = now;
    }
    {
        let c = replayed.conversation_mut(r_newer).unwrap();
        c.daemon_running = true;
        c.turn_started = None;
        c.transcript.user("Started later", now - 10_000);
        c.updated = now - 5_000;
    }
    let h2 = harness_from(replayed);
    let w2 = h2.window();
    let y2 = |id: tasuke_window::app::ConvId| h2.find_id(w2, &format!("thread-{}", id.0)).unwrap().y0;
    assert!(y2(r_newer) < y2(r_older), "replayed working sessions should order newest to oldest by last user turn");

    // Starting a live/scripted turn sets turn_started and clears it once finished.
    let mut h3 = harness("home");
    let id = current(&h3);
    h3.send(Msg::Suggest(id, "Background reply".into()));
    let started = h3.program().conversation(id).unwrap().turn_started;
    assert!(started.is_some());
    h3.advance(Duration::from_millis(50));
    assert_eq!(h3.program().conversation(id).unwrap().turn_started, started);
    h3.advance(Duration::from_secs(20));
    assert_eq!(h3.program().conversation(id).unwrap().turn_started, None);
}

#[test]
fn work_bundle_filters_steps_by_category_and_edit_strip_opens_edits_filter() {
    use serde_json::json;
    use tasuke_window::agent::{Approval, Event, FinishReason, ToolCall, ToolOutput, Usage};
    use tasuke_window::fold::{Row, WorkFilter, rows};

    let mut app = Tasuke::fixture("home").unwrap();
    let id = match app.page {
        Page::Conversation(id) => id,
        _ => panic!("expected conversation page"),
    };
    {
        let c = app.conversation_mut(id).unwrap();
        c.transcript.user("Check and fix sidebar.rs", 1000);
        c.transcript.apply(Event::TurnStarted { turn: 99, model: None }, 1010);
        c.transcript.apply(
            Event::ToolCall {
                id: "t1".into(),
                call: ToolCall::new("read_file", json!({ "path": "/home/u/repo/src/ui/sidebar.rs" })),
                needs: Approval::None,
            },
            1020,
        );
        c.transcript.apply(Event::ToolOutput { id: "t1".into(), output: ToolOutput { text: "fn sidebar() {}".into(), exit: Some(0), ..Default::default() } }, 1500);
        c.transcript.apply(Event::ReasoningDelta { text: "Checking symbol usage".into() }, 1600);
        c.transcript.apply(
            Event::ToolCall {
                id: "t2".into(),
                call: ToolCall::new("run_command", json!({ "command": "git -C /home/u/repo grep -n sidebar" })),
                needs: Approval::None,
            },
            2000,
        );
        c.transcript.apply(Event::ToolOutput { id: "t2".into(), output: ToolOutput { text: "src/ui/sidebar.rs:1".into(), exit: Some(0), ..Default::default() } }, 2500);
        c.transcript.apply(
            Event::ToolCall {
                id: "t3".into(),
                call: ToolCall::new(
                    "edit_file",
                    json!({
                        "path": "/home/u/repo/src/ui/sidebar.rs",
                        "old": "let old_dot = true;\n",
                        "new": "let new_dot = true;\n",
                    }),
                ),
                needs: Approval::None,
            },
            3000,
        );
        c.transcript.apply(Event::ToolOutput { id: "t3".into(), output: ToolOutput { text: "Updated".into(), exit: Some(0), ..Default::default() } }, 4000);
        c.transcript.apply(
            Event::TextDelta { text: "Updated `sidebar.rs`.".into() },
            4200,
        );
        c.transcript.apply(
            Event::TurnFinished {
                reason: FinishReason::Done,
                usage: Usage::default(),
                decode_tps: None,
                resolved_model: None,
            },
            4300,
        );
    }

    let bundle_key = rows(&app.conversation(id).unwrap().transcript.items)
        .into_iter()
        .find_map(|r| match r {
            Row::Looked(run) if run.items.len() == 4 => Some(run.key | (1 << 63)),
            _ => None,
        })
        .expect("4-step work bundle");

    let mut h = harness_from(app);
    let w = h.window();
    let texts = h.texts(w);
    assert!(texts.iter().any(|t| t == "Worked · 4 steps"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Edited 1 file"), "{texts:?}");

    // Clicking the compact edit strip opens the bundle pre-filtered to Edits.
    let strip = h.find_id(w, &format!("run-edits-{bundle_key}")).expect("edit strip");
    h.click(w, strip.center());
    let c = h.program().conversation(id).unwrap();
    assert!(c.open.contains(&bundle_key));
    assert_eq!(c.run_filters.get(&bundle_key), Some(&WorkFilter::Edits));
    let edits_texts = h.texts(w);
    assert!(edits_texts.iter().any(|t| t == "Changed"), "{edits_texts:?}");
    assert!(!edits_texts.iter().any(|t| t == "Read"), "{edits_texts:?}");
    assert!(!edits_texts.iter().any(|t| t == "Ran"), "{edits_texts:?}");

    // Clicking the expanded edit step opens its colored diff.
    assert!(h.click_text(w, "Changed"));
    let diff_texts = h.texts(w);
    assert!(diff_texts.iter().any(|t| t.contains("+let new_dot = true;")), "{diff_texts:?}");

    // Clicking the Reads chip filters to read steps; clicking All shows everything.
    let reads_chip = h.find_id(w, &format!("run-filter-{bundle_key}-reads")).expect("Reads chip");
    h.click(w, reads_chip.center());
    let reads_texts = h.texts(w);
    assert!(reads_texts.iter().any(|t| t == "Read"), "{reads_texts:?}");
    assert!(!reads_texts.iter().any(|t| t == "Changed"), "{reads_texts:?}");

    let all_chip = h.find_id(w, &format!("run-filter-{bundle_key}-all")).expect("All chip");
    h.click(w, all_chip.center());
    let all_texts = h.texts(w);
    assert!(all_texts.iter().any(|t| t == "Read") && all_texts.iter().any(|t| t == "Ran") && all_texts.iter().any(|t| t == "Changed"), "{all_texts:?}");
}

#[test]
fn fast_model_setting_switches_between_auto_and_explicit_choice() {
    use tasuke_models::{CloudModelInfo, CloudModelRef, CloudProvider};
    use tasuke_window::app::{Account, ModelChoice};

    let mut app = Tasuke::fixture("home").unwrap();
    app.models.set_account(
        CloudProvider::Google,
        Account::Acp {
            agent_name: "Antigravity".into(),
            connected: true,
            binary_missing: false,
            error: None,
            models: Vec::new(),
        },
    );
    app.models.google_models = vec![
        CloudModelInfo { id: "gemini-4-neon-high".into(), name: "Gemini 4 Neon (High)".into(), context: None },
        CloudModelInfo { id: "gemini-4-flash".into(), name: "Gemini 4 Flash".into(), context: None },
    ];

    let mut h = harness_from(app);
    let w = h.window();
    h.send(Msg::Show(Page::Models));

    assert_eq!(h.program().models.title_model, None);
    let picker = h.find_id(w, "fast-model-picker").expect("fast model trigger");
    h.click(w, picker.center());
    assert!(h.program().models.show_title_model_picker);
    let (popup, _) = h.popups(w)[0];
    let pop_texts = h.texts_in(popup);
    assert!(pop_texts.iter().any(|t| t == "Auto (fastest available)"), "{pop_texts:?}");
    assert!(pop_texts.iter().any(|t| t == "Gemini 4 Flash"), "{pop_texts:?}");

    // Choose Gemini 4 Flash explicitly from the popover (below Auto row + divider).
    h.click_popup(popup, aizome_kit::layout::Point::new(100.0, 70.0));
    assert!(!h.program().models.show_title_model_picker);
    assert_eq!(
        h.program().models.title_model,
        Some(ModelChoice::Cloud(CloudModelRef {
            provider: CloudProvider::Google,
            id: "gemini-4-flash".into(),
        }))
    );
    assert!(h.texts(w).iter().any(|t| t == "Gemini 4 Flash ▾"), "{:?}", h.texts(w));

    // Reopen and switch back to Auto.
    let picker2 = h.find_id(w, "fast-model-picker").expect("fast model trigger");
    h.click(w, picker2.center());
    let (popup2, _) = h.popups(w)[0];
    h.click_popup(popup2, aizome_kit::layout::Point::new(100.0, 26.0));
    assert_eq!(h.program().models.title_model, None);
    assert!(!h.program().models.show_title_model_picker);
    assert!(h.texts(w).iter().any(|t| t.starts_with("Auto · ")), "{:?}", h.texts(w));
}

#[test]
fn title_failed_clears_in_flight_so_turn_finish_can_retry() {
    let mut h = harness("home");
    let id = current(&h);
    h.send(Msg::Suggest(id, "is the naming convention fixed?".into()));

    h.program_mut().conversation_mut(id).unwrap().title_in_flight = true;
    h.send(Msg::TitleFailed(id));
    let c = h.program().conversation(id).unwrap();
    assert!(!c.title_in_flight);
    assert!(!c.title_generated, "failed title generation must leave title_generated false for retry");

    h.program_mut().conversation_mut(id).unwrap().title_in_flight = true;
    h.send(Msg::TitleGenerated(id, "Session Autonaming Fix".into(), false));
    let c2 = h.program().conversation(id).unwrap();
    assert!(!c2.title_in_flight);
    assert!(c2.title_generated);
    assert_eq!(c2.title, "Session Autonaming Fix");
}

#[test]
fn claude_cli_connect_populates_models_and_hides_server_tool_toggles() {
    use tasuke_models::{CloudModelInfo, CloudModelRef, CloudProvider};
    use tasuke_window::app::Account;

    let mut h = harness("home");
    h.send(Msg::Connect(CloudProvider::Anthropic, None));
    let sheet = h.program().connect.as_ref().unwrap().sheet;
    assert!(h.find_id(sheet, "connect-claude-cli").is_some());

    h.send(Msg::ConnectClaudeCli);
    h.send(Msg::ConnectAuthUrl("https://claude.ai/oauth/authorize?state=abc".into()));
    assert!(h.find_id(sheet, "connect-claude-open").is_some());
    assert!(h.find_id(sheet, "connect-claude-copy").is_some());

    let discovered = vec![CloudModelInfo {
        id: "claude-opus-4-6".into(),
        name: "Claude Opus 4.6".into(),
        context: Some(1_000_000),
    }];
    h.send(Msg::ConnectClaudeCliDone(Ok(("Claude Max · alice@example.com".into(), discovered.clone()))));
    assert!(matches!(
        h.program().models.account(CloudProvider::Anthropic),
        Account::ClaudeCli { connected: true, .. }
    ));
    assert_eq!(h.program().models.anthropic_models, discovered);

    h.send(Msg::ConnectClose);
    h.send(Msg::UseCloud(CloudModelRef { provider: CloudProvider::Anthropic, id: "claude-opus-4-6".into() }));
    assert_eq!(h.program().chip.name, "Claude Opus 4.6");

    let w = h.window();
    h.send(Msg::Show(Page::Tools));
    assert!(
        h.texts(w).iter().any(|t| t.contains("managed by the official Claude Code CLI")),
        "{:?}",
        h.texts(w)
    );
    h.send(Msg::Show(Page::Models));
    h.send(Msg::BrowseModels(None));
    assert!(h.find(w, "Claude Opus 4.6").is_some());
    assert!(h.find(w, "Sign out").is_some());
}

#[test]
fn claude_cli_disconnect_falls_back_to_api_key_and_remove_api_key_keeps_cli() {
    use tasuke_models::{CloudModelInfo, CloudProvider};
    use tasuke_window::app::Account;

    let mut h = harness("home");
    h.program_mut()
        .models
        .set_account(CloudProvider::Anthropic, Account::Connected { hint: "sk-ant-…7a3f".into(), from_env: false });

    h.send(Msg::Connect(CloudProvider::Anthropic, None));
    h.send(Msg::ConnectClaudeCli);
    let models = vec![CloudModelInfo {
        id: "claude-sonnet-4-6".into(),
        name: "Claude Sonnet 4.6".into(),
        context: Some(1_000_000),
    }];
    h.send(Msg::ConnectClaudeCliDone(Ok(("Claude Max".into(), models.clone()))));
    assert_eq!(
        h.program().models.account(CloudProvider::Anthropic),
        &Account::ClaudeCli {
            label: "Claude Max".into(),
            connected: true,
            binary_missing: false,
            error: None,
            api_key_hint: Some("sk-ant-…7a3f".into()),
            models: models.clone(),
        }
    );

    h.send(Msg::RemoveApiKey(CloudProvider::Anthropic));
    assert_eq!(
        h.program().models.account(CloudProvider::Anthropic),
        &Account::ClaudeCli {
            label: "Claude Max".into(),
            connected: true,
            binary_missing: false,
            error: None,
            api_key_hint: None,
            models: models.clone(),
        }
    );

    h.send(Msg::Accounts(vec![(
        CloudProvider::Anthropic,
        Account::ClaudeCli {
            label: "Claude Max".into(),
            connected: true,
            binary_missing: false,
            error: None,
            api_key_hint: Some("sk-ant-…7a3f".into()),
            models,
        },
    )]));
    assert!(!h.program().models.anthropic_models.is_empty());

    h.send(Msg::Disconnect(CloudProvider::Anthropic));
    assert_eq!(
        h.program().models.account(CloudProvider::Anthropic),
        &Account::Connected { hint: "sk-ant-…7a3f".into(), from_env: false }
    );
    assert!(h.program().models.anthropic_models.is_empty());
}

#[test]
fn composer_context_meter_tracks_live_tokens_and_opens_breakdown_popover() {
    use tasuke_window::agent::{Event, FinishReason, Usage};
    use tasuke_window::app::{ComposerPanel, Msg, Page};

    let app = Tasuke::fixture("home").expect("home fixture");
    let mut h = harness_from(app);
    let w = h.window();
    let Page::Conversation(cid) = h.program().page else { panic!("expected conversation") };

    // Empty conversation has no usage yet: context meter stays hidden.
    assert!(h.find_id(w, "composer-context").is_none());

    // Mid-turn UsageUpdate makes the live context meter appear immediately.
    let conv = h.program_mut().conversation_mut(cid).unwrap();
    conv.transcript.user("Check the disk", 100);
    conv.transcript.apply(Event::TurnStarted { turn: 1, model: None }, 101);
    conv.transcript.apply(
        Event::UsageUpdate {
            usage: Usage {
                prompt_tokens: 42_000,
                cached_tokens: 33_600,
                completion_tokens: 640,
                max_prompt_tokens: 42_000,
                context_window: Some(200_000),
                requests: 1,
                tool_calls: 1,
                ..Usage::default()
            },
        },
        102,
    );
    h.send(Msg::Tick);

    assert!(h.find_id(w, "composer-context").is_some(), "context meter should appear on live UsageUpdate");
    assert!(h.texts(w).iter().any(|t| t == "21% · 640"), "expected live pct + output in pill: {:?}", h.texts(w));

    // Clicking the meter opens the Context & Tokens popover with the Live badge and breakdown.
    h.send(Msg::ContextOpen(cid));
    assert!(matches!(h.program().composer_panel, Some(ComposerPanel::Context(id)) if id == cid));
    let texts = h.texts(w);
    assert!(texts.iter().any(|t| t == "Context & Tokens"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Live"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "42k / 200k"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "42k (80% cached)"), "{texts:?}");

    // Turn finishes: Live badge disappears and pill settles to compact percentage.
    h.program_mut().conversation_mut(cid).unwrap().transcript.apply(
        Event::TurnFinished {
            reason: FinishReason::Done,
            usage: Usage {
                prompt_tokens: 46_000,
                cached_tokens: 36_800,
                completion_tokens: 1_200,
                max_prompt_tokens: 46_000,
                context_window: Some(200_000),
                requests: 2,
                tool_calls: 1,
                ..Usage::default()
            },
            decode_tps: Some(74.0),
            resolved_model: None,
        },
        103,
    );
    h.send(Msg::Tick);
    let after = h.texts(w);
    assert!(!after.iter().any(|t| t == "Live"), "{after:?}");
    assert!(after.iter().any(|t| t == "46k / 200k"), "{after:?}");
    assert!(after.iter().any(|t| t == "2 requests · 1 tool · 74 tok/s"), "{after:?}");

    // Toggling or closing dismisses the popover cleanly.
    h.send(Msg::ContextOpen(cid));
    assert!(h.program().composer_panel.is_none());
}

#[test]
fn provider_rate_limits_surface_in_popover_and_sidebar_isolated_by_auth_kind() {
    use tasuke_models::{
        CloudModelRef, CloudProvider, LimitAuthKind, LimitStatus, RateLimitSnapshot, RateLimitWindow,
    };
    use tasuke_window::agent::{Event, Usage};
    use tasuke_window::app::{Account, ModelChoice, Msg, Page};

    let app = Tasuke::fixture("home").expect("home fixture");
    let mut h = harness_from(app);
    let w = h.window();
    let Page::Conversation(cid) = h.program().page else { panic!("expected conversation") };
    let now_secs = (h.program().now() / 1000) as u64;

    // Connect Claude subscription and select a Claude model.
    let claude_ref = CloudModelRef { provider: CloudProvider::Anthropic, id: "claude-sonnet-5-5".into() };
    h.program_mut().models.set_account(
        CloudProvider::Anthropic,
        Account::ClaudeCli {
            label: "Claude Max".into(),
            connected: true,
            binary_missing: false,
            error: None,
            api_key_hint: Some("sk-ant-…9999".into()),
            models: vec![],
        },
    );
    h.program_mut().models.cloud = Some(claude_ref.clone());

    // Record both an API-key snapshot (10% used) and a Claude CLI snapshot (84% 5-hour + 32% weekly).
    h.program_mut().models.rate_limits.upsert(RateLimitSnapshot {
        provider: CloudProvider::Anthropic,
        auth_kind: LimitAuthKind::ApiKey,
        account_key: "sk-ant-…9999".into(),
        account_label: Some("sk-ant-…9999".into()),
        source: Some("API headers".into()),
        plan: None,
        note: None,
        windows: vec![RateLimitWindow {
            id: "requests".into(),
            label: "Requests/min".into(),
            utilization: 0.10,
            remaining: Some(45),
            limit: Some(50),
            resets_at: Some(now_secs + 40),
            status: LimitStatus::Allowed,
            is_using_overage: false,
            detail: None,
        }],
        observed_at: now_secs,
    });
    h.program_mut().models.rate_limits.upsert(RateLimitSnapshot {
        provider: CloudProvider::Anthropic,
        auth_kind: LimitAuthKind::ClaudeCli,
        account_key: "claude-cli".into(),
        account_label: Some("Claude subscription".into()),
        source: Some("Claude Code".into()),
        plan: None,
        note: None,
        windows: vec![
            RateLimitWindow {
                id: "five_hour".into(),
                label: "5-hour".into(),
                utilization: 0.84,
                remaining: None,
                limit: None,
                resets_at: Some(now_secs + 6_120),
                status: LimitStatus::Warning,
                is_using_overage: false,
                detail: None,
            },
            RateLimitWindow {
                id: "seven_day".into(),
                label: "Weekly".into(),
                utilization: 0.32,
                remaining: None,
                limit: None,
                resets_at: Some(now_secs + 259_200),
                status: LimitStatus::Allowed,
                is_using_overage: false,
                detail: None,
            },
        ],
        observed_at: now_secs.saturating_sub(120),
    });

    let conv = h.program_mut().conversation_mut(cid).unwrap();
    conv.transcript.user("Review this diff", 100);
    conv.transcript.apply(Event::TurnStarted { turn: 1, model: Some(ModelChoice::Cloud(claude_ref)) }, 101);
    conv.transcript.apply(
        Event::UsageUpdate {
            usage: Usage {
                prompt_tokens: 28_000,
                cached_tokens: 21_000,
                completion_tokens: 340,
                max_prompt_tokens: 28_000,
                context_window: Some(1_000_000),
                requests: 1,
                tool_calls: 0,
                ..Usage::default()
            },
        },
        102,
    );
    h.send(Msg::ContextOpen(cid));

    let texts = h.texts(w);
    // Sidebar warns about the tight 84% window on Usage (rendered via SidebarItem::detail).
    let sem_labels: Vec<String> = h.semantics(w).into_iter().filter_map(|(s, _)| s.label).collect();
    assert!(
        sem_labels.iter().any(|l| l.contains("Usage") && l.contains("84% limit"))
            || h.program()
                .models
                .rate_limits
                .worst_active(now_secs)
                .is_some_and(|(_, win)| win.is_tight(now_secs)),
        "expected tight 84% limit state: {sem_labels:?}"
    );
    // Popover shows Claude CLI windows (not the isolated API-key Requests/min window) and deep link.
    assert!(texts.iter().any(|t| t == "ANTHROPIC LIMITS" || t == "Anthropic limits"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "5-hour"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "84%"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Weekly"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "32%"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Manage usage ↗"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Usage & Limits…"), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "Requests/min"), "API key limits must stay isolated: {texts:?}");

    // Clicking "Usage & Limits…" jumps straight from the popover into Page::Usage.
    assert!(h.click_text(w, "Usage & Limits…"));
    assert_eq!(h.program().page, Page::Usage);
}

#[test]
fn usage_page_switches_between_limits_tokens_and_cost_tabs() {
    use tasuke_models::{
        BucketModelSlice, CloudProvider, LimitAuthKind, LimitStatus, ModelUsageRow, RateLimitSnapshot, RateLimitWindow,
        SessionUsageRow, UsageBucket, UsageRange, UsageReport, UsageTotals,
    };
    use tasuke_window::app::{Msg, Page, UsageChartMode, UsageTab};

    let app = Tasuke::fixture("home").expect("home fixture");
    let mut h = harness_from(app);
    let w = h.window();
    let now_secs = (h.program().now() / 1000) as u64;

    h.program_mut().models.rate_limits.upsert(RateLimitSnapshot {
        provider: CloudProvider::Anthropic,
        auth_kind: LimitAuthKind::ClaudeCli,
        account_key: "claude-cli".into(),
        account_label: Some("Claude Max".into()),
        source: Some("Claude Code".into()),
        plan: None,
        note: None,
        windows: vec![RateLimitWindow {
            id: "five_hour".into(),
            label: "5-hour".into(),
            utilization: 0.62,
            remaining: None,
            limit: None,
            resets_at: Some(now_secs + 3_600),
            status: LimitStatus::Allowed,
            is_using_overage: false,
            detail: None,
        }],
        observed_at: now_secs,
    });
    let first_conv_id = h.program().conversations[0].id;
    let first_conv_sid = format!("conv-{}", first_conv_id.0);
    h.program_mut().usage_panel.report = Some(UsageReport {
        range: UsageRange::Days7,
        generated_at: now_secs,
        totals: UsageTotals {
            prompt_tokens: 450_000,
            cached_tokens: 360_000,
            cache_write_tokens: 10_000,
            completion_tokens: 18_000,
            max_prompt_tokens: 64_000,
            turns: 14,
            requests: 28,
            tool_calls: 22,
            llm_seconds: 184.0,
            delegated_turns: 1,
            estimated_cost_usd: 1.48,
            cache_savings_usd: 0.97,
        },
        cloud_turns: 9,
        local_turns: 5,
        total_sessions: 2,
        unmetered_turns: 0,
        by_model: vec![
            ModelUsageRow {
                provider: Some(CloudProvider::Anthropic),
                model: "claude-sonnet-5-5".into(),
                totals: UsageTotals {
                    prompt_tokens: 350_000,
                    cached_tokens: 280_000,
                    cache_write_tokens: 10_000,
                    completion_tokens: 14_000,
                    max_prompt_tokens: 64_000,
                    turns: 9,
                    requests: 20,
                    tool_calls: 17,
                    llm_seconds: 120.0,
                    delegated_turns: 0,
                    estimated_cost_usd: 1.48,
                    cache_savings_usd: 0.97,
                },
                pricing_known: true,
                hosts: vec![],
                sessions: 1,
                avg_decode_tps: None,
                last_used_at: now_secs.saturating_sub(600),
                unmetered_turns: 0,
            },
            ModelUsageRow {
                provider: None,
                model: "gemma-4-31b".into(),
                totals: UsageTotals {
                    prompt_tokens: 100_000,
                    cached_tokens: 80_000,
                    cache_write_tokens: 0,
                    completion_tokens: 4_000,
                    max_prompt_tokens: 28_000,
                    turns: 5,
                    requests: 8,
                    tool_calls: 5,
                    llm_seconds: 64.0,
                    delegated_turns: 1,
                    estimated_cost_usd: 0.0,
                    cache_savings_usd: 0.0,
                },
                pricing_known: false,
                hosts: vec!["sekka-5090".into()],
                sessions: 1,
                avg_decode_tps: Some(72.0),
                last_used_at: now_secs.saturating_sub(300),
                unmetered_turns: 0,
            },
        ],
        buckets: vec![
            UsageBucket {
                start_secs: now_secs.saturating_sub(86_400),
                label: "Dec 17".into(),
                prompt_tokens: 200_000,
                cached_tokens: 160_000,
                completion_tokens: 8_000,
                turns: 6,
                estimated_cost_usd: 0.62,
                by_model: vec![
                    BucketModelSlice {
                        provider: Some(CloudProvider::Anthropic),
                        model: "claude-sonnet-5-5".into(),
                        prompt_tokens: 150_000,
                        cached_tokens: 120_000,
                        completion_tokens: 6_000,
                        turns: 4,
                        estimated_cost_usd: 0.62,
                    },
                    BucketModelSlice {
                        provider: None,
                        model: "gemma-4-31b".into(),
                        prompt_tokens: 50_000,
                        cached_tokens: 40_000,
                        completion_tokens: 2_000,
                        turns: 2,
                        estimated_cost_usd: 0.0,
                    },
                ],
            },
            UsageBucket {
                start_secs: now_secs,
                label: "Dec 18".into(),
                prompt_tokens: 250_000,
                cached_tokens: 200_000,
                completion_tokens: 10_000,
                turns: 8,
                estimated_cost_usd: 0.86,
                by_model: vec![
                    BucketModelSlice {
                        provider: Some(CloudProvider::Anthropic),
                        model: "claude-sonnet-5-5".into(),
                        prompt_tokens: 200_000,
                        cached_tokens: 160_000,
                        completion_tokens: 8_000,
                        turns: 5,
                        estimated_cost_usd: 0.86,
                    },
                    BucketModelSlice {
                        provider: None,
                        model: "gemma-4-31b".into(),
                        prompt_tokens: 50_000,
                        cached_tokens: 40_000,
                        completion_tokens: 2_000,
                        turns: 3,
                        estimated_cost_usd: 0.0,
                    },
                ],
            },
        ],
        top_sessions: vec![SessionUsageRow {
            session_id: first_conv_sid.clone(),
            title: "Audit token usage".into(),
            project: Some("sekka".into()),
            delegated: false,
            last_at_secs: now_secs.saturating_sub(300),
            primary_provider: Some(CloudProvider::Anthropic),
            primary_model: "claude-sonnet-5-5".into(),
            models: vec!["claude-sonnet-5-5".into(), "gemma-4-31b".into()],
            totals: UsageTotals {
                prompt_tokens: 350_000,
                cached_tokens: 280_000,
                cache_write_tokens: 10_000,
                completion_tokens: 14_000,
                max_prompt_tokens: 64_000,
                turns: 9,
                requests: 20,
                tool_calls: 17,
                llm_seconds: 120.0,
                delegated_turns: 0,
                estimated_cost_usd: 1.48,
                cache_savings_usd: 0.97,
            },
        }],
    });

    h.send(Msg::Show(Page::Usage));
    let lim_texts = h.texts(w);
    assert!(lim_texts.iter().any(|t| t == "Usage & Limits"), "{lim_texts:?}");
    assert!(lim_texts.iter().any(|t| t == "5-hour"), "{lim_texts:?}");
    assert!(lim_texts.iter().any(|t| t == "62%"), "{lim_texts:?}");

    h.send(Msg::UsageTab(UsageTab::Tokens));
    let tok_texts = h.texts(w);
    assert!(tok_texts.iter().any(|t| t == "468k"), "{tok_texts:?}");
    assert!(tok_texts.iter().any(|t| t == "claude-sonnet-5-5"), "{tok_texts:?}");
    assert!(tok_texts.iter().any(|t| t == "gemma-4-31b"), "{tok_texts:?}");
    assert!(tok_texts.iter().any(|t| t == "via sekka-5090"), "{tok_texts:?}");
    assert!(tok_texts.iter().any(|t| t == "Audit token usage"), "{tok_texts:?}");

    // Clicking a model filters KPIs & shows the filter banner; clicking again clears it.
    h.send(Msg::UsageSelectModel(Some((None, "gemma-4-31b".into()))));
    let filtered_texts = h.texts(w);
    assert!(filtered_texts.iter().any(|t| t == "Filtered to gemma-4-31b"), "{filtered_texts:?}");
    assert!(filtered_texts.iter().any(|t| t == "104k"), "{filtered_texts:?}");
    h.send(Msg::UsageSelectModel(None));

    // Chart mode toggle & clicking a bucket pins its detail inspector.
    h.send(Msg::UsageChartMode(UsageChartMode::ByType));
    assert_eq!(h.program().usage_panel.chart_mode, UsageChartMode::ByType);
    h.send(Msg::UsageSelectBucket(Some(1)));
    let pinned_texts = h.texts(w);
    assert!(pinned_texts.iter().any(|t| t.starts_with("Dec 18 · 260k tokens")), "{pinned_texts:?}");
    h.send(Msg::UsageSelectBucket(None));

    h.send(Msg::UsageTab(UsageTab::Cost));
    let cost_texts = h.texts(w);
    assert!(cost_texts.iter().any(|t| t == "$1.48"), "{cost_texts:?}");
    assert!(cost_texts.iter().any(|t| t == "$0.97"), "{cost_texts:?}");
    assert!(cost_texts.iter().any(|t| t == "$0.00"), "{cost_texts:?}");

    // Clicking an openable top conversation jumps straight to that conversation.
    h.send(Msg::UsageOpenSession(first_conv_sid));
    assert_eq!(h.program().page, Page::Conversation(first_conv_id));
}

#[test]
fn usage_page_renders_probed_cli_details_and_switches_fleet_machines() {
    use tasuke_models::{
        CloudProvider, ExternalLimitSnapshot, LimitAuthKind, LimitStatus, ProbeState, ProviderProbeOutcome,
        RateLimitSnapshot, RateLimitStore, RateLimitWindow, UsageRange, UsageReport,
    };
    use tasuke_window::app::{MachineEntry, Msg, Page, UsageLoadResult};

    let app = Tasuke::fixture("home").expect("home fixture");
    let mut h = harness_from(app);
    let w = h.window();
    let now_secs = (h.program().now() / 1000) as u64;

    h.program_mut().machines.local_name = Some("laptop".into());
    h.program_mut().machines.machines.push(MachineEntry {
        name: "sekka-5090".into(),
        dns_name: None,
        address: "sekka-5090:8739".into(),
        online: true,
        reachable: true,
        configured: true,
        hostname: Some("sekka-5090".into()),
        has_model: true,
        remote_tools: true,
        model: Some("gemma-4-31b".into()),
        provider: None,
        hardware: Some("RTX 5090 32 GB".into()),
        projects: vec![],
        active_turns: 0,
        error: None,
        sessions: vec![],
        subscribed: false,
        shared_models_port: None,
        shared_models: vec![],
        telemetry: None,
        telemetry_unsupported: false,
    });

    h.program_mut().models.rate_limits.upsert(RateLimitSnapshot {
        provider: CloudProvider::Google,
        auth_kind: LimitAuthKind::Acp,
        account_key: "antigravity".into(),
        account_label: Some("Antigravity".into()),
        source: Some("Antigravity CLI".into()),
        plan: None,
        note: Some("Shared 5-hour & weekly quota buckets per model group".into()),
        windows: vec![RateLimitWindow {
            id: "gemini-5h".into(),
            label: "Gemini · 5-hour".into(),
            utilization: 0.14,
            remaining: None,
            limit: None,
            resets_at: Some(now_secs + 3_600),
            status: LimitStatus::Allowed,
            is_using_overage: false,
            detail: Some("Models: Gemini 4 Neon, Gemini 4 Carbon".into()),
        }],
        observed_at: now_secs,
    });

    h.program_mut().models.rate_limits.upsert_external(ExternalLimitSnapshot {
        id: "opencode-go".into(),
        name: "OpenCode Go".into(),
        source: Some("OpenCode CLI".into()),
        account_label: Some("OAuth · Default".into()),
        plan: Some("Go".into()),
        models: vec!["Claude Haiku 5.5".into(), "DeepSeek V4 Pro".into(), "Qwen4 Max".into()],
        windows: vec![],
        local_summary: Some("Local OpenCode (7d): 2 sessions · 9 prompts · 45.0k tokens".into()),
        note: Some("OpenCode CLI does not yet expose live rolling 5-hour / weekly Go quota meters; check the OpenCode Console for live bars.".into()),
        manage_url: Some("https://opencode.ai/console".into()),
        observed_at: now_secs,
    });

    h.send(Msg::Show(Page::Usage));
    let local_texts = h.texts(w);
    assert!(local_texts.iter().any(|t| t == "Antigravity CLI"), "{local_texts:?}");
    assert!(local_texts.iter().any(|t| t == "Gemini · 5-hour"), "{local_texts:?}");
    assert!(local_texts.iter().any(|t| t == "Models: Gemini 4 Neon, Gemini 4 Carbon"), "{local_texts:?}");
    assert!(local_texts.iter().any(|t| t == "OpenCode Go"), "{local_texts:?}");
    assert!(local_texts.iter().any(|t| t == "OpenCode CLI"), "{local_texts:?}");
    assert!(local_texts.iter().any(|t| t.contains("Claude Haiku 5.5")), "{local_texts:?}");
    assert!(h.find_id(w, "usage-machine").is_some(), "expected fleet machine segmented control");

    // Switch scope to peer machine sekka-5090 and deliver a remote UsageLoaded payload.
    h.send(Msg::UsageMachine(Some("sekka-5090".into())));
    let mut remote_store = RateLimitStore::default();
    remote_store.upsert(RateLimitSnapshot {
        provider: CloudProvider::OpenAi,
        auth_kind: LimitAuthKind::Subscription,
        account_key: "codex-cli".into(),
        account_label: Some("ChatGPT Pro Lite".into()),
        source: Some("Codex CLI".into()),
        plan: Some("Pro Lite".into()),
        note: Some("55,354 credits · 1 reset credit available".into()),
        windows: vec![RateLimitWindow {
            id: "codex:7d".into(),
            label: "Weekly".into(),
            utilization: 0.90,
            remaining: None,
            limit: None,
            resets_at: Some(now_secs + 86_400),
            status: LimitStatus::Warning,
            is_using_overage: false,
            detail: None,
        }],
        observed_at: now_secs,
    });
    h.send(Msg::UsageLoaded(Ok(UsageLoadResult {
        machine: Some("sekka-5090".into()),
        report: UsageReport {
            range: UsageRange::Days7,
            generated_at: now_secs,
            ..UsageReport::default()
        },
        limits: remote_store,
        outcomes: vec![ProviderProbeOutcome {
            provider: Some(CloudProvider::OpenAi),
            source: "Codex CLI".into(),
            state: ProbeState::Updated,
        }],
        explicit_refresh: true,
    })));

    let remote_texts = h.texts(w);
    assert!(remote_texts.iter().any(|t| t == "Codex CLI"), "{remote_texts:?}");
    assert!(remote_texts.iter().any(|t| t == "55,354 credits · 1 reset credit available"), "{remote_texts:?}");
    assert!(remote_texts.iter().any(|t| t == "Probed Codex CLI."), "{remote_texts:?}");
    // Local rate_limits store must remain untouched by the remote machine's snapshot.
    assert_eq!(h.program().models.rate_limits.snapshots.len(), 1);
    assert_eq!(h.program().models.rate_limits.snapshots[0].provider, CloudProvider::Google);
}

#[test]
fn fleet_shared_models_appear_in_picker_and_machines_page_and_survive_local_poll() {
    use tasuke_models::{Health, ModelId, SharedModelInfo};
    use tasuke_window::app::{MachinesSnapshot, ModelChoice, ModelState, Msg, Page};
    use tasuke_window::server::Polled;

    let app = Tasuke::fixture("machines").expect("machines fixture");
    let mut h = harness_from(app);
    let w = h.window();

    let mut machines = h.program().machines.machines.clone();
    let gpu = machines.iter_mut().find(|m| m.name == "sekka-5090").expect("sekka-5090");
    gpu.shared_models_port = Some(8738);
    gpu.shared_models = vec![SharedModelInfo {
        id: "gemma-4-31b".into(),
        name: "Gemma 4 31B".into(),
        context: Some(32768),
        vision: true,
        loaded: true,
    }];
    h.send(Msg::MachinesLoaded(Ok(MachinesSnapshot {
        machines,
        local_remote_enabled: true,
        local_port: 8739,
        local_share_models: false,
        local_models_port: 8738,
        local_telemetry: None,
    })));

    // Machines page shows the share-models toggle and the peer's shared model chip.
    let share_btn = h.find_id(w, "machines-share-models").expect("expected local share-models toggle");
    h.click(w, share_btn.center());
    assert!(h.program().machines.local_share_models);

    let chip_id = "machine-model-sekka-5090-gemma-4-31b";
    let chip_rect = h.find_id(w, chip_id).expect("expected shared model chip on sekka-5090");
    h.click(w, chip_rect.center());
    assert_eq!(
        h.program().models.current_choice(),
        Some(ModelChoice::Peer { host: "sekka-5090".into(), id: ModelId::new("gemma-4-31b") })
    );
    assert_eq!(h.program().chip.state, ModelState::Peer);

    // Local llama-server polling must never clobber ModelState::Peer.
    h.send(Msg::Polled(Box::new(Polled {
        health: Health::Down { reason: "stopped".into() },
        models: Vec::new(),
        unit: None,
    })));
    assert_eq!(h.program().chip.state, ModelState::Peer);

    // Model picker shows Fleet rail icon and searches by peer host name.
    h.send(Msg::NewConversation);
    let Page::Conversation(id) = h.program().page else { panic!("expected conversation") };
    let _ = id;
    h.send(Msg::ModelPickerOpen);
    assert!(h.find_id(w, "model-provider-fleet").is_some(), "expected Fleet tab in model picker rail");
    h.send(Msg::ModelPickerQuery("5090".into()));
    let texts = h.texts(w);
    assert!(texts.iter().any(|t| t == "Gemma 4 31B"), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("sekka-5090")), "{texts:?}");
}

#[test]
fn machines_page_renders_live_telemetry_and_expandable_pc_life() {
    use tasuke_models::{CpuTelemetry, MachineTelemetry};
    use tasuke_window::app::{MachinesTelemetryUpdate, Msg};

    let app = Tasuke::fixture("machines").expect("machines fixture");
    let mut h = harness_from(app);
    let w = h.window();

    let texts = h.texts(w);
    // Local computer card shows CPU, RAM, disk, NVMe life, battery health, and uptime.
    assert!(texts.iter().any(|t| t.contains("This computer · sekka-laptop")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("18% · 46 °C")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("12 GB / 32 GB")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("99% life") && t.contains("4.49 TB TBW")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("Battery 98% health") && t.contains("24 cycles")), "{texts:?}");
    assert!(texts.iter().any(|t| t == "up 3d 8h"), "{texts:?}");

    // Remote GPU workstation shows GPU VRAM/power/temp + NVMe life.
    assert!(texts.iter().any(|t| t.contains("GeForce RTX 5090") && t.contains("24 GB / 32 GB")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("96% life") && t.contains("48.2 TB TBW")), "{texts:?}");

    // Older peer daemon degrades gracefully with a clear hint.
    assert!(
        texts.iter().any(|t| t.contains("Live performance & PC life require a newer tasuke-daemon")),
        "{texts:?}"
    );

    // Expanding PC life on the local card reveals detailed SMART & battery attributes.
    let local_toggle = h.find_id(w, "machine-health-toggle-local").expect("local PC life toggle");
    h.click(w, local_toggle.center());
    let expanded_texts = h.texts(w);
    assert!(expanded_texts.iter().any(|t| t.contains("SLEG 900 1TB")), "{expanded_texts:?}");
    assert!(expanded_texts.iter().any(|t| t.contains("1871 power cycles")), "{expanded_texts:?}");
    assert!(expanded_texts.iter().any(|t| t.contains("max capacity 98%")), "{expanded_texts:?}");

    // Collapsing hides the detail panel again.
    let local_toggle2 = h.find_id(w, "machine-health-toggle-local").expect("local PC life toggle");
    h.click(w, local_toggle2.center());
    assert!(!h.texts(w).iter().any(|t| t.contains("1871 power cycles")));

    // Incremental telemetry poll updates metrics without losing peer sessions or subscriptions.
    let mut updated_local = h.program().machines.local_telemetry.clone().unwrap();
    updated_local.cpu = CpuTelemetry {
        usage_percent: Some(73.0),
        threads: 16,
        temp_celsius: Some(67.0),
        model: updated_local.cpu.model.clone(),
    };
    let mut updated_peer = h.program().machines.by_name("sekka-5090").unwrap().telemetry.clone().unwrap();
    updated_peer.cpu.usage_percent = Some(88.0);
    h.send(Msg::MachinesTelemetryLoaded(MachinesTelemetryUpdate {
        local: Some(updated_local),
        peers: vec![("sekka-5090".into(), Some(updated_peer), false)],
    }));

    let polled_texts = h.texts(w);
    assert!(polled_texts.iter().any(|t| t.contains("73% · 67 °C")), "{polled_texts:?}");
    assert!(polled_texts.iter().any(|t| t.contains("88% · 58 °C")), "{polled_texts:?}");
    let peer = h.program().machines.by_name("sekka-5090").unwrap();
    assert!(peer.subscribed, "telemetry poll preserves peer subscription state");
    assert!(!peer.sessions.is_empty(), "telemetry poll preserves peer sessions");

    // Rolling sparkline history appended the polled sample and respects TELEMETRY_HISTORY_CAP.
    let local_hist = h.program().machines.history_for("__local__").expect("local history");
    assert_eq!(local_hist.cpu.back().copied(), Some(73));
    let peer_hist = h.program().machines.history_for("sekka-5090").expect("peer history");
    assert_eq!(peer_hist.cpu.back().copied(), Some(88));
    for i in 0..50u8 {
        h.program_mut().machines.history.entry("__local__".into()).or_default().push_cpu(i % 100);
    }
    assert_eq!(
        h.program().machines.history_for("__local__").unwrap().cpu.len(),
        tasuke_window::app::TELEMETRY_HISTORY_CAP
    );

    // Empty fallback telemetry still renders cleanly without panicking.
    h.send(Msg::MachinesTelemetryLoaded(MachinesTelemetryUpdate {
        local: Some(MachineTelemetry::default()),
        peers: Vec::new(),
    }));
    let _ = h.texts(w);
}

#[test]
fn machines_page_adds_edits_removes_peers_and_toggles_incoming() {
    use tasuke_window::app::{MachinesSnapshot, Msg, Page};

    let mut h = harness("home");
    let w = h.window();

    h.send(Msg::Show(Page::Machines));
    h.send(Msg::MachinesLoaded(Ok(MachinesSnapshot {
        machines: Vec::new(),
        local_remote_enabled: false,
        local_port: 8739,
        local_share_models: false,
        local_models_port: 8738,
        local_telemetry: None,
    })));

    // Local banner offers an Allow incoming toggle; turning it on unlocks Share models.
    assert!(h.find_id(w, "machines-share-models").is_none());
    let remote_btn = h.find_id(w, "machines-toggle-remote").expect("expected local incoming toggle");
    h.click(w, remote_btn.center());
    assert!(h.program().machines.local_remote_enabled);
    assert!(h.find_id(w, "machines-share-models").is_some());

    // Empty state and header both provide an Add machine button.
    let add_btn = h.find_id(w, "machines-empty-add").expect("expected empty-state Add machine button");
    h.click(w, add_btn.center());
    assert!(h.program().machines.editor_open);
    assert!(h.find_id(w, "machines-editor").is_some());

    // Validation keeps the editor open on malformed input.
    h.send(Msg::MachinesEditorName("bad name".into()));
    h.send(Msg::MachinesEditorAddress("100.64.0.9".into()));
    h.send(Msg::MachinesEditorSave);
    assert!(h.program().machines.editor_open);
    assert!(h.program().machines.editor_error.is_some());

    h.send(Msg::MachinesEditorName("workstation".into()));
    h.send(Msg::MachinesEditorAddress("http://100.64.0.9".into()));
    h.send(Msg::MachinesEditorSave);
    assert!(h.program().machines.editor_open);
    assert!(h.program().machines.editor_error.is_some());

    // Saving a valid machine closes the editor and renders its card with Edit & Remove controls.
    h.send(Msg::MachinesEditorAddress("100.64.0.9".into()));
    let save_btn = h.find_id(w, "machines-form-save").expect("expected Save button");
    h.click(w, save_btn.center());
    assert!(!h.program().machines.editor_open);
    let saved = h.program().machines.by_name("workstation").expect("workstation added");
    assert!(saved.configured);
    assert_eq!(saved.address, "100.64.0.9:8739");

    // Editing renames and updates the address in place.
    let edit_btn = h.find_id(w, "machine-edit-workstation").expect("expected Edit button on configured peer");
    h.click(w, edit_btn.center());
    assert_eq!(h.program().machines.editor_editing.as_deref(), Some("workstation"));
    h.send(Msg::MachinesEditorName("gpu-box".into()));
    h.send(Msg::MachinesEditorAddress("100.64.0.9:8745".into()));
    h.send(Msg::MachinesEditorSave);
    assert!(h.program().machines.by_name("workstation").is_none());
    let edited = h.program().machines.by_name("gpu-box").expect("gpu-box renamed");
    assert_eq!(edited.address, "100.64.0.9:8745");

    // Removing deletes the configured machine card.
    let rm_btn = h.find_id(w, "machine-remove-gpu-box").expect("expected Remove button on configured peer");
    h.click(w, rm_btn.center());
    assert!(h.program().machines.by_name("gpu-box").is_none());
    assert!(h.program().machines.machines.is_empty());
}

#[test]
fn sidebar_thread_cards_show_their_project_name() {
    use tasuke_window::app::{PrInfo, PrState, ProjectItem, ProjectPathItem};

    let mut app = common::project_threads();
    let now = app.now();
    // Add a project without a git remote so both repo-slug and project-name Row 1 labels are covered.
    app.projects.push(ProjectItem {
        id: "long-proj".into(),
        name: "Very Long Workspace Name".into(),
        paths: vec![ProjectPathItem {
            path: "/home/sam/work/long-proj".into(),
            exists: true,
            git_branch: Some("feat/sidebar-cards".into()),
            git_repo: None,
            git_pr: None,
        }],
        description: String::new(),
        last_used: now - 120_000,
    });
    let idle_os = app
        .recent()
        .into_iter()
        .find(|c| c.project.as_deref() == Some("os") && !c.is_busy() && !c.needs_you())
        .expect("idle os thread")
        .id;
    let idle_docs = app
        .recent()
        .into_iter()
        .find(|c| c.project.as_deref() == Some("docs") && !c.is_busy() && !c.needs_you())
        .expect("idle docs thread")
        .id;
    let unassigned = app
        .recent()
        .into_iter()
        .find(|c| c.project.is_none() && !c.is_busy() && !c.needs_you())
        .expect("idle unassigned thread")
        .id;
    // Assign `idle_docs` to `long-proj` (shows branch fallback), and give `unassigned` a PR URL in transcript.
    app.conversation_mut(idle_docs).unwrap().project = Some("long-proj".into());
    // Also verify a merged PR badge renders cleanly.
    let working = app.recent().into_iter().find(|c| c.daemon_running).unwrap().id;
    app.conversation_mut(working).unwrap().pr = Some(PrInfo { number: 498, state: PrState::Merged, url: None });

    let h = harness_from(app);
    let w = h.window();
    let texts = h.texts(w);
    // Collapsible project groups remain present alongside 3-row cards.
    assert!(h.find_id(w, "group-os").is_some());
    assert!(h.find_id(w, "group-long-proj").is_some());
    assert!(h.find_id(w, "group-").is_some());

    // Hanko monogram stamps, repo slug, PR numbers, compacted branch, and No project label render.
    assert!(texts.iter().any(|t| t == "SE"), "Sekka hanko monogram: {texts:?}");
    assert!(texts.iter().any(|t| t == "VL"), "Very Long Workspace Name hanko monogram: {texts:?}");
    assert!(texts.iter().any(|t| t == "—"), "unassigned hanko dash: {texts:?}");
    assert!(texts.iter().any(|t| t == "bitemyapp/sekka"), "git repo slug in Row 1: {texts:?}");
    assert!(texts.iter().any(|t| t == "525"), "open PR badge on Row 3: {texts:?}");
    assert!(texts.iter().any(|t| t == "498"), "merged PR badge on Row 3: {texts:?}");
    assert!(texts.iter().any(|t| t == "feat/sidebar-…"), "compacted branch fallback on Row 3: {texts:?}");

    let os_rect = h.find_id(w, &format!("thread-{}", idle_os.0)).expect("os row");
    let long_rect = h.find_id(w, &format!("thread-{}", idle_docs.0)).expect("long-proj row");
    let unassigned_rect = h.find_id(w, &format!("thread-{}", unassigned.0)).expect("unassigned row");

    let label_for = |target: aizome_kit::layout::Rect| {
        h.semantics(w)
            .into_iter()
            .find(|(_, r)| *r == target)
            .and_then(|(s, _)| s.label)
            .expect("row semantics label")
    };
    let os_label = label_for(os_rect);
    assert!(
        os_label.contains("\nbitemyapp/sekka · PR #525 (open) · "),
        "idle project row tooltip should include repo, PR, and model: {os_label:?}"
    );
    let long_label = label_for(long_rect);
    assert!(
        long_label.contains("\nVery Long Workspace Name · feat/sidebar-cards · "),
        "project row tooltip should include full name and branch: {long_label:?}"
    );
    let unassigned_label = label_for(unassigned_rect);
    assert!(
        !unassigned_label.contains("No project"),
        "unassigned row tooltip stays concise without repeating No project: {unassigned_label:?}"
    );

    // Unavailable/deleted projects render their `@slug` fallback and monogram on idle rows too.
    let mut missing_app = common::project_threads();
    missing_app.projects.retain(|p| p.id != "os");
    let missing_idle = missing_app
        .recent()
        .into_iter()
        .find(|c| c.project.as_deref() == Some("os") && !c.is_busy() && !c.needs_you())
        .expect("idle missing-project thread")
        .id;
    let h_missing = harness_from(missing_app);
    let w_missing = h_missing.window();
    assert!(
        h_missing.texts(w_missing).iter().any(|t| t == "@os"),
        "unavailable project row should show @slug: {:?}",
        h_missing.texts(w_missing)
    );
    let missing_rect = h_missing.find_id(w_missing, &format!("thread-{}", missing_idle.0)).expect("missing row");
    let missing_label = h_missing
        .semantics(w_missing)
        .into_iter()
        .find(|(_, r)| *r == missing_rect)
        .and_then(|(s, _)| s.label)
        .expect("missing row semantics");
    assert!(missing_label.contains("\n@os · PR #525 (open) · "), "{missing_label:?}");

    // Transcript PR URL detection works offline without `gh`.
    let mut pr_app = Tasuke::fixture("home").unwrap();
    let cid = pr_app.recent()[0].id;
    pr_app.conversation_mut(cid).unwrap().transcript.user(
        "Please check https://github.com/theoogabear/sekka/pull/536 before merging",
        1000,
    );
    assert_eq!(
        pr_app.conversation(cid).unwrap().detected_pr_ref(),
        Some((Some("theoogabear/sekka".into()), 536))
    );
    assert_eq!(
        pr_app.conversation(cid).unwrap().effective_pr(None),
        Some(PrInfo { number: 536, state: PrState::Open, url: Some("https://github.com/theoogabear/sekka/pull/536".into()) })
    );
}

#[test]
fn git_rail_toggle_preserves_composer_and_handles_modes_and_expansion() {
    use aizome_kit::EditorAction;
    use tasuke_window::app::{Msg, Page};
    use tasuke_window::git::GitRailScope;

    // Non-git fixtures keep the header toggle hidden when closed.
    let plain = Tasuke::fixture("home").expect("home fixture");
    let h_plain = harness_from(plain);
    let w_plain = h_plain.window();
    assert!(h_plain.find_id(w_plain, "git-rail-toggle").is_none());

    let app = common::git_rail_app();
    let mut h = harness_from(app);
    let w = h.window();
    let Page::Conversation(cid) = h.program().page else { panic!("expected conversation") };

    // Quiet status chip appears in header when repo snapshot is present.
    assert!(h.find_id(w, "git-rail-toggle").is_some());
    assert!(h.texts(w).iter().any(|t| t == "feat/git-rail · 3M"), "{:?}", h.texts(w));

    // Draft text must survive toggling the rail open, resizing narrow, and closing.
    h.send(Msg::Edit(cid, EditorAction::Insert("Keep my draft safe".into())));
    assert_eq!(h.program().conversation(cid).unwrap().draft.text(), "Keep my draft safe");

    h.resize(w, aizome_kit::Size::new(1360.0, 780.0));
    h.send(Msg::GitRailToggle);
    assert!(h.program().git_rail.open);
    assert_eq!(h.program().conversation(cid).unwrap().draft.text(), "Keep my draft safe");

    let proj_tab = h.find_id(w, "git-rail-tab-project").expect("project tab visible");
    let all_tab = h.find_id(w, "git-rail-tab-all").expect("all-projects tab visible");
    assert!(
        all_tab.x0 > proj_tab.x1,
        "All tab should sit strictly right of project tab: proj={proj_tab:?} all={all_tab:?}"
    );

    let texts = h.texts(w);
    assert!(texts.iter().any(|t| t == "2 active on main checkout"), "collision strip missing: {texts:?}");
    assert!(texts.iter().any(|t| t == "feat/git-rail"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "feat/tasuke-qol"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "fix/iso-boot-grub"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Show 1 stale"), "stale branch should start folded: {texts:?}");
    assert!(!texts.iter().any(|t| t == "old/legacy-theme"), "stale branch should be hidden: {texts:?}");

    // Expanding a branch reveals dirty files, failed checks, and recent commits.
    h.send(Msg::GitRailToggleBranch("/home/sam/work/sekka".into(), "feat/git-rail".into()));
    let exp = h.texts(w);
    assert!(exp.iter().any(|t| t == "git_rail.rs"), "{exp:?}");
    assert!(exp.iter().any(|t| t == "Open PR #528"), "{exp:?}");

    // Expanding stale fold reveals old branches.
    h.send(Msg::GitRailToggleStale("/home/sam/work/sekka".into()));
    assert!(h.texts(w).iter().any(|t| t == "old/legacy-theme"));

    // All-projects scope lists both git projects and selects into one.
    h.send(Msg::GitRailScope(GitRailScope::AllProjects));
    let all = h.texts(w);
    assert!(all.iter().any(|t| t == "Sekka"), "{all:?}");
    assert!(all.iter().any(|t| t == "Desktop guides"), "{all:?}");
    h.send(Msg::GitRailSelectProject("docs".into()));
    assert_eq!(h.program().git_rail.scope, GitRailScope::Project);
    assert_eq!(h.program().git_rail.selected_project.as_deref(), Some("docs"));

    // Narrow drawer resize & close keep composer draft untouched.
    h.resize(w, aizome_kit::Size::new(760.0, 520.0));
    h.send(Msg::GitRailClose);
    assert!(!h.program().git_rail.open);
    assert_eq!(h.program().conversation(cid).unwrap().draft.text(), "Keep my draft safe");
}

#[test]
fn issues_pane_sidebar_bar_back_takeover_and_start_conversation() {
    use tasuke_window::app::{Msg, Page};
    use tasuke_window::issues::IssueFilter;

    // Non-git fixtures still show the 5-icon bottom strip so Git & Issues are always one click away.
    let plain = Tasuke::fixture("home").expect("home fixture");
    let h_plain = harness_from(plain);
    let w_plain = h_plain.window();
    assert!(h_plain.find_id(w_plain, "sidebar-bar-settings").is_some());
    assert!(h_plain.find_id(w_plain, "sidebar-bar-git-activity").is_some());
    assert!(h_plain.find_id(w_plain, "sidebar-bar-issues").is_some());
    assert!(h_plain.find_id(w_plain, "sidebar-bar-usage").is_some());
    assert!(h_plain.find_id(w_plain, "sidebar-bar-git-rail").is_some());
    assert!(h_plain.find_id(w_plain, "sidebar-back").is_none());

    let mut app = common::issues_app();
    app.git_rail.open = true;
    let mut h = harness_from(app);
    let w = h.window();
    let Page::Conversation(prev_conv) = h.program().page else { panic!("expected conversation") };
    h.resize(w, aizome_kit::Size::new(1360.0, 780.0));

    // All 5 bottom icons render alongside open count; Back is absent until a page opens.
    assert!(h.find_id(w, "sidebar-bar-settings").is_some());
    assert!(h.find_id(w, "sidebar-bar-git-activity").is_some());
    assert!(h.find_id(w, "sidebar-bar-issues").is_some());
    assert!(h.find_id(w, "sidebar-bar-usage").is_some());
    assert!(h.find_id(w, "sidebar-bar-git-rail").is_some());
    assert!(h.find_id(w, "sidebar-back").is_none());
    assert!(h.texts(w).iter().any(|t| t == "5 iss"), "{:?}", h.texts(w));
    // Linked branch ref shows in the Git rail.
    assert!(h.texts(w).iter().any(|t| t == "412"), "{:?}", h.texts(w));

    // Opening Page::Issues replaces the 5 icons with full-width Back and hides the right rail.
    h.send(Msg::IssuesOpen { project: None, number: None });
    assert_eq!(h.program().page, Page::Issues);
    assert!(!h.program().git_rail.open);
    assert!(h.find_id(w, "sidebar-back").is_some());
    assert!(h.find_id(w, "sidebar-bar-settings").is_none());
    assert!(h.find_id(w, "sidebar-bar-git-activity").is_none());
    assert!(h.find_id(w, "sidebar-bar-issues").is_none());
    assert!(h.find_id(w, "sidebar-bar-usage").is_none());
    assert!(h.find_id(w, "sidebar-bar-git-rail").is_none());

    let texts = h.texts(w);
    assert!(texts.iter().any(|t| t == "LINKED HERE"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "BACKLOG"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Git rail: surface open issues & PR links"), "{texts:?}");

    // Filter switching and search query narrow the visible list cleanly.
    h.send(Msg::IssuesFilter(IssueFilter::Mine));
    let mine = h.texts(w);
    assert!(mine.iter().any(|t| t == "Keyboard Alt/Super swap lost after sleep"), "{mine:?}");
    assert!(!mine.iter().any(|t| t == "Show gh auth hint when unauthenticated"), "{mine:?}");

    h.send(Msg::IssuesFilter(IssueFilter::Closed));
    assert!(h.texts(w).iter().any(|t| t == "Fold stale branches after 14 days"));

    h.send(Msg::IssuesFilter(IssueFilter::Open));
    h.send(Msg::IssuesQuery("419".into()));
    let q = h.texts(w);
    assert!(q.iter().any(|t| t == "Show gh auth hint when unauthenticated"), "{q:?}");
    assert!(!q.iter().any(|t| t == "Add tasuke bench JSON summary table"), "{q:?}");

    // Back restores the previous conversation, open Git rail, and the 5 bottom icons.
    h.send(Msg::IssuesBack);
    assert_eq!(h.program().page, Page::Conversation(prev_conv));
    assert!(h.program().git_rail.open);
    assert!(h.find_id(w, "sidebar-bar-issues").is_some());
    assert!(h.find_id(w, "sidebar-back").is_none());

    // Jumping directly to #412 clears any stale filter/query and selects it.
    h.send(Msg::IssuesOpen { project: Some("os".into()), number: Some(412) });
    assert_eq!(h.program().issues.selected, Some(412));
    assert!(h.program().issues.query.is_empty());
    assert_eq!(h.program().issues.filter, IssueFilter::Open);

    // Starting a conversation from unstarted #419 opens a fresh thread pre-filled with #419.
    h.send(Msg::IssuesStartConversation(419));
    let Page::Conversation(new_cid) = h.program().page else { panic!("expected new conversation") };
    assert_ne!(new_cid, prev_conv);
    let new_conv = h.program().conversation(new_cid).unwrap();
    assert_eq!(new_conv.project.as_deref(), Some("os"));
    assert!(new_conv.draft.text().contains("bitemyapp/sekka issue #419"), "{}", new_conv.draft.text());
    assert!(h.program().git_rail.open);
}

#[test]
fn git_rail_fix_failing_ci_opens_prefilled_conversation() {
    let mut app = common::git_rail_app();
    app.git_rail.open = true;
    let mut h = harness_from(app);
    let w = h.window();
    h.resize(w, aizome_kit::Size::new(1360.0, 780.0));

    // Expand the branch with the failing `iso-vm-smoke` PR check.
    let (root, failing_branch, pr_number) = h
        .program()
        .git_rail
        .repos
        .iter()
        .find_map(|(root, r)| {
            r.prs
                .values()
                .find(|p| p.ci == tasuke_window::git::GitCiState::Failure)
                .map(|p| (root.clone(), p.head_branch.clone(), p.number))
        })
        .expect("fixture should include a failing CI PR");
    h.send(Msg::GitRailToggleBranch(root, failing_branch));
    let fix_id = format!("git-fix-ci-{pr_number}");
    assert!(h.find_id(w, &fix_id).is_some(), "expected {fix_id} in expanded failing branch");

    let node = h.find_id(w, &fix_id).unwrap();
    h.click(w, node.center());
    let Page::Conversation(cid) = h.program().page else { panic!("expected conversation") };
    let conv = h.program().conversation(cid).unwrap();
    assert_eq!(conv.pr.as_ref().map(|p| p.number), Some(pr_number));
    assert!(conv.draft.text().contains(&format!("PR #{pr_number}")), "{}", conv.draft.text());
    assert!(conv.draft.text().contains("iso-vm-smoke"), "{}", conv.draft.text());
}

#[test]
fn cloud_providers_collapse_by_default_and_group_google_variants() {
    use tasuke_models::{CloudModelInfo, CloudModelRef, CloudProvider};
    use tasuke_window::app::Account;

    let mut app = Tasuke::fixture("cloud-home").expect("cloud-home fixture");
    app.models.set_account(
        CloudProvider::OpenAi,
        Account::Connected { hint: "sk-proj-…9f12".into(), from_env: false },
    );
    app.models.openai_models = vec![
        CloudModelInfo { id: "gpt-5.4".into(), name: "GPT-5.4".into(), context: None },
        CloudModelInfo { id: "gpt-5.4-mini".into(), name: "GPT-5.4 Mini".into(), context: None },
    ];
    app.models.set_account(
        CloudProvider::Google,
        Account::Acp {
            agent_name: "Antigravity ACP Server".into(),
            connected: true,
            binary_missing: false,
            error: None,
            models: Vec::new(),
        },
    );
    app.models.google_models = vec![
        CloudModelInfo { id: "gemini-neon-low".into(), name: "Gemini Neon (Low)".into(), context: None },
        CloudModelInfo { id: "gemini-neon-medium".into(), name: "Gemini Neon (Medium)".into(), context: None },
        CloudModelInfo { id: "gemini-neon-high".into(), name: "Gemini Neon (High)".into(), context: None },
        CloudModelInfo { id: "gemini-neon-xhigh".into(), name: "Gemini Neon (XHigh)".into(), context: None },
        CloudModelInfo { id: "gemini-flash-low".into(), name: "Gemini Flash (Low)".into(), context: None },
        CloudModelInfo { id: "gemini-flash-medium".into(), name: "Gemini Flash (Medium)".into(), context: None },
        CloudModelInfo { id: "orchestrator-neon".into(), name: "Orchestrator (Neon)".into(), context: None },
    ];

    let mut h = harness_from(app);
    let w = h.window();
    let orig_conv = current(&h);
    h.send(Msg::Show(Page::Models));
    h.send(Msg::BrowseModels(None));

    // Header clarifies Default model and offers Back to chat.
    assert!(h.texts(w).iter().any(|t| t.starts_with("Default · Claude Sonnet 5.5")), "{:?}", h.texts(w));
    assert!(h.find(w, "Back to chat").is_some());

    // All providers start collapsed: active Anthropic model pill is shown, other models are hidden.
    assert!(h.program().models.expanded_cloud_providers.is_empty());
    assert!(h.find(w, "Claude Sonnet 5.5").is_some());
    assert!(h.find(w, "Claude Haiku 5.5").is_none());
    assert!(h.find(w, "GPT-5.4").is_none());
    assert!(h.find(w, "Gemini Neon").is_none());
    assert!(h.find(w, "3 models ▸").is_some(), "7 Google variants collapse to 3 families: {:?}", h.texts(w));

    // Expanding Anthropic shows its measured models and hides again on second click.
    let anthropic_toggle = h.find_id(w, "cloud-models-toggle-anthropic").expect("anthropic toggle");
    h.click(w, anthropic_toggle.center());
    assert!(h.find(w, "Hide models ▾").is_some());
    assert!(h.find(w, "Claude Haiku 5.5").is_some());
    let anthropic_toggle2 = h.find_id(w, "cloud-models-toggle-anthropic").expect("anthropic toggle");
    h.click(w, anthropic_toggle2.center());
    assert!(h.find(w, "Claude Haiku 5.5").is_none());

    // Expanding OpenAI shows models without boilerplate "Available via OpenAI".
    let openai_toggle = h.find_id(w, "cloud-models-toggle-openai").expect("openai toggle");
    h.click(w, openai_toggle.center());
    assert!(h.find(w, "GPT-5.4").is_some());
    assert!(!h.texts(w).iter().any(|t| t == "Available via OpenAI"), "{:?}", h.texts(w));
    let openai_toggle2 = h.find_id(w, "cloud-models-toggle-openai").expect("openai toggle");
    h.click(w, openai_toggle2.center());

    // Expanding Google groups effort variants into one row per model family with inline effort buttons.
    let google_toggle = h.find_id(w, "cloud-models-toggle-google").expect("google toggle");
    h.click(w, google_toggle.center());
    let texts = h.texts(w);
    assert_eq!(texts.iter().filter(|t| *t == "Gemini Neon").count(), 1, "{texts:?}");
    assert_eq!(texts.iter().filter(|t| *t == "Gemini Flash").count(), 1, "{texts:?}");
    assert!(texts.iter().any(|t| t == "Orchestrator (Neon)"), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "Official Antigravity ACP"), "{texts:?}");
    assert!(h.find_id(w, "cloud-variant-gemini-neon-low").is_some());
    assert!(h.find_id(w, "cloud-variant-gemini-neon-medium").is_some());
    assert!(h.find_id(w, "cloud-variant-gemini-neon-high").is_some());
    assert!(h.find_id(w, "cloud-variant-gemini-neon-xhigh").is_some());

    // Selecting an effort pill switches the default model while staying on Models.
    let xhigh = h.find_id(w, "cloud-variant-gemini-neon-xhigh").expect("xhigh button");
    h.click(w, xhigh.center());
    assert_eq!(
        h.program().models.cloud,
        Some(CloudModelRef { provider: CloudProvider::Google, id: "gemini-neon-xhigh".into() })
    );
    assert_eq!(h.program().page, Page::Models);
    assert!(h.texts(w).iter().any(|t| t.starts_with("Default · Gemini Neon (XHigh)")), "{:?}", h.texts(w));

    // Clicking Back to chat returns to the conversation.
    assert!(h.click_text(w, "Back to chat"));
    assert_eq!(h.program().page, Page::Conversation(orig_conv));
}

#[test]
fn sidebar_pr_and_issue_badges_are_clickable_without_switching_thread() {
    use tasuke_window::app::{IssueInfo, Page, PrInfo, PrState};
    use tasuke_window::issues::IssueState;

    let mut app = common::issues_app();
    // Pick a different selected thread vs an unselected Sekka thread with both PR + issue badges.
    let threads: Vec<_> = app.recent().into_iter().map(|c| c.id).collect();
    let other_id = threads
        .iter()
        .copied()
        .find(|&id| app.conversation(id).is_some_and(|c| c.project.as_deref() != Some("os") && !c.is_busy()))
        .expect("non-os thread");
    let target_id = threads
        .iter()
        .copied()
        .find(|&id| app.conversation(id).is_some_and(|c| c.project.as_deref() == Some("os")))
        .expect("os thread");
    {
        let c = app.conversation_mut(target_id).unwrap();
        c.pr = Some(PrInfo {
            number: 570,
            state: PrState::Open,
            url: Some("https://github.com/bitemyapp/sekka/pull/570".into()),
        });
        c.issue = Some(IssueInfo {
            number: 412,
            state: IssueState::Open,
            url: Some("https://github.com/bitemyapp/sekka/issues/412".into()),
            repo: Some("bitemyapp/sekka".into()),
        });
    }
    app.page = Page::Conversation(other_id);

    let mut h = harness_from(app);
    let w = h.window();

    let pr_id = format!("thread-pr-{}", target_id.0);
    let issue_id = format!("thread-issue-{}", target_id.0);
    let pr_rect = h.find_id(w, &pr_id).expect("clickable PR badge on sidebar card");
    let issue_rect = h.find_id(w, &issue_id).expect("clickable issue badge on sidebar card");

    // Clicking the PR badge opens the PR URL without switching away from `other_id`.
    h.click(w, pr_rect.center());
    assert_eq!(h.program().page, Page::Conversation(other_id));
    assert_eq!(h.platform.opened_urls, vec!["https://github.com/bitemyapp/sekka/pull/570".to_owned()]);

    // Clicking the issue badge opens Tasuke's Issues pane directly on project `os` issue #412.
    h.click(w, issue_rect.center());
    assert_eq!(h.program().page, Page::Issues);
    assert_eq!(h.program().issues.project.as_deref(), Some("os"));
    assert_eq!(h.program().issues.selected, Some(412));

    // Back returns cleanly to `other_id`.
    let back = h.find_id(w, "sidebar-back").expect("Back button on Issues");
    h.click(w, back.center());
    assert_eq!(h.program().page, Page::Conversation(other_id));

    // Clicking the body of the target card (away from the badges) still selects `target_id`.
    let row_rect = h.find_id(w, &format!("thread-{}", target_id.0)).expect("target thread row");
    h.click(w, aizome_kit::layout::Point::new(row_rect.x0 + 16.0, row_rect.y0 + 12.0));
    assert_eq!(h.program().page, Page::Conversation(target_id));
}

#[test]
fn sidebar_issue_inference_external_url_and_git_rail_pr_click() {
    use tasuke_window::app::{Msg, Page, PrInfo, PrState};

    let mut app = common::issues_app();
    // Add an external issue URL on an unassigned thread: clicking opens in browser instead of Issues pane.
    let unassigned_id = app
        .recent()
        .into_iter()
        .find(|c| c.project.is_none() && !c.is_busy() && !c.needs_you())
        .expect("unassigned thread")
        .id;
    app.conversation_mut(unassigned_id)
        .unwrap()
        .transcript
        .user("Check https://github.com/external/repo/issues/88 please.", 1000);

    // Ensure a title mentioning the PR number (#525) does not duplicate #525 as an issue badge,
    // while a thread on PR #528 (which links issue #412 via closingIssuesReferences) infers #412.
    let os_ids: Vec<_> = app
        .recent()
        .into_iter()
        .filter(|c| c.project.as_deref() == Some("os"))
        .map(|c| c.id)
        .collect();
    let os_id = os_ids[0];
    let os_linked_id = os_ids[1];
    {
        let c = app.conversation_mut(os_id).unwrap();
        c.title = "Review #525 sidebar badges".into();
        c.pr = Some(PrInfo::new(525, PrState::Open));
        c.issue = None;
    }
    {
        let c = app.conversation_mut(os_linked_id).unwrap();
        c.pr = Some(PrInfo::new(528, PrState::Open));
        c.issue = None;
    }

    let mut h = harness_from(app);
    let w = h.window();
    h.resize(w, aizome_kit::Size::new(1360.0, 820.0));

    // PR #525 is not duplicated as an issue badge; PR #528 infers linked issue #412.
    assert!(h.find_id(w, &format!("thread-pr-{}", os_id.0)).is_some());
    assert!(h.find_id(w, &format!("thread-issue-{}", os_id.0)).is_none());
    assert!(h.find_id(w, &format!("thread-issue-{}", os_linked_id.0)).is_some());

    // External issue badge on unassigned thread opens its GitHub URL in the browser.
    let ext_rect = h.find_id(w, &format!("thread-issue-{}", unassigned_id.0)).expect("external issue badge");
    let before_page = h.program().page;
    h.click(w, ext_rect.center());
    assert_eq!(h.program().page, before_page);
    assert_eq!(h.platform.opened_urls.last().map(String::as_str), Some("https://github.com/external/repo/issues/88"));

    // Starting a conversation from the Issues pane immediately attaches that issue,
    // and once the thread has content it renders a clickable sidebar issue badge.
    h.send(Msg::IssuesOpen { project: Some("os".into()), number: Some(412) });
    h.send(Msg::IssuesStartConversation(412));
    let Page::Conversation(new_cid) = h.program().page else {
        panic!("expected new conversation from issue");
    };
    assert_eq!(h.program().conversation(new_cid).and_then(|c| c.issue.as_ref()).map(|i| i.number), Some(412));
    h.program_mut().conversation_mut(new_cid).unwrap().transcript.user("Start working on #412", 2000);
    h.send(Msg::Tick);
    assert!(h.find_id(w, &format!("thread-issue-{}", new_cid.0)).is_some());

    // Clicking the PR pill inside the right-side Git rail opens the PR URL directly.
    h.program_mut().git_rail.open = true;
    h.send(Msg::Tick);
    let rail_pr = h.find_id(w, "git-rail-pr-528").expect("clickable PR badge in git rail");
    h.click(w, rail_pr.center());
    assert_eq!(
        h.platform.opened_urls.last().map(String::as_str),
        Some("https://github.com/bitemyapp/sekka/pull/528")
    );
}

#[test]
fn t3code_import_panel_filters_projects_and_thread_scope() {
    use tasuke_window::app::T3ImportThreads;

    let mut h = harness("home");
    let w = h.window();
    h.send(Msg::Show(Page::Projects));
    // Hidden by default when no T3 Code database is detected.
    assert!(h.find_id(w, "projects-import-t3code").is_none());

    h.program_mut().t3code_available = true;
    h.send(Msg::Show(Page::Projects));
    assert!(h.find_id(w, "projects-import-t3code").is_some());

    // Open import panel: loads preview projects with ActiveOnly selected by default.
    h.send(Msg::T3ImportOpen);
    assert!(h.program().t3_import.open);
    assert_eq!(h.program().t3_import.threads, T3ImportThreads::ActiveOnly);
    assert!(h.find_id(w, "t3-import-threads").is_some());
    assert!(h.find_id(w, "t3-import-proj-sekka").is_some());
    assert!(h.find_id(w, "t3-import-proj-tasuke").is_some());

    // Deselect `tasuke` and switch to `All` threads for `sekka` only.
    let before_convs = h.program().conversations.len();
    h.send(Msg::T3ImportToggleProject("proj-tasuke".into()));
    h.send(Msg::T3ImportSetThreads(T3ImportThreads::All));
    h.send(Msg::T3ImportRun);

    assert!(!h.program().t3_import.open);
    assert!(h.program().projects.iter().any(|p| p.id == "sekka"));
    assert!(!h.program().projects.iter().any(|p| p.id == "tasuke"));
    let added: Vec<_> = h.program().conversations[before_convs..].iter().collect();
    assert_eq!(added.len(), 13, "4 active + 9 settled for sekka");
    assert_eq!(added.iter().filter(|c| !c.completed).count(), 4);
    assert_eq!(added.iter().filter(|c| c.completed).count(), 9);
    assert!(h.program().project_notice.as_deref().is_some_and(|n| n.contains("Imported from T3 Code")));
}

#[test]
fn unified_import_panel_switches_sources_and_toggles_t3code_overlap() {
    use tasuke_window::app::ImportSourceChoice;

    let mut h = harness("home");
    let w = h.window();
    h.program_mut().available_import_sources = vec![
        ImportSourceChoice::T3Code,
        ImportSourceChoice::ClaudeCode,
        ImportSourceChoice::Codex,
        ImportSourceChoice::Antigravity,
    ];
    h.send(Msg::Show(Page::Projects));
    assert!(h.find_id(w, "projects-import-t3code").is_some());

    h.send(Msg::T3ImportOpen);
    assert!(h.find_id(w, "t3-import-source").is_some());
    assert_eq!(h.program().t3_import.source, ImportSourceChoice::T3Code);

    // Switch to Codex: shows T3 Code overlap checkbox and discovered repo `space_game`.
    h.send(Msg::T3ImportSetSource(ImportSourceChoice::Codex));
    assert_eq!(h.program().t3_import.source, ImportSourceChoice::Codex);
    assert!(h.find_id(w, "t3-import-include-t3code").is_some());
    assert!(h.find_id(w, "t3-import-proj-space_game").is_some());
    assert_eq!(h.program().t3_import.projects[0].active_threads, 2);
    assert_eq!(h.program().t3_import.skipped_t3code_overlap, 3);

    // Include T3 Code sessions: active threads rise from 2 to 5.
    h.send(Msg::T3ImportToggleIncludeT3Code(true));
    assert_eq!(h.program().t3_import.projects[0].active_threads, 5);
    assert_eq!(h.program().t3_import.skipped_t3code_overlap, 0);

    let before = h.program().conversations.len();
    h.send(Msg::T3ImportRun);
    assert!(!h.program().t3_import.open);
    assert!(h.program().projects.iter().any(|p| p.id == "space_game"));
    assert_eq!(h.program().conversations.len() - before, 5);
    assert!(h.program().project_notice.as_deref().is_some_and(|n| n.contains("Imported from Codex")));
}

fn harness_from(app: Tasuke) -> Harness<Tasuke> {
    Harness::with(app, Appearance::default(), false)
}

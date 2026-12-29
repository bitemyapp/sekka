//! Pictures of each fixture in Night and Day: golden images rendered by
//! the kit's offscreen renderer (`AIZOME_UPDATE_GOLDENS=1` rewrites them).
//! Made-up machines, conversations and notes; the real model catalog.

use std::time::Duration;

use aizome_kit::testing::{Harness, assert_golden};
use aizome_kit::theme::{Appearance, ThemeChoice};
use tasuke_window::app::{FIXTURES, Tasuke};
use tasuke_window::thumb::Thumb;

const THEMES: [(ThemeChoice, &str); 2] = [(ThemeChoice::Night, "night"), (ThemeChoice::Day, "day")];

#[test]
fn every_fixture_in_night_and_day() {
    for name in FIXTURES {
        for (theme, theme_name) in THEMES {
            let app = Tasuke::fixture(name).expect("a fixture");
            let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
            // Screenshots' thumbnails are made on the kit's pool.
            h.settle(Duration::from_secs(10), |t| t.thumbs.values().all(|t| !matches!(t, Thumb::Loading)));
            let w = h.window();
            assert_golden(&mut h, w, format!("tests/snapshots/{name}-{theme_name}.png"), 1.0);
        }
    }
}

/// The first page in the smallest window, where the two choices stand one
/// above the other or just fit, and while the browser is signing in.
#[test]
fn the_first_page_small_and_signing_in() {
    for (theme, theme_name) in THEMES {
        let app = Tasuke::fixture("first-run").expect("a fixture");
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.resize(w, aizome_kit::layout::Size::new(760.0, 520.0));
        assert_golden(&mut h, w, format!("tests/snapshots/first-run-small-{theme_name}.png"), 1.0);

        // Still waiting: what a live sign-in says once the browser has opened.
        let mut app = Tasuke::fixture("connect").expect("a fixture");
        let c = app.connect.as_mut().expect("the sheet");
        (c.provider, c.step) = (tasuke_models::CloudProvider::OpenAi, tasuke_window::app::ConnectStep::WaitingBrowser);
        c.auth_url = Some("https://auth.openai.com/oauth/authorize?client_id=example".into());
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        assert_golden(&mut h, w, format!("tests/snapshots/connect-waiting-{theme_name}.png"), 1.0);
    }
}

/// The Compare page scrolled to the selected model's details: what can be
/// done with it (download, use, connect its account) and its timing.
#[test]
fn compare_details_in_night_and_day() {
    for name in ["compare", "compare-cloud"] {
        for (theme, theme_name) in THEMES {
            let app = Tasuke::fixture(name).expect("a fixture");
            let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
            let w = h.window();
            h.scroll(w, aizome_kit::layout::Point::new(1166.0, 400.0), aizome_kit::layout::Vec2::new(0.0, 4000.0));
            h.settle(Duration::from_millis(500), |_| false);
            assert_golden(&mut h, w, format!("tests/snapshots/{name}-details-{theme_name}.png"), 1.0);
        }
    }
}

/// The Cloud tab with a Claude account connected and its model in use.
#[test]
fn cloud_accounts_in_night_and_day() {
    for (theme, theme_name) in THEMES {
        let app = Tasuke::fixture("cloud-home").expect("a fixture");
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.send(tasuke_window::app::Msg::Show(tasuke_window::app::Page::Models));
        h.send(tasuke_window::app::Msg::BrowseModels(None));
        assert_golden(&mut h, w, format!("tests/snapshots/models-accounts-{theme_name}.png"), 1.0);
    }
}

/// The Projects page: empty hero state, then after picking a folder in Hako and
/// saving a project card.
#[test]
fn projects_page_in_night_and_day() {
    use tasuke_window::app::{Msg, Page, PickFolderTarget};
    for (theme, theme_name) in THEMES {
        let app = Tasuke::fixture("home").expect("home fixture");
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.send(Msg::Show(Page::Projects));
        assert_golden(&mut h, w, format!("tests/snapshots/projects-empty-{theme_name}.png"), 1.0);

        h.send(Msg::ProjectPickFolders(PickFolderTarget::Draft));
        h.send(Msg::ProjectDraftName("WoW Quest Pilot".into()));
        h.send(Msg::ProjectDraftDesc("Classic WoW leveling addons and sync skills".into()));
        h.send(Msg::ProjectCreate);
        h.send(Msg::ProjectOpenNew);
        h.send(Msg::ProjectDraftName("Sekka Docs".into()));
        h.send(Msg::ProjectDraftDesc("Desktop guides and release notes".into()));
        assert_golden(&mut h, w, format!("tests/snapshots/projects-cards-{theme_name}.png"), 1.0);
    }
}

/// The Voice page scrolled to its speech: what it speaks with, its voice and
/// the preview, then an engine that isn't there and why.
#[test]
fn voice_tts_section_in_night_and_day() {
    use tasuke_window::app::Msg;
    for (theme, theme_name) in THEMES {
        let mut app = Tasuke::fixture("voice").expect("voice fixture");
        app.voice.hud_running = true;
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.send(Msg::VoiceSpeakTest);
        h.scroll(w, aizome_kit::layout::Point::new(800.0, 400.0), aizome_kit::layout::Vec2::new(0.0, 4000.0));
        h.settle(Duration::from_millis(200), |_| false);
        assert_golden(&mut h, w, format!("tests/snapshots/voice-tts-{theme_name}.png"), 1.0);

        // Missing local engine state with concrete reason + "Check again" button.
        h.program_mut().voice.pocket_ready = false;
        h.program_mut().voice.engine_reasons.insert(
            "pocket".into(),
            "Pocket TTS weights not found (set $TASUKE_POCKET_TTS or place under ~/.local/share/tasuke/tts/sherpa-onnx-pocket-tts-int8-2026-01-26).".into(),
        );
        h.send(Msg::VoiceTtsBackend(2));
        h.scroll(w, aizome_kit::layout::Point::new(800.0, 400.0), aizome_kit::layout::Vec2::new(0.0, 4000.0));
        h.settle(Duration::from_millis(200), |_| false);
        assert_golden(&mut h, w, format!("tests/snapshots/voice-pocket-missing-{theme_name}.png"), 1.0);
    }
}

/// The Permissions page: how conversations start, its own tools, then the
/// cloud's, with a server added.
#[test]
fn tools_page_in_night_and_day() {
    use tasuke_window::app::{Msg, Page};
    for (theme, theme_name) in THEMES {
        let mut app = Tasuke::fixture("home").expect("home fixture");
        app.tools_panel.config.openai.mcp = true;
        app.tools_panel.config.openai.mcp_servers.push(tasuke_models::McpServerConfig {
            label: "github".into(),
            url: "https://mcp.github.example/sse".into(),
            authorization_token: None,
            token_in_keyring: true,
            require_approval: "always".into(),
            allowed_tools: vec!["search_code".into()],
        });
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.send(Msg::Show(Page::Tools));
        assert_golden(&mut h, w, format!("tests/snapshots/tools-{theme_name}.png"), 1.0);

        h.send(Msg::Fold("tools-mcp"));
        h.scroll(w, aizome_kit::layout::Point::new(800.0, 400.0), aizome_kit::layout::Vec2::new(0.0, 8000.0));
        h.settle(Duration::from_millis(200), |_| false);
        assert_golden(&mut h, w, format!("tests/snapshots/tools-cloud-{theme_name}.png"), 1.0);
    }
}

/// The Memory page with a note open to be changed, its backups unfolded,
/// and a table as a backup has it.
#[test]
fn memory_being_changed_in_night_and_day() {
    use tasuke_window::app::Msg;
    use tasuke_window::memory::Act;
    for (theme, theme_name) in THEMES {
        let open = |name: &str| {
            let app = Tasuke::fixture(name).expect("a fixture");
            Harness::with(app, Appearance { theme, ..Appearance::default() }, false)
        };
        let mut h = open("memory");
        let w = h.window();
        h.send(Msg::Memory(Act::EditNote("m4".into())));
        h.settle(Duration::from_millis(200), |_| false);
        assert_golden(&mut h, w, format!("tests/snapshots/memory-edit-{theme_name}.png"), 1.0);

        let mut h = open("memory");
        let w = h.window();
        h.send(Msg::Memory(Act::ClearState("wow".into(), "character".into())));
        h.send(Msg::Fold("backups"));
        h.scroll(w, aizome_kit::layout::Point::new(800.0, 400.0), aizome_kit::layout::Vec2::new(0.0, 4000.0));
        h.settle(Duration::from_millis(200), |_| false);
        assert_golden(&mut h, w, format!("tests/snapshots/memory-backups-{theme_name}.png"), 1.0);
    }
}

/// The system prompt, the person's own and being written, then what Tasuke
/// adds to it.
#[test]
fn a_prompt_of_ones_own_in_night_and_day() {
    use aizome_kit::EditorAction;
    use tasuke_window::app::Msg;
    use tasuke_window::prompt::Act;
    for (theme, theme_name) in THEMES {
        let mut app = Tasuke::fixture("prompt").expect("a fixture");
        app.prompt.own = Some("Answer in French.".into());
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.send(Msg::Prompt(Act::UseBuiltIn));
        h.send(Msg::Prompt(Act::Undo));
        h.send(Msg::Prompt(Act::Write(EditorAction::Insert("Always say which model you are.\n\n".into()))));
        h.send(Msg::Fold("prompt-added"));
        h.settle(Duration::from_millis(200), |_| false);
        assert_golden(&mut h, w, format!("tests/snapshots/prompt-own-{theme_name}.png"), 1.0);
        h.scroll(w, aizome_kit::layout::Point::new(1166.0, 700.0), aizome_kit::layout::Vec2::new(0.0, 4000.0));
        h.settle(Duration::from_millis(200), |_| false);
        assert_golden(&mut h, w, format!("tests/snapshots/prompt-added-{theme_name}.png"), 1.0);
    }
}

/// Voice target in the conversation header.
#[test]
fn composer_with_voice_target_in_night_and_day() {
    use tasuke_window::app::{Msg, Page};
    for (theme, theme_name) in THEMES {
        let app = Tasuke::fixture("voice").expect("voice fixture");
        let cid = app.recent()[0].id;
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.send(Msg::Show(Page::Conversation(cid)));
        h.send(Msg::VoicePinConversation(cid));
        assert_golden(&mut h, w, format!("tests/snapshots/composer-voice-{theme_name}.png"), 1.0);
    }
}

#[cfg(feature = "live")]
#[test]
fn voice_overlay_in_night_and_day() {
    use aizome_kit::prelude::*;
    use tasuke_daemon::VoiceState;
    use tasuke_window::hud::{HUD_WIDTH, HudState, render_hud_card};

    struct HudPreview(HudState);

    impl Program for HudPreview {
        type Msg = ();
        fn info(&self) -> AppInfo {
            AppInfo::new("org.sekka.TasukeHudTest", "Tasuke", "Preview")
        }
        fn launched(&mut self, cx: &mut Cx<()>) {
            cx.open_window(WindowSpec::new("Tasuke").size(HUD_WIDTH, self.0.preferred_height()));
        }
        fn update(&mut self, _msg: (), _cx: &mut Cx<()>) {}
        fn view(&self, _window: WindowKey) -> Element<()> {
            render_hud_card(&self.0)
        }
    }

    for (theme, theme_name) in THEMES {
        let mut state = HudState::default();
        state.visible = true;
        state.voice_state = VoiceState::Speaking;
        state.vision_badge = Some("World of Warcraft".into());
        state.prompt = Some("Where should I level next and what talents should I prioritize?".into());
        state.reply = "At level 34 in Stranglethorn Vale, finish the Rebel Camp and Nesingwary mastery quests first, \
                       then head south toward Booty Bay for the pirate and goblin chains. Keep Shatter and Ice Barrier \
                       maxed for safe pulls, and drop a Blizzard opener only when Frost Nova is off cooldown so packs \
                       stay controlled cleanly."
            .into();
        let mut h = Harness::with(HudPreview(state), Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        assert_golden(&mut h, w, format!("tests/snapshots/hud-{theme_name}.png"), 1.0);

        let mut approval = HudState::default();
        approval.visible = true;
        approval.voice_state = VoiceState::AwaitingApproval;
        approval.vision_badge = Some("Terminal".into());
        approval.prompt = Some("Restart the background audio service".into());
        approval.notice =
            Some("Run systemctl --user restart pipewire — open Tasuke to approve or decline (skips in 45 s)".into());
        let mut ah = Harness::with(HudPreview(approval), Appearance { theme, ..Appearance::default() }, false);
        let aw = ah.window();
        assert_golden(&mut ah, aw, format!("tests/snapshots/hud-approval-{theme_name}.png"), 1.0);
    }
}

/// What the composer's reach control opens, over a conversation with a command
/// waiting.
#[test]
fn composer_menus_in_night_and_day() {
    use tasuke_window::app::{ComposerMenu, Msg};
    for (theme, theme_name) in THEMES {
        let app = Tasuke::fixture("diagnose").expect("diagnose fixture");
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.send(Msg::ComposerMenu(Some(ComposerMenu::Reach)));
        assert_golden(&mut h, w, format!("tests/snapshots/composer-reach-{theme_name}.png"), 1.0);
    }
}

/// A conversation with 12 projects and the palette of them open over it.
#[test]
fn project_picker_in_night_and_day() {
    use tasuke_window::app::{Msg, Page, ProjectItem, ProjectPathItem, ProjectPickerTarget};
    for (theme, theme_name) in THEMES {
        let mut app = Tasuke::fixture("diagnose").expect("diagnose fixture");
        let now = app.now();
        let specs = [
            ("wow-quest-pilot", "WoW Quest Pilot", "/home/alice/work/wow-quest-pilot", Some("main"), 5 * 60_000),
            ("sekka", "Sekka OS", "/home/alice/work/sekka", Some("codex/tasuke"), 42 * 60_000),
            ("hako", "Hako Files", "/home/alice/work/hako", Some("feat/picker"), 3 * 3_600_000),
            ("koe-voice", "Koe Voice", "/home/alice/work/koe", Some("main"), 7 * 3_600_000),
            ("aizome-kit", "Aizome Kit", "/home/alice/work/aizome-kit", Some("main"), 19 * 3_600_000),
            (
                "quest-sync",
                "Quest Sync Addon",
                "/home/alice/.local/share/Steam/steamapps/compatdata/3008944542/pfx/drive_c/World of Warcraft/Interface/AddOns/QuestSync",
                Some("dev"),
                28 * 3_600_000,
            ),
            ("billing-api", "Billing API", "/home/alice/work/billing-api", Some("release"), 48 * 3_600_000),
            ("edge-proxy", "Edge Proxy", "/home/alice/work/edge-proxy", Some("main"), 72 * 3_600_000),
            ("fleet-ops", "Fleet Ops", "/home/alice/work/fleet-ops", Some("ops"), 96 * 3_600_000),
            ("graph-index", "Graph Index", "/home/alice/work/graph-index", Some("main"), 120 * 3_600_000),
            ("media-pipe", "Media Pipeline", "/home/alice/work/media-pipe", Some("dev"), 144 * 3_600_000),
            ("design-tokens", "Design Tokens", "/home/alice/work/design-tokens", None, 168 * 3_600_000),
        ];
        for (id, name, path, branch, age_ms) in specs {
            app.projects.push(ProjectItem {
                id: id.into(),
                name: name.into(),
                paths: vec![ProjectPathItem { path: path.into(), exists: true, git_branch: branch.map(str::to_owned) }],
                description: format!("{name} workspace"),
                last_used: now - age_ms,
            });
        }
        let Page::Conversation(cid) = app.page else { panic!("expected conversation") };
        if let Some(c) = app.conversation_mut(cid) {
            c.project = Some("wow-quest-pilot".into());
        }
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.send(Msg::ProjectPickerOpen(ProjectPickerTarget::Conversation(cid)));
        assert_golden(&mut h, w, format!("tests/snapshots/project-picker-{theme_name}.png"), 1.0);
    }
}

#[test]
fn composer_panels_in_night_and_day() {
    use tasuke_window::app::{Msg, Page};
    for (theme, name) in THEMES {
        let app = Tasuke::fixture("cloud-home").unwrap();
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        let Page::Conversation(id) = h.program().page else { panic!() };
        h.send(Msg::ModelPickerOpen);
        assert_golden(&mut h, w, format!("tests/snapshots/model-picker-{name}.png"), 1.0);
        h.send(Msg::ComposerPanelClose);
        h.send(Msg::CommandMode(id, 3));
        h.send(Msg::ScreenVision(id, true));
        h.send(Msg::Clipboard(id, true));
        h.send(Msg::PermissionsOpen(id));
        assert_golden(&mut h, w, format!("tests/snapshots/permissions-picker-{name}.png"), 1.0);
    }
}

#[test]
fn compact_composer_in_night_and_day() {
    use tasuke_window::app::{Msg, Page};
    for (theme, name) in THEMES {
        let app = Tasuke::fixture("cloud-home").unwrap();
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.resize(w, aizome_kit::Size::new(760.0, 520.0));
        let Page::Conversation(id) = h.program().page else { panic!() };
        h.send(Msg::CommandMode(id, 3));
        h.send(Msg::ScreenVision(id, true));
        h.send(Msg::Clipboard(id, true));
        h.send(Msg::Desktop(id, true));
        h.send(Msg::Edit(id, aizome_kit::EditorAction::Insert("Review this patch".into())));
        assert_golden(&mut h, w, format!("tests/snapshots/compact-composer-{name}.png"), 1.0);
    }
}

mod common;

#[test]
fn project_threads_in_night_and_day() {
    use tasuke_window::app::Msg;
    for (theme, name) in THEMES {
        let app = common::project_threads();
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.settle(Duration::from_secs(10), |t| t.thumbs.values().all(|t| !matches!(t, Thumb::Loading)));
        h.send(Msg::ToggleProjectGroup("docs".into()));
        assert_golden(&mut h, w, format!("tests/snapshots/project-threads-{name}.png"), 1.0);
        let tasuke_window::app::Page::Conversation(id) = h.program().page else { unreachable!() };
        h.send(Msg::VoicePinConversation(id));
        h.resize(w, aizome_kit::Size::new(760.0, 520.0));
        assert_golden(&mut h, w, format!("tests/snapshots/compact-project-{name}.png"), 1.0);
    }
}

/// Remote conversation on `sekka-5090` waiting on a streamed command approval card.
#[test]
fn remote_conversation_in_night_and_day() {
    use tasuke_window::app::{Msg, Page};
    for (theme, name) in THEMES {
        let app = Tasuke::fixture("machines").expect("machines fixture");
        let rem_id = app
            .conversations
            .iter()
            .find(|c| c.remote_machine() == Some("sekka-5090") && c.needs_you())
            .expect("waiting remote conversation")
            .id;
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.send(Msg::Show(Page::Conversation(rem_id)));
        assert_golden(&mut h, w, format!("tests/snapshots/remote-conversation-{name}.png"), 1.0);
    }
}

/// Composer inline Machines picker open over an empty local conversation.
#[test]
fn composer_machine_picker_in_night_and_day() {
    use tasuke_window::app::{Msg, Page};
    for (theme, name) in THEMES {
        let app = Tasuke::fixture("machines").expect("machines fixture");
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.send(Msg::NewConversation);
        let Page::Conversation(id) = h.program().page else { panic!("expected conversation") };
        h.send(Msg::MachinePickerOpen(id));
        assert_golden(&mut h, w, format!("tests/snapshots/machine-picker-{name}.png"), 1.0);
    }
}

/// Layered 3-column model picker with all 4 providers connected and Google variants grouped.
#[test]
fn model_picker_google_in_night_and_day() {
    use tasuke_models::{CloudModelInfo, CloudProvider};
    use tasuke_window::app::{Account, Msg, PickerProvider};
    for (theme, name) in THEMES {
        let mut app = Tasuke::fixture("home").expect("home fixture");
        let g_models = vec![
            CloudModelInfo { id: "gemini-4-neon-low".into(), name: "Gemini 4 Neon (Low)".into(), context: None },
            CloudModelInfo { id: "gemini-4-neon-medium".into(), name: "Gemini 4 Neon (Medium)".into(), context: None },
            CloudModelInfo { id: "gemini-4-neon-high".into(), name: "Gemini 4 Neon (High)".into(), context: None },
            CloudModelInfo { id: "gemini-4-neon-xhigh".into(), name: "Gemini 4 Neon (XHigh)".into(), context: None },
            CloudModelInfo { id: "gemini-4-carbon-low".into(), name: "Gemini 4 Carbon (Low)".into(), context: None },
            CloudModelInfo { id: "gemini-4-carbon-medium".into(), name: "Gemini 4 Carbon (Medium)".into(), context: None },
            CloudModelInfo { id: "gemini-4-carbon-high".into(), name: "Gemini 4 Carbon (High)".into(), context: None },
            CloudModelInfo { id: "gemini-pro-orchestrator-neon".into(), name: "Orchestrator (Neon)".into(), context: None },
            CloudModelInfo { id: "claude-opus-5-5-low".into(), name: "Claude Opus 5.5 (Low)".into(), context: None },
            CloudModelInfo { id: "claude-opus-5-5-high".into(), name: "Claude Opus 5.5 (High)".into(), context: None },
        ];
        app.models.set_account(CloudProvider::OpenAi, Account::Connected { hint: "demo".into(), from_env: false });
        app.models.set_account(CloudProvider::Anthropic, Account::Connected { hint: "demo".into(), from_env: false });
        app.models.set_account(
            CloudProvider::Google,
            Account::Acp {
                agent_name: "Antigravity".into(),
                connected: true,
                binary_missing: false,
                error: None,
                models: g_models.clone(),
            },
        );
        app.models.google_models = g_models;
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.send(Msg::ModelPickerOpen);
        h.send(Msg::ModelPickerProvider(PickerProvider::Google));
        assert!(h.click_text(w, "Gemini 4 Neon"));
        h.send(Msg::ModelPickerOpen);
        assert_golden(&mut h, w, format!("tests/snapshots/model-picker-google-{name}.png"), 1.0);
    }
}

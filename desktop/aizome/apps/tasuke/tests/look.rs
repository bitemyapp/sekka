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

/// The Cloud tab collapsed by default, then expanded with grouped Google Antigravity variants.
#[test]
fn cloud_accounts_in_night_and_day() {
    use tasuke_models::{CloudModelInfo, CloudProvider};
    use tasuke_window::app::{Account, Msg, Page};

    for (theme, theme_name) in THEMES {
        let app = Tasuke::fixture("cloud-home").expect("a fixture");
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.send(Msg::Show(Page::Models));
        h.send(Msg::BrowseModels(None));
        assert_golden(&mut h, w, format!("tests/snapshots/models-accounts-{theme_name}.png"), 1.0);

        // Expand Anthropic and connect + expand Google Antigravity with effort variants.
        h.program_mut().models.set_account(
            CloudProvider::Google,
            Account::Acp {
                agent_name: "Antigravity ACP Server".into(),
                connected: true,
                binary_missing: false,
                error: None,
                models: Vec::new(),
            },
        );
        h.program_mut().models.google_models = vec![
            CloudModelInfo { id: "gemini-neon-low".into(), name: "Gemini Neon (Low)".into(), context: None },
            CloudModelInfo { id: "gemini-neon-medium".into(), name: "Gemini Neon (Medium)".into(), context: None },
            CloudModelInfo { id: "gemini-neon-high".into(), name: "Gemini Neon (High)".into(), context: None },
            CloudModelInfo { id: "gemini-neon-xhigh".into(), name: "Gemini Neon (XHigh)".into(), context: None },
            CloudModelInfo { id: "gemini-flash-low".into(), name: "Gemini Flash (Low)".into(), context: None },
            CloudModelInfo { id: "gemini-flash-medium".into(), name: "Gemini Flash (Medium)".into(), context: None },
            CloudModelInfo { id: "orchestrator-neon".into(), name: "Orchestrator (Neon)".into(), context: None },
        ];
        h.send(Msg::ToggleCloudProvider(CloudProvider::Anthropic));
        h.send(Msg::ToggleCloudProvider(CloudProvider::Google));
        assert_golden(&mut h, w, format!("tests/snapshots/models-accounts-expanded-{theme_name}.png"), 1.0);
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
                paths: vec![ProjectPathItem {
                    path: path.into(),
                    exists: true,
                    git_branch: branch.map(str::to_owned),
                    git_repo: None,
                    git_pr: None,
                }],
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

/// Live composer context-window ring pill and the Context & Tokens popover.
#[test]
fn context_meter_popover_in_night_and_day() {
    use tasuke_window::agent::{Event, FinishReason, Usage};
    use tasuke_window::app::{Msg, Page};
    for (theme, name) in THEMES {
        let app = Tasuke::fixture("home").expect("home fixture");
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        let Page::Conversation(cid) = h.program().page else { panic!("expected conversation") };
        let conv = h.program_mut().conversation_mut(cid).unwrap();
        conv.transcript.user("Check why the NVMe backup job took so long last night.", 100);
        conv.transcript.apply(Event::TurnStarted { turn: 1, model: None }, 101);
        conv.transcript.apply(Event::TextDelta { text: "Checked the journal: snapshots ran during scrubs.".into() }, 102);
        conv.transcript.apply(
            Event::TurnFinished {
                reason: FinishReason::Done,
                usage: Usage {
                    prompt_tokens: 48_200,
                    cached_tokens: 39_100,
                    completion_tokens: 1_140,
                    max_prompt_tokens: 24_800,
                    context_window: Some(200_000),
                    requests: 2,
                    tool_calls: 2,
                    ..Usage::default()
                },
                decode_tps: Some(74.0),
                resolved_model: None,
            },
            103,
        );
        conv.transcript.user("Compare that with the previous week's runs.", 104);
        conv.transcript.apply(Event::TurnStarted { turn: 2, model: None }, 105);
        conv.transcript.apply(
            Event::UsageUpdate {
                usage: Usage {
                    prompt_tokens: 68_400,
                    cached_tokens: 55_200,
                    cache_write_tokens: 2_400,
                    completion_tokens: 620,
                    max_prompt_tokens: 68_400,
                    context_window: Some(200_000),
                    requests: 1,
                    tool_calls: 1,
                    ..Usage::default()
                },
            },
            106,
        );
        h.send(Msg::ContextOpen(cid));
        assert_golden(&mut h, w, format!("tests/snapshots/context-meter-{name}.png"), 1.0);
    }
}

/// Live composer context-window gauge plus passively observed Claude subscription limit bars.
#[test]
fn context_meter_with_provider_limits_in_night_and_day() {
    use tasuke_models::{
        CloudModelRef, CloudProvider, LimitAuthKind, LimitStatus, RateLimitSnapshot, RateLimitWindow,
    };
    use tasuke_window::agent::{Event, FinishReason, Usage};
    use tasuke_window::app::{Account, ModelChoice, Msg, Page};

    for (theme, name) in THEMES {
        let mut app = Tasuke::fixture("home").expect("home fixture");
        let now_secs = (app.now() / 1000) as u64;
        let claude_ref = CloudModelRef { provider: CloudProvider::Anthropic, id: "claude-sonnet-5-5".into() };
        app.models.set_account(
            CloudProvider::Anthropic,
            Account::ClaudeCli {
                label: "Claude Max".into(),
                connected: true,
                binary_missing: false,
                error: None,
                api_key_hint: None,
                models: vec![],
            },
        );
        app.models.cloud = Some(claude_ref.clone());
        app.chip.name = "Claude Sonnet 5.5".into();
        app.models.rate_limits.upsert(RateLimitSnapshot {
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
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        let Page::Conversation(cid) = h.program().page else { panic!("expected conversation") };
        let conv = h.program_mut().conversation_mut(cid).unwrap();
        conv.transcript.user("Audit the daemon socket permissions.", 100);
        conv.transcript.apply(Event::TurnStarted { turn: 1, model: Some(ModelChoice::Cloud(claude_ref)) }, 101);
        conv.transcript.apply(Event::TextDelta { text: "Checked socket mode 0600 and peer credentials.".into() }, 102);
        conv.transcript.apply(
            Event::TurnFinished {
                reason: FinishReason::Done,
                usage: Usage {
                    prompt_tokens: 142_000,
                    cached_tokens: 118_000,
                    completion_tokens: 1_840,
                    max_prompt_tokens: 142_000,
                    context_window: Some(1_000_000),
                    requests: 3,
                    tool_calls: 2,
                    ..Usage::default()
                },
                decode_tps: None,
                resolved_model: None,
            },
            103,
        );
        h.send(Msg::ContextOpen(cid));
        assert_golden(&mut h, w, format!("tests/snapshots/context-limits-{name}.png"), 1.0);
    }
}

/// Dedicated `Usage & Limits` dashboard across its three tabs (Limits, Tokens, Est. Cost).
#[test]
fn usage_dashboard_in_night_and_day() {
    use tasuke_models::{
        BucketModelSlice, CloudProvider, ExternalLimitSnapshot, LimitAuthKind, LimitStatus, ModelUsageRow,
        RateLimitSnapshot, RateLimitWindow, SessionUsageRow, UsageBucket, UsageRange, UsageReport, UsageTotals,
        estimate_cost_usd,
    };
    use tasuke_window::app::{Account, Msg, Page, UsageTab};

    for (theme, name) in THEMES {
        let mut app = Tasuke::fixture("home").expect("home fixture");
        let now_secs = (app.now() / 1000) as u64;
        app.models.set_account(
            CloudProvider::Anthropic,
            Account::ClaudeCli {
                label: "Claude Max".into(),
                connected: true,
                binary_missing: false,
                error: None,
                api_key_hint: None,
                models: vec![],
            },
        );
        app.models.set_account(
            CloudProvider::OpenAi,
            Account::Connected { hint: "sk-…4f2a".into(), from_env: false },
        );
        app.models.set_account(
            CloudProvider::Google,
            Account::Acp {
                agent_name: "Antigravity".into(),
                connected: true,
                binary_missing: false,
                error: None,
                models: vec![],
            },
        );
        app.models.rate_limits.upsert(RateLimitSnapshot {
            provider: CloudProvider::Anthropic,
            auth_kind: LimitAuthKind::ClaudeCli,
            account_key: "claude-cli".into(),
            account_label: Some("Claude Max · scott@example.com".into()),
            source: Some("Claude Code".into()),
            plan: None,
            note: Some("Extra Usage off".into()),
            windows: vec![
                RateLimitWindow {
                    id: "five_hour".into(),
                    label: "5-hour".into(),
                    utilization: 0.14,
                    remaining: None,
                    limit: None,
                    resets_at: Some(now_secs + 6_120),
                    status: LimitStatus::Allowed,
                    is_using_overage: false,
                    detail: Some("Models: Claude Opus 5.5, Claude Fable 5.2, Claude Sonnet 5.5, Claude Haiku 5.5".into()),
                },
                RateLimitWindow {
                    id: "seven_day".into(),
                    label: "Weekly".into(),
                    utilization: 0.74,
                    remaining: None,
                    limit: None,
                    resets_at: Some(now_secs + 122_400),
                    status: LimitStatus::Warning,
                    is_using_overage: false,
                    detail: Some("Usage share: Claude Code 99% · Chats 1%".into()),
                },
                RateLimitWindow {
                    id: "seven_day_fable".into(),
                    label: "Fable · Weekly".into(),
                    utilization: 1.0,
                    remaining: None,
                    limit: None,
                    resets_at: Some(now_secs + 122_400),
                    status: LimitStatus::Rejected,
                    is_using_overage: false,
                    detail: Some("Model pool · 50% of 50% weekly allowance".into()),
                },
            ],
            observed_at: now_secs.saturating_sub(120),
        });
        app.models.rate_limits.upsert_external(ExternalLimitSnapshot {
            id: "opencode-go".into(),
            name: "OpenCode Go".into(),
            source: Some("OpenCode CLI".into()),
            account_label: Some("OAuth · Default".into()),
            plan: Some("Go".into()),
            models: vec![
                "Claude Haiku 5.5".into(),
                "DeepSeek V4 Pro".into(),
                "DeepSeek V4.1 Flash".into(),
                "Gemini 4 Argon".into(),
                "GLM-5.4".into(),
                "GPT-6 Luna".into(),
                "Grok 4.7".into(),
                "Kimi K3.1 Pro".into(),
                "MiniMax M4".into(),
                "Muse Ember 1.1".into(),
                "Qwen4 Max".into(),
            ],
            windows: vec![],
            local_summary: Some("Local OpenCode (7d): 3 sessions · 14 prompts · 125.0k tokens".into()),
            note: Some("OpenCode CLI does not yet expose live rolling 5-hour / weekly Go quota meters; check the OpenCode Console for live bars.".into()),
            manage_url: Some("https://opencode.ai/console".into()),
            observed_at: now_secs.saturating_sub(15),
        });
        app.models.rate_limits.upsert(RateLimitSnapshot {
            provider: CloudProvider::OpenAi,
            auth_kind: LimitAuthKind::Subscription,
            account_key: "codex-cli".into(),
            account_label: Some("ChatGPT Pro Lite".into()),
            source: Some("Codex CLI".into()),
            plan: Some("Pro Lite".into()),
            note: Some("55,354 credits · 1 reset credit available".into()),
            windows: vec![
                RateLimitWindow {
                    id: "codex:5h".into(),
                    label: "5-hour".into(),
                    utilization: 0.24,
                    remaining: None,
                    limit: None,
                    resets_at: Some(now_secs + 12_600),
                    status: LimitStatus::Allowed,
                    is_using_overage: false,
                    detail: None,
                },
                RateLimitWindow {
                    id: "codex:7d".into(),
                    label: "Weekly".into(),
                    utilization: 0.90,
                    remaining: None,
                    limit: None,
                    resets_at: Some(now_secs + 345_600),
                    status: LimitStatus::Warning,
                    is_using_overage: false,
                    detail: None,
                },
            ],
            observed_at: now_secs.saturating_sub(30),
        });
        app.models.rate_limits.upsert(RateLimitSnapshot {
            provider: CloudProvider::Google,
            auth_kind: LimitAuthKind::Acp,
            account_key: "antigravity".into(),
            account_label: Some("Antigravity".into()),
            source: Some("Antigravity CLI".into()),
            plan: None,
            note: Some("Shared 5-hour & weekly quota buckets per model group".into()),
            windows: vec![
                RateLimitWindow {
                    id: "gemini-5h".into(),
                    label: "Gemini · 5-hour".into(),
                    utilization: 0.12,
                    remaining: None,
                    limit: None,
                    resets_at: Some(now_secs + 5_700),
                    status: LimitStatus::Allowed,
                    is_using_overage: false,
                    detail: Some("Models: Gemini 4 Neon, Gemini 4 Carbon, Gemini Helium".into()),
                },
                RateLimitWindow {
                    id: "gemini-weekly".into(),
                    label: "Gemini · Weekly".into(),
                    utilization: 0.07,
                    remaining: None,
                    limit: None,
                    resets_at: Some(now_secs + 525_600),
                    status: LimitStatus::Allowed,
                    is_using_overage: false,
                    detail: None,
                },
            ],
            observed_at: now_secs.saturating_sub(25),
        });
        let (claude_cost, claude_saved) =
            estimate_cost_usd(Some(CloudProvider::Anthropic), "claude-sonnet-5-5", 920_000, 760_000, 45_000, 34_200)
                .unwrap();
        let (gpt_cost, gpt_saved) =
            estimate_cost_usd(Some(CloudProvider::OpenAi), "gpt-6.3-astra", 510_000, 380_000, 0, 19_800).unwrap();
        app.usage_panel.report = Some(UsageReport {
            range: UsageRange::Days7,
            generated_at: now_secs,
            totals: UsageTotals {
                prompt_tokens: 1_840_000,
                cached_tokens: 1_440_000,
                cache_write_tokens: 45_000,
                completion_tokens: 68_400,
                max_prompt_tokens: 84_200,
                turns: 46,
                requests: 112,
                tool_calls: 89,
                llm_seconds: 812.0,
                delegated_turns: 4,
                estimated_cost_usd: claude_cost + gpt_cost,
                cache_savings_usd: claude_saved + gpt_saved,
            },
            cloud_turns: 31,
            local_turns: 15,
            total_sessions: 9,
            unmetered_turns: 0,
            by_model: vec![
                ModelUsageRow {
                    provider: Some(CloudProvider::Anthropic),
                    model: "claude-sonnet-5-5".into(),
                    totals: UsageTotals {
                        prompt_tokens: 920_000,
                        cached_tokens: 760_000,
                        cache_write_tokens: 45_000,
                        completion_tokens: 34_200,
                        max_prompt_tokens: 84_200,
                        turns: 19,
                        requests: 52,
                        tool_calls: 44,
                        llm_seconds: 380.0,
                        delegated_turns: 2,
                        estimated_cost_usd: claude_cost,
                        cache_savings_usd: claude_saved,
                    },
                    pricing_known: true,
                    hosts: vec![],
                    sessions: 4,
                    avg_decode_tps: None,
                    last_used_at: now_secs.saturating_sub(1_200),
                    unmetered_turns: 0,
                },
                ModelUsageRow {
                    provider: Some(CloudProvider::OpenAi),
                    model: "gpt-6.3-astra".into(),
                    totals: UsageTotals {
                        prompt_tokens: 510_000,
                        cached_tokens: 380_000,
                        cache_write_tokens: 0,
                        completion_tokens: 19_800,
                        max_prompt_tokens: 62_000,
                        turns: 12,
                        requests: 34,
                        tool_calls: 27,
                        llm_seconds: 242.0,
                        delegated_turns: 2,
                        estimated_cost_usd: gpt_cost,
                        cache_savings_usd: gpt_saved,
                    },
                    pricing_known: true,
                    hosts: vec![],
                    sessions: 3,
                    avg_decode_tps: None,
                    last_used_at: now_secs.saturating_sub(7_200),
                    unmetered_turns: 0,
                },
                ModelUsageRow {
                    provider: None,
                    model: "gemma-4-31b".into(),
                    totals: UsageTotals {
                        prompt_tokens: 410_000,
                        cached_tokens: 300_000,
                        cache_write_tokens: 0,
                        completion_tokens: 14_400,
                        max_prompt_tokens: 41_500,
                        turns: 15,
                        requests: 26,
                        tool_calls: 18,
                        llm_seconds: 190.0,
                        delegated_turns: 0,
                        estimated_cost_usd: 0.0,
                        cache_savings_usd: 0.0,
                    },
                    pricing_known: false,
                    hosts: vec!["sekka-5090".into()],
                    sessions: 4,
                    avg_decode_tps: Some(74.0),
                    last_used_at: now_secs.saturating_sub(600),
                    unmetered_turns: 0,
                },
            ],
            buckets: vec![
                UsageBucket {
                    start_secs: now_secs - 6 * 86_400,
                    label: "Dec 12".into(),
                    prompt_tokens: 180_000,
                    cached_tokens: 130_000,
                    completion_tokens: 6_200,
                    turns: 5,
                    estimated_cost_usd: 0.42,
                    by_model: vec![
                        BucketModelSlice { provider: Some(CloudProvider::Anthropic), model: "claude-sonnet-5-5".into(), prompt_tokens: 100_000, cached_tokens: 75_000, completion_tokens: 3_600, turns: 3, estimated_cost_usd: 0.42 },
                        BucketModelSlice { provider: None, model: "gemma-4-31b".into(), prompt_tokens: 80_000, cached_tokens: 55_000, completion_tokens: 2_600, turns: 2, estimated_cost_usd: 0.0 },
                    ],
                },
                UsageBucket {
                    start_secs: now_secs - 5 * 86_400,
                    label: "Dec 13".into(),
                    prompt_tokens: 260_000,
                    cached_tokens: 210_000,
                    completion_tokens: 9_800,
                    turns: 7,
                    estimated_cost_usd: 0.74,
                    by_model: vec![
                        BucketModelSlice { provider: Some(CloudProvider::Anthropic), model: "claude-sonnet-5-5".into(), prompt_tokens: 160_000, cached_tokens: 135_000, completion_tokens: 6_000, turns: 4, estimated_cost_usd: 0.52 },
                        BucketModelSlice { provider: Some(CloudProvider::OpenAi), model: "gpt-6.3-astra".into(), prompt_tokens: 100_000, cached_tokens: 75_000, completion_tokens: 3_800, turns: 3, estimated_cost_usd: 0.22 },
                    ],
                },
                UsageBucket {
                    start_secs: now_secs - 4 * 86_400,
                    label: "Dec 14".into(),
                    prompt_tokens: 140_000,
                    cached_tokens: 105_000,
                    completion_tokens: 5_100,
                    turns: 4,
                    estimated_cost_usd: 0.35,
                    by_model: vec![
                        BucketModelSlice { provider: Some(CloudProvider::OpenAi), model: "gpt-6.3-astra".into(), prompt_tokens: 80_000, cached_tokens: 60_000, completion_tokens: 3_100, turns: 2, estimated_cost_usd: 0.35 },
                        BucketModelSlice { provider: None, model: "gemma-4-31b".into(), prompt_tokens: 60_000, cached_tokens: 45_000, completion_tokens: 2_000, turns: 2, estimated_cost_usd: 0.0 },
                    ],
                },
                UsageBucket {
                    start_secs: now_secs - 3 * 86_400,
                    label: "Dec 15".into(),
                    prompt_tokens: 390_000,
                    cached_tokens: 315_000,
                    completion_tokens: 14_600,
                    turns: 9,
                    estimated_cost_usd: 1.12,
                    by_model: vec![
                        BucketModelSlice { provider: Some(CloudProvider::Anthropic), model: "claude-sonnet-5-5".into(), prompt_tokens: 210_000, cached_tokens: 175_000, completion_tokens: 7_800, turns: 4, estimated_cost_usd: 0.72 },
                        BucketModelSlice { provider: Some(CloudProvider::OpenAi), model: "gpt-6.3-astra".into(), prompt_tokens: 110_000, cached_tokens: 85_000, completion_tokens: 4_200, turns: 3, estimated_cost_usd: 0.40 },
                        BucketModelSlice { provider: None, model: "gemma-4-31b".into(), prompt_tokens: 70_000, cached_tokens: 55_000, completion_tokens: 2_600, turns: 2, estimated_cost_usd: 0.0 },
                    ],
                },
                UsageBucket {
                    start_secs: now_secs - 2 * 86_400,
                    label: "Dec 16".into(),
                    prompt_tokens: 290_000,
                    cached_tokens: 225_000,
                    completion_tokens: 10_400,
                    turns: 7,
                    estimated_cost_usd: 0.81,
                    by_model: vec![
                        BucketModelSlice { provider: Some(CloudProvider::Anthropic), model: "claude-sonnet-5-5".into(), prompt_tokens: 150_000, cached_tokens: 120_000, completion_tokens: 5_400, turns: 3, estimated_cost_usd: 0.51 },
                        BucketModelSlice { provider: Some(CloudProvider::OpenAi), model: "gpt-6.3-astra".into(), prompt_tokens: 90_000, cached_tokens: 68_000, completion_tokens: 3_200, turns: 2, estimated_cost_usd: 0.30 },
                        BucketModelSlice { provider: None, model: "gemma-4-31b".into(), prompt_tokens: 50_000, cached_tokens: 37_000, completion_tokens: 1_800, turns: 2, estimated_cost_usd: 0.0 },
                    ],
                },
                UsageBucket {
                    start_secs: now_secs - 86_400,
                    label: "Dec 17".into(),
                    prompt_tokens: 340_000,
                    cached_tokens: 270_000,
                    completion_tokens: 13_100,
                    turns: 8,
                    estimated_cost_usd: 0.94,
                    by_model: vec![
                        BucketModelSlice { provider: Some(CloudProvider::Anthropic), model: "claude-sonnet-5-5".into(), prompt_tokens: 180_000, cached_tokens: 150_000, completion_tokens: 6_800, turns: 3, estimated_cost_usd: 0.63 },
                        BucketModelSlice { provider: Some(CloudProvider::OpenAi), model: "gpt-6.3-astra".into(), prompt_tokens: 80_000, cached_tokens: 62_000, completion_tokens: 3_400, turns: 2, estimated_cost_usd: 0.31 },
                        BucketModelSlice { provider: None, model: "gemma-4-31b".into(), prompt_tokens: 80_000, cached_tokens: 58_000, completion_tokens: 2_900, turns: 3, estimated_cost_usd: 0.0 },
                    ],
                },
                UsageBucket {
                    start_secs: now_secs,
                    label: "Dec 18".into(),
                    prompt_tokens: 240_000,
                    cached_tokens: 185_000,
                    completion_tokens: 9_200,
                    turns: 6,
                    estimated_cost_usd: 0.54,
                    by_model: vec![
                        BucketModelSlice { provider: Some(CloudProvider::Anthropic), model: "claude-sonnet-5-5".into(), prompt_tokens: 120_000, cached_tokens: 105_000, completion_tokens: 4_600, turns: 2, estimated_cost_usd: 0.44 },
                        BucketModelSlice { provider: None, model: "gemma-4-31b".into(), prompt_tokens: 70_000, cached_tokens: 50_000, completion_tokens: 2_500, turns: 4, estimated_cost_usd: 0.0 },
                        BucketModelSlice { provider: Some(CloudProvider::OpenAi), model: "gpt-6.3-astra".into(), prompt_tokens: 50_000, cached_tokens: 30_000, completion_tokens: 2_100, turns: 0, estimated_cost_usd: 0.10 },
                    ],
                },
            ],
            top_sessions: vec![
                SessionUsageRow {
                    session_id: "conv-1".into(),
                    title: "Why is my disk filling up?".into(),
                    project: Some("sekka".into()),
                    delegated: false,
                    last_at_secs: now_secs.saturating_sub(1_200),
                    primary_provider: Some(CloudProvider::Anthropic),
                    primary_model: "claude-sonnet-5-5".into(),
                    models: vec!["claude-sonnet-5-5".into(), "gemma-4-31b".into()],
                    totals: UsageTotals {
                        prompt_tokens: 680_000,
                        cached_tokens: 560_000,
                        cache_write_tokens: 30_000,
                        completion_tokens: 24_100,
                        max_prompt_tokens: 84_200,
                        turns: 14,
                        requests: 38,
                        tool_calls: 31,
                        llm_seconds: 264.0,
                        delegated_turns: 0,
                        estimated_cost_usd: 2.38,
                        cache_savings_usd: 1.51,
                    },
                },
                SessionUsageRow {
                    session_id: "conv-0".into(),
                    title: "Clean up old system versions".into(),
                    project: Some("sekka".into()),
                    delegated: false,
                    last_at_secs: now_secs.saturating_sub(7_200),
                    primary_provider: Some(CloudProvider::OpenAi),
                    primary_model: "gpt-6.3-astra".into(),
                    models: vec!["gpt-6.3-astra".into()],
                    totals: UsageTotals {
                        prompt_tokens: 410_000,
                        cached_tokens: 310_000,
                        cache_write_tokens: 0,
                        completion_tokens: 15_400,
                        max_prompt_tokens: 62_000,
                        turns: 9,
                        requests: 26,
                        tool_calls: 21,
                        llm_seconds: 185.0,
                        delegated_turns: 0,
                        estimated_cost_usd: 1.32,
                        cache_savings_usd: 0.92,
                    },
                },
                SessionUsageRow {
                    session_id: "delegated-1".into(),
                    title: "Inspect GPU thermals and fan curve".into(),
                    project: None,
                    delegated: true,
                    last_at_secs: now_secs.saturating_sub(14_400),
                    primary_provider: None,
                    primary_model: "gemma-4-31b".into(),
                    models: vec!["gemma-4-31b".into()],
                    totals: UsageTotals {
                        prompt_tokens: 240_000,
                        cached_tokens: 175_000,
                        cache_write_tokens: 0,
                        completion_tokens: 8_900,
                        max_prompt_tokens: 41_500,
                        turns: 8,
                        requests: 15,
                        tool_calls: 11,
                        llm_seconds: 112.0,
                        delegated_turns: 8,
                        estimated_cost_usd: 0.0,
                        cache_savings_usd: 0.0,
                    },
                },
            ],
        });

        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.send(Msg::Show(Page::Usage));
        assert_golden(&mut h, w, format!("tests/snapshots/usage-limits-{name}.png"), 1.0);

        h.send(Msg::UsageTab(UsageTab::Tokens));
        assert_golden(&mut h, w, format!("tests/snapshots/usage-tokens-{name}.png"), 1.0);

        h.send(Msg::UsageTab(UsageTab::Cost));
        assert_golden(&mut h, w, format!("tests/snapshots/usage-cost-{name}.png"), 1.0);
    }
}

#[test]
fn git_rail_in_night_and_day() {
    use tasuke_window::app::Msg;
    use tasuke_window::git::GitRailScope;
    for (theme, name) in THEMES {
        let mut app = common::git_rail_app();
        app.git_rail.open = true;
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.resize(w, aizome_kit::Size::new(1360.0, 780.0));
        h.settle(Duration::from_secs(10), |t| t.thumbs.values().all(|t| !matches!(t, Thumb::Loading)));
        assert_golden(&mut h, w, format!("tests/snapshots/git-rail-docked-{name}.png"), 1.0);

        h.send(Msg::GitRailToggleBranch("/home/sam/work/sekka".into(), "feat/git-rail".into()));
        assert_golden(&mut h, w, format!("tests/snapshots/git-rail-expanded-{name}.png"), 1.0);

        h.send(Msg::GitRailScope(GitRailScope::AllProjects));
        assert_golden(&mut h, w, format!("tests/snapshots/git-rail-all-{name}.png"), 1.0);

        h.send(Msg::GitRailScope(GitRailScope::Project));
        h.resize(w, aizome_kit::Size::new(760.0, 520.0));
        assert_golden(&mut h, w, format!("tests/snapshots/git-rail-drawer-{name}.png"), 1.0);
    }
}

#[test]
fn issues_pane_in_night_and_day() {
    use tasuke_window::app::Msg;
    for (theme, name) in THEMES {
        let mut app = common::issues_app();
        app.git_rail.open = true;
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.resize(w, aizome_kit::Size::new(1360.0, 780.0));
        h.send(Msg::IssuesOpen { project: Some("os".into()), number: Some(412) });
        h.settle(Duration::from_secs(10), |t| t.thumbs.values().all(|t| !matches!(t, Thumb::Loading)));
        assert_golden(&mut h, w, format!("tests/snapshots/issues-pane-{name}.png"), 1.0);
    }
}

#[test]
fn gear_menu_and_git_activity_in_night_and_day() {
    use tasuke_window::app::Msg;
    for (theme, name) in THEMES {
        let mut app = common::issues_app();
        app.settings_menu_open = true;
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.resize(w, aizome_kit::Size::new(1200.0, 760.0));
        h.settle(Duration::from_secs(10), |t| t.thumbs.values().all(|t| !matches!(t, Thumb::Loading)));
        assert_golden(&mut h, w, format!("tests/snapshots/gear-menu-{name}.png"), 1.0);

        let mut app = common::git_rail_app();
        app.git_rail.open = false;
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.resize(w, aizome_kit::Size::new(1280.0, 820.0));
        h.send(Msg::GitActivityOpen { project: None });
        h.settle(Duration::from_secs(10), |t| t.thumbs.values().all(|t| !matches!(t, Thumb::Loading)));
        assert_golden(&mut h, w, format!("tests/snapshots/git-activity-{name}.png"), 1.0);
    }
}

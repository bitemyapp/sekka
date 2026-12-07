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

/// Models with a Claude account connected and its model in use, scrolled to
/// the accounts.
#[test]
fn cloud_accounts_in_night_and_day() {
    for (theme, theme_name) in THEMES {
        let app = Tasuke::fixture("cloud-home").expect("a fixture");
        let mut h = Harness::with(app, Appearance { theme, ..Appearance::default() }, false);
        let w = h.window();
        h.send(tasuke_window::app::Msg::Show(tasuke_window::app::Page::Models));
        h.scroll(w, aizome_kit::layout::Point::new(1166.0, 400.0), aizome_kit::layout::Vec2::new(0.0, 8000.0));
        h.settle(Duration::from_millis(500), |_| false);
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

/// Scrolled Voice & HUD page showing the 3-tier speech engine picker, voice grid,
/// and inline preview status, plus Pocket missing-engine callout.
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

/// Tools & Permissions page (default permissions, built-in tools, and provider tools).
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
    }
}

/// Composer under-row with pinned Voice target (verifying zero horizontal overflow inside 720px).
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
fn jarvis_hud_expanded_in_night_and_day() {
    use aizome_kit::prelude::*;
    use tasuke_daemon::VoiceState;
    use tasuke_window::hud::{HUD_WIDTH, HudState, render_hud_card};

    struct HudPreview(HudState);

    impl Program for HudPreview {
        type Msg = ();
        fn info(&self) -> AppInfo {
            AppInfo::new("org.sekka.TasukeHudTest", "Tasuke HUD", "Preview")
        }
        fn launched(&mut self, cx: &mut Cx<()>) {
            cx.open_window(WindowSpec::new("Tasuke HUD").size(HUD_WIDTH, self.0.preferred_height()));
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

/// Conversation view with 12 projects and the searchable MRU project picker
/// open over the conversation header.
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
            ("quest-sync", "Quest Sync Addon", "/home/alice/.local/share/Steam/steamapps/compatdata/3008944542/pfx/drive_c/World of Warcraft/Interface/AddOns/QuestSync", Some("dev"), 28 * 3_600_000),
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

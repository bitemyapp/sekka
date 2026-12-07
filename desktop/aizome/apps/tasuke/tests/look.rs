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
        h.send(Msg::ProjectPickFolders(PickFolderTarget::Draft));
        assert_golden(&mut h, w, format!("tests/snapshots/projects-cards-{theme_name}.png"), 1.0);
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
